//! Navigation is local to this window. Only explicit commands affect the shared player.
use lichtsaal_server::DesktopApi;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Section {
    Library,
    Movies,
    Shows,
    Youtube,
    Queue,
    Films,
    Series,
    Activity,
    Settings,
    Tracks,
}

use Section::*;
impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Library => "Library",
            Movies => "Movies",
            Shows => "TV Shows",
            Youtube => "YouTube",
            Queue => "Queue",
            Films => "Find movies",
            Series => "Find TV shows",
            Activity => "Activity",
            Settings => "Settings",
            Tracks => "Playback",
        }
    }
    pub fn searchable(self) -> bool {
        matches!(self, Library | Movies | Shows | Youtube | Films | Series)
    }
    pub fn library(self) -> bool {
        matches!(self, Library | Movies | Shows)
    }
}

pub const PAGE: usize = 24;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Page {
    Main(Section),
    Detail(Section, String),
    Channel(String),
    Video(Value),
    Releases(String),
    Devices,
    Match(bool, i64),
    Season(Value, u64),
}
impl Page {
    pub fn section(&self) -> Section {
        match self {
            Self::Main(s) | Self::Detail(s, _) => *s,
            Self::Channel(_) | Self::Video(_) => Youtube,
            Self::Devices | Self::Match(..) => Settings,
            Self::Releases(_) => Activity,
            Self::Season(..) => Series,
        }
    }
}

