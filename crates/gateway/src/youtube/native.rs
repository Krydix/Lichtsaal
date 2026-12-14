//! Anonymous public pages only. Account lookups, live media, encrypted formats
//! and incomplete results stay on yt-dlp. Never forward cookies to media URLs.
use super::{ResolvedStream, normalize_connector_video, normalize_video};
use crate::jsutil::is_channel_id;
use reqwest::{Client, header};
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;
use ytsession::pages::{
    collect_renderers, extract_initial_data, extract_initial_player_response, extract_renderer_runs_text,
    find_rich_grid_contents, normalize_home_item, parse_duration_seconds,
};

pub(super) struct Native {
    http: Client,
}

impl Native {
    pub fn new() -> Option<Self> {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .ok()?;
        Some(Self { http })
    }

    async fn page(&self, url: &str) -> Option<String> {
        let mut response = self.http.get(url)
            .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36")
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > 5 * 1024 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        String::from_utf8(bytes).ok()
    }

    pub async fn video(&self, url: &str, id: &str) -> Option<Value> {
        let player = extract_initial_player_response(&self.page(url).await?).ok()?;
        metadata(&player, id)
    }

    pub async fn catalog(&self, url: &str, size: usize, query: Option<&str>) -> Option<Value> {
        let data = extract_initial_data(&self.page(url).await?).ok()?;
        catalog(&data, size, query)
    }

    pub async fn stream(&self, watch: &str, id: &str, height: u32) -> Option<ResolvedStream> {
        let html = self.page(watch).await?;
        let player = extract_initial_player_response(&html).ok()?;
        let mut stream = select(&player, id, height)?;
        // Use the same byte-range semantics as the local streaming proxy. A
        // URL in the watch page alone does not mean the CDN will serve it.
        let (video, audio) = tokio::join!(
            self.probe(&stream.url, "video/"),
            self.probe(stream.audio.as_deref()?, "audio/")
        );
        video?;
        audio?;
        if let Ok(data) = extract_initial_data(&html) {
            stream.chapters = chapters(&data);
        }
        Some(stream)
    }

    async fn probe(&self, url: &str, kind: &str) -> Option<()> {
        let mut response = self
            .http
            .get(url)
            .header(header::RANGE, "bytes=0-0")
            .send()
            .await
            .ok()?;
        let content_type = response.headers().get(header::CONTENT_TYPE)?.to_str().ok()?;
        let range = response.headers().get(header::CONTENT_RANGE)?.to_str().ok()?;
        let length = range.strip_prefix("bytes 0-0/")?.parse::<u64>().ok()?;
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT || !content_type.starts_with(kind) || length == 0 {
            return None;
        }
        (response.chunk().await.ok()??.len() == 1).then_some(())
    }
}

fn metadata(player: &Value, id: &str) -> Option<Value> {
    let details = &player["videoDetails"];
    if details["videoId"] != id
        || details["title"].as_str()?.trim().is_empty()
        || player["playabilityStatus"]["status"] != "OK"
    {
        return None;
    }
    normalize_video(&json!({
        "id": id, "title": details["title"], "channel": details["author"],
        "channelId": details["channelId"], "thumbnail": details["thumbnail"]["thumbnails"],
        "duration": details["lengthSeconds"], "viewCount": details["viewCount"],
        "publishedText": player["microformat"]["playerMicroformatRenderer"]["publishDate"]
    }))
}