pub fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}
pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn art(item: &Value) -> &str {
    ["poster", "posterUrl", "thumbnail", "fanart"]
        .into_iter()
        .map(|k| text(item, k))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
pub fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn youtube_path(term: &str) -> anyhow::Result<String> {
    let candidate = if term.contains("://") {
        term.to_owned()
    } else {
        format!("https://{term}")
    };
    if let Ok(url) = url::Url::parse(&candidate) {
        let host = url.host_str().unwrap_or_default().trim_start_matches("www.");
        let mut parts = url.path().trim_start_matches('/').split('/');
        let first = parts.next().unwrap_or_default();
        let second = parts.next().unwrap_or_default();
        let valid = |s: &str| s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'));
        let id = match host {
            "youtu.be" => first.to_string(),
            "youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtube-nocookie.com" => match first {
                "watch" => url
                    .query_pairs()
                    .find(|(k, _)| k == "v")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default(),
                "live" | "embed" | "shorts" => second.to_string(),
                "channel" if valid(second) && !second.is_empty() => {
                    return Ok(format!("/api/catalog/channel/{second}"));
                }
                name if name.starts_with('@') => return Ok(format!("/api/catalog/channel/{}", encode(name))),
                _ => String::new(),
            },
            _ => String::new(),
        };
        if id.len() == 11 && valid(&id) {
            return Ok(format!("/api/catalog/video/{id}"));
        }
        anyhow::ensure!(
            !term.contains("://") && !term.contains(".com/") && !term.contains("youtu.be/"),
            "Paste a YouTube video or channel link."
        );
    }
    Ok(format!("/api/catalog/search?q={}", encode(term)))
}

pub async fn load(api: &DesktopApi, page: &Page, query: &str, continuation: &str) -> anyhow::Result<Value> {
    let path = match page {
        Page::Main(Library) => {
            let (movies, shows) = tokio::try_join!(
                api.get("/api/kodi/library/movies"),
                api.get("/api/kodi/library/tvshows")
            )?;
            let mut items: Vec<_> = list(&movies["items"])
                .iter()
                .chain(list(&shows["items"]))
                .cloned()
                .collect();
            items.sort_by_key(|v| std::cmp::Reverse(v["addedAt"].as_u64().unwrap_or_default()));
            return Ok(json!({"items":items}));
        }
        Page::Main(Movies) => "/api/kodi/library/movies".into(),
        Page::Main(Shows) => "/api/kodi/library/tvshows".into(),
        Page::Main(Youtube) if query.is_empty() => format!("/api/catalog/home?continuation={}", encode(continuation)),
        Page::Main(Youtube) => {
            let path = youtube_path(query)?;
            let joiner = if path.contains('?') { '&' } else { '?' };
            if continuation.is_empty() || path.starts_with("/api/catalog/video/") {
                path
            } else {
                format!("{path}{joiner}offset={}", encode(continuation))
            }
        }
        Page::Channel(id) if continuation.is_empty() => format!("/api/catalog/channel/{}", encode(id)),
        Page::Channel(id) => format!("/api/catalog/channel/{}?offset={}", encode(id), encode(continuation)),
        Page::Video(video) => format!("/api/catalog/watch/{}", encode(text(video, "id"))),
        Page::Main(Queue) => "/api/queue".into(),
        Page::Main(Films | Series) => {
            let kind = if page.section() == Films { "movie" } else { "tv" };
            let action = if query.is_empty() { "discover" } else { "search" };
            format!("/api/media/v1/catalog/{action}?type={kind}&q={}", encode(query))
        }
        Page::Match(movie, _) => {
            if query.is_empty() {
                return Ok(json!({"items":[]}));
            }
            let kind = if *movie { "movie" } else { "tv" };
            format!("/api/media/v1/catalog/search?type={kind}&q={}", encode(query))
        }
        Page::Detail(section, path) => {
            let mut item = api.get(path).await?;
            if section.library() {
                item["canMatch"] = json!(api.get("/api/player").await?["player"] == "builtin");
            }
            return Ok(item);
        }
        Page::Season(show, season) => format!(
            "/api/media/v1/catalog/tv/{}/seasons/{season}",
            encode(text(&show["media"], "id"))
        ),
        Page::Main(Activity) => "/api/media/v1/activity".into(),
        Page::Releases(id) => format!("/api/media/v1/requests/{}/releases", encode(id)),
        Page::Main(Tracks) => "/api/player/options".into(),
        Page::Devices => "/api/devices/discover".into(),
        Page::Main(Settings) => {
            let (langs, options, player, account, vpn, tmdb, sources, imports, browser, snapshot, folders, downloads) = tokio::join!(
                api.get("/api/settings/languages"),
                api.get("/api/player/options"),
                api.get("/api/player"),
                api.get("/api/account/session"),
                api.get("/api/vpn/status"),
                api.get("/api/media/v1/settings/tmdb"),
                api.get("/api/media/v1/settings/indexers"),
                api.get("/api/account/import"),
                api.get("/api/account/browser"),
                api.get("/api/queue"),
                api.library_settings(),
                api.get("/api/media/v1/settings/downloads")
            );
            let player = player?;
            return Ok(
                json!({"folders":folders?, "languages":langs?, "options":options.ok(),"player":player["player"],"kodiConfigured":player["kodiConfigured"],"account":account.ok(),
                "vpn":vpn.ok(),"tmdb":tmdb.ok(),"sources":sources.ok(),"downloads":downloads.ok(),"imports":imports.ok(),"browser":browser.ok(),"kodi":snapshot?["kodi"],
                "ytDlp":api.yt_dlp_updates().map(|updates| updates.status())}),
            );
        }
    };
    let mut path = path;
    if !continuation.is_empty() && !path.contains("/home?") {
        path.push(if path.contains('?') { '&' } else { '?' });
        path.push_str(&format!("offset={}", continuation.parse::<usize>()?));
    }
    api.get(&path).await
}

pub fn details(section: Section, item: &Value) -> Page {
    if section.library() {
        let kind = if item["type"] == "movies" { "movies" } else { "tvshows" };
        Page::Detail(section, format!("/api/kodi/library/{kind}/{}", item["id"]))
    } else {
        let kind = if section == Films { "movie" } else { "tv" };
        Page::Detail(
            section,
            format!("/api/media/v1/catalog/{kind}/{}", encode(text(&item["media"], "id"))),
        )
    }
}

pub fn library_items<'a>(items: &'a [Value], query: &str, unwatched: bool) -> Vec<&'a Value> {
    let needle = query.trim().to_lowercase();
    items
        .iter()
        .filter(|v| {
            (!unwatched || v["watched"] != true)
                && (needle.is_empty()
                    || text(v, "title").to_lowercase().contains(&needle)
                    || list(&v["genre"])
                        .iter()
                        .any(|g| g.as_str().unwrap_or_default().to_lowercase().contains(&needle)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_and_links_are_data_only() {
        assert_eq!(youtube_path("a & b").unwrap(), "/api/catalog/search?q=a+%26+b");
        assert_eq!(
            youtube_path("https://youtu.be/abcdefghijk?t=42").unwrap(),
            "/api/catalog/video/abcdefghijk"
        );
        assert!(youtube_path("https://example.com/watch?v=abcdefghijk").is_err());
        assert!(youtube_path("https://youtube.com/watch?v=../x").is_err());
    }
    #[test]
    fn library_filter_preserves_types() {
        let rows = json!([{"id":7,"type":"tvshows","title":"Dark","genre":["Mystery"]},{"id":7,"type":"movies","title":"DARK","watched":true}]);
        let items = library_items(list(&rows), "dark", true);
        assert_eq!(items.len(), 1);
        assert!(matches!(details(Library,items[0]),Page::Detail(_,path) if path.ends_with("tvshows/7")));
        assert_eq!(library_items(list(&rows), "myst", false).len(), 1);
    }
}

/// Only keep what the card controls need from the shared queue.
#[derive(Clone, Default, PartialEq)]
pub struct VideoStatus {
    pub playing: String,
    pub next: String,
    pub queued: std::collections::HashSet<String>,
}

impl VideoStatus {
    pub fn from_snapshot(data: &Value) -> Self {
        let playing = &data["nowPlaying"];
        let queue = list(&data["queue"]);
        Self {
            playing: if playing["source"] == "youtube" {
                text(playing, "id").into()
            } else {
                String::new()
            },
            next: queue.first().map_or_else(String::new, |v| text(v, "id").into()),
            queued: queue.iter().map(|v| text(v, "id").into()).collect(),
        }
    }

    pub fn can_play_next(&self, id: &str) -> bool {
        !id.is_empty() && id != self.playing && id != self.next
    }
}

#[test]
fn card_status_tracks_shared_queue_and_ignores_local_playback_ids() {
    let mut snapshot = json!({"nowPlaying":{"source":"youtube","id":"a"}, "queue":[{"id":"b"},{"id":"c"}]});
    let status = VideoStatus::from_snapshot(&snapshot);
    assert!(!status.can_play_next("a"));
    assert!(!status.can_play_next("b"));
    assert!(status.can_play_next("c"));
    assert!(status.queued.contains("c"));
    snapshot["nowPlaying"]["source"] = json!("kodi");
    snapshot["queue"] = json!([]);
    let status = VideoStatus::from_snapshot(&snapshot);
    assert!(status.can_play_next("a"));
    assert!(status.queued.is_empty());
}