fn direct_url(format: &Value) -> Option<&str> {
    let raw = format["url"].as_str()?;
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.host_str()?.ends_with(".googlevideo.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.path() != "/videoplayback"
        || format.get("drmFamilies").is_some()
        || format.get("signatureCipher").is_some()
        || format.get("cipher").is_some()
    {
        return None;
    }
    Some(raw)
}

fn select(player: &Value, id: &str, height: u32) -> Option<ResolvedStream> {
    let title = metadata(player, id)?["title"].as_str()?.to_owned();
    if player["videoDetails"]["isLive"] == true || player["videoDetails"]["isUpcoming"] == true {
        return None;
    }
    let formats = player["streamingData"]["adaptiveFormats"].as_array()?;
    let kind = |f: &Value, prefix: &str| f["mimeType"].as_str().is_some_and(|s| s.starts_with(prefix));
    // Pick before checking the URL. If the best eligible rendition needs
    // JavaScript, let the fallback resolve it instead of reducing quality.
    let video = formats
        .iter()
        .filter(|f| kind(f, "video/") && f["height"].as_u64().is_some_and(|h| (1..=height as u64).contains(&h)))
        .max_by_key(|f| (f["height"].as_u64(), f["fps"].as_u64(), f["bitrate"].as_u64()))?;
    let audio = formats
        .iter()
        .filter(|f| kind(f, "audio/") && (f["audioTrack"].is_null() || f["audioTrack"]["audioIsDefault"] == true))
        .max_by_key(|f| f["bitrate"].as_u64())?;
    Some(ResolvedStream {
        url: direct_url(video)?.to_owned(),
        audio: Some(direct_url(audio)?.to_owned()),
        title: Some(title),
        chapters: vec![],
    })
}

fn chapters(data: &Value) -> Vec<Value> {
    let mut last = None;
    collect_renderers(&data["playerOverlays"], "chapterRenderer")
        .into_iter()
        .filter_map(|row| {
            let ms = row["timeRangeStartMillis"].as_u64()?;
            let title = extract_renderer_runs_text(row.get("title"));
            if last.is_some_and(|prev| ms <= prev) || title.trim().is_empty() {
                return None;
            }
            last = Some(ms);
            Some(json!({"start":ms as f64 / 1000.0, "title":title.trim().chars().take(160).collect::<String>()}))
        })
        .take(300)
        .collect()
}

fn card(row: &Value) -> Option<Value> {
    let mut entry = normalize_home_item(row)?;
    if let Some(duration) = entry["duration"].as_str() {
        entry["duration"] = json!(parse_duration_seconds(duration));
    }
    let video = normalize_connector_video(&entry)?;
    (!video["title"].as_str()?.trim().is_empty()).then_some(video)
}

// Count raw entries just like yt-dlp. Defer mixed layouts we cannot count
// reliably so switching to the extractor for later pages won't skip videos.
fn catalog(data: &Value, size: usize, query: Option<&str>) -> Option<Value> {
    let mut result = json!({});
    let mut items = Vec::new();
    let mut offset = 0;
    let more = if let Some(query) = query {
        let sections = data
            .pointer("/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents")?
            .as_array()?;
        let rows = sections
            .iter()
            .filter_map(|s| s["itemSectionRenderer"]["contents"].as_array())
            .flatten();
        for row in rows {
            if let Some(channel) = row.get("channelRenderer") {
                let name = extract_renderer_runs_text(channel.get("title"));
                let id = channel["channelId"].as_str()?;
                if is_channel_id(id) && name.to_lowercase().starts_with(&query.to_lowercase()) {
                    result["channel"] = json!({"channelId":id, "channelName":name});
                }
            } else if row.get("videoRenderer").is_some() || row.get("lockupViewModel").is_some() {
                items.push(card(&json!({"richItemRenderer":{"content":row}}))?);
            } else if row.get("adSlotRenderer").is_some() || row.get("promotedSparklesWebRenderer").is_some() {
                continue;
            } else {
                return None;
            }
            offset += 1;
            if offset == size {
                break;
            }
        }
        offset == size || sections.iter().any(|r| r.get("continuationItemRenderer").is_some())
    } else {
        let channel = data.pointer("/metadata/channelMetadataRenderer")?;
        result["id"] = json!(channel["externalId"].as_str()?);
        result["title"] = json!(channel["title"].as_str()?);
        result["description"] = json!(channel["description"].as_str().unwrap_or_default());
        let contents = find_rich_grid_contents(data);
        for row in contents.iter().take(size) {
            if row.get("continuationItemRenderer").is_some() {
                break;
            }
            let mut item = card(row)?;
            if item["channelName"].as_str().is_none_or(str::is_empty) {
                item["channelName"] = result["title"].clone();
            }
            item["channelId"] = result["id"].clone();
            items.push(item);
            offset += 1;
        }
        contents.len() > offset
    };
    if items.is_empty() {
        return None;
    }
    if more {
        result["nextOffset"] = json!(offset);
    }
    result["items"] = Value::Array(items);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "abcdefghijk";
    fn player() -> Value {
        json!({
            "videoDetails":{"videoId":ID, "title":"Test", "lengthSeconds":"74", "viewCount":"987"},
            "playabilityStatus":{"status":"OK"},
            "streamingData":{"adaptiveFormats":[
                {"mimeType":"video/mp4","height":720,"url":"https://v.googlevideo.com/videoplayback?q=720"},
                {"mimeType":"video/mp4","height":1080,"url":"https://v.googlevideo.com/videoplayback?q=1080"},
                {"mimeType":"audio/mp4","url":"https://a.googlevideo.com/videoplayback"},
                {"mimeType":"audio/webm","bitrate":300000,"audioTrack":{"audioIsDefault":false},"url":"https://alt.googlevideo.com/videoplayback"}
            ]}
        })
    }

    #[test]
    fn public_watch_page_selects_quality_and_default_audio() {
        let html = format!("<script>var ytInitialPlayerResponse = {};</script>", player());
        let value = extract_initial_player_response(&html).unwrap();
        let info = metadata(&value, ID).unwrap();
        assert_eq!(info["viewCount"], 987);
        assert_eq!(info["duration"], 74);
        let hit = select(&value, ID, 720).unwrap();
        assert!(hit.url.ends_with("q=720"));
        assert_eq!(hit.audio.as_deref(), Some("https://a.googlevideo.com/videoplayback"));
        assert!(select(&value, ID, 2160).unwrap().url.ends_with("q=1080"));
        assert!(select(&value, "wrongvideo1", 720).is_none());
    }

    #[test]
    fn unusable_or_protected_streams_require_fallback() {
        let mut value = player();
        for url in [
            "https://v.googlevideo.com.evil.example/videoplayback",
            "http://v.googlevideo.com/videoplayback",
            "https://127.0.0.1/videoplayback",
            "https://v.googlevideo.com:9090/videoplayback",
        ] {
            value["streamingData"]["adaptiveFormats"][1]["url"] = json!(url);
            assert!(select(&value, ID, 1080).is_none());
        }
        let mut value = player();
        value["streamingData"]["adaptiveFormats"][1]["signatureCipher"] = json!("encoded");
        assert!(select(&value, ID, 1080).is_none());
        value["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert!(select(&value, ID, 720).is_none());
        let mut value = player();
        value["videoDetails"]["isLive"] = json!(true);
        assert!(select(&value, ID, 720).is_none());
    }

    #[test]
    fn search_counts_channel_cards_and_converts_duration() {
        let data = json!({"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[
            {"itemSectionRenderer":{"contents":[
                {"channelRenderer":{"channelId":"UC1234","title":{"simpleText":"Cinema"}}},
                {"videoRenderer":{"navigationEndpoint":{"watchEndpoint":{"videoId":ID}},
                    "title":{"simpleText":"Sample"}, "lengthText":{"simpleText":"1:14"}}}
            ]}},{"continuationItemRenderer":{}}
        ]}}}}});
        let page = catalog(&data, 24, Some("cinema")).unwrap();
        assert_eq!(page["items"][0]["duration"], 74);
        assert_eq!(page["channel"]["channelId"], "UC1234");
        assert_eq!(page["nextOffset"], 2);
        assert!(catalog(&json!({}), 24, Some("absent")).is_none());
    }

    #[test]
    fn channel_grid_inherits_channel_and_keeps_continuation() {
        let data = json!({"metadata":{"channelMetadataRenderer":{"externalId":"UC1234","title":"Cinema"}},
        "contents":{"twoColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"richGridRenderer":{"contents":[
            {"richItemRenderer":{"content":{"lockupViewModel":{"contentType":"LOCKUP_CONTENT_TYPE_VIDEO","contentId":ID,
                "metadata":{"lockupMetadataViewModel":{"title":{"content":"Test"}}}}}}},
            {"continuationItemRenderer":{}}
        ]}}}}]}}});
        let page = catalog(&data, 30, None).unwrap();
        assert_eq!(page["nextOffset"], 1);
        assert_eq!(page["items"][0]["channelId"], "UC1234");
        assert_eq!(page["items"][0]["channelName"], "Cinema");
    }

    #[test]
    fn chapters_are_ordered_and_deduplicated() {
        let data = json!({"playerOverlays":[
            {"chapterRenderer":{"timeRangeStartMillis":0,"title":{"simpleText":"Opening"}}},
            {"chapterRenderer":{"timeRangeStartMillis":1500,"title":{"simpleText":"Film"}}},
            {"chapterRenderer":{"timeRangeStartMillis":0,"title":{"simpleText":"Repeated"}}}
        ]});
        assert_eq!(
            chapters(&data),
            vec![
                json!({"start":0.0,"title":"Opening"}),
                json!({"start":1.5,"title":"Film"})
            ]
        );
    }
}
