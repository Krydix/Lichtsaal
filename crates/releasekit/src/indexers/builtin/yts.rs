//! The YTS movie API. Movies only.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;

use super::{
    BuiltinId, CATEGORY_MOVIES, Endpoint, count, http_url, imdb_id, int, magnet_link,
    optional_array, text, valid_hash,
};
use crate::indexers::{Indexer, IndexerError, MediaType, Query, Release, from_unix, paginate};

pub struct Yts {
    endpoint: Endpoint,
}

impl Yts {
    pub fn new(http: vpnnet::HttpClient, base_url: Option<String>) -> Self {
        Self {
            endpoint: Endpoint::new(http, base_url, BuiltinId::Yts),
        }
    }

    /// Returns the `movies` array of a `list_movies` call; empty when the
    /// API reports no results.
    async fn movies(&self, parameters: &[(&str, &str)]) -> Result<Vec<Value>, IndexerError> {
        let document = self
            .endpoint
            .get_json("/api/v2/list_movies.json", parameters)
            .await?;
        if !document.is_object() {
            return Err(IndexerError::Parse("expected a JSON object".into()));
        }
        let status = text(&document, "status");
        if !status.is_empty() && !status.eq_ignore_ascii_case("ok") {
            let message: String = text(&document, "status_message")
                .chars()
                .take(200)
                .collect();
            return Err(IndexerError::Http(format!(
                "YTS reported status {status:?}: {message}"
            )));
        }
        let data = match document.get("data") {
            Some(data) if data.is_object() => data,
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(_) => return Err(IndexerError::Parse("\"data\" is not an object".into())),
        };
        Ok(optional_array(data, "movies")?.cloned().unwrap_or_default())
    }
}

/// `Title.2019.1080p.BluRay.x264-YTS`: a scene-style name that
/// [`crate::releases::parse`] understands, built from the API's fields.
fn release_title(title: &str, year: i64, torrent: &Value) -> String {
    let mut parts: Vec<String> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    if year > 0 {
        parts.push(year.to_string());
    }
    let quality = text(torrent, "quality");
    if quality.chars().all(|c| c.is_ascii_alphanumeric()) && !quality.is_empty() {
        parts.push(quality);
    }
    match text(torrent, "type").to_ascii_lowercase().as_str() {
        "bluray" => parts.push("BluRay".into()),
        "web" | "webrip" => parts.push("WEBRip".into()),
        _ => {}
    }
    let codec = text(torrent, "video_codec");
    if matches!(
        codec.to_ascii_lowercase().as_str(),
        "x264" | "x265" | "h264" | "h265" | "hevc" | "av1" | "xvid"
    ) {
        parts.push(codec);
    }
    format!("{}-YTS", parts.join("."))
}

fn releases(movie: &Value) -> Vec<Release> {
    let mut title = text(movie, "title");
    if title.is_empty() {
        title = text(movie, "title_english");
    }
    if title.is_empty() {
        title = text(movie, "title_long");
    }
    let year = int(movie, "year");
    let imdb = text(movie, "imdb_code");
    let link = http_url(text(movie, "url"));
    let Some(torrents) = movie.get("torrents").and_then(Value::as_array) else {
        return Vec::new();
    };
    if title.is_empty() {
        return Vec::new();
    }
    torrents
        .iter()
        .filter_map(|torrent| {
            let info_hash = valid_hash(&text(torrent, "hash"))?;
            let name = release_title(&title, year, torrent);
            let seeders = count(torrent, "seeds");
            let mut attributes = BTreeMap::new();
            for (key, value) in [
                ("imdb", imdb.clone()),
                ("quality", text(torrent, "quality")),
                ("type", text(torrent, "type")),
                ("video_codec", text(torrent, "video_codec")),
                ("bit_depth", text(torrent, "bit_depth")),
                ("audio_channels", text(torrent, "audio_channels")),
            ] {
                if !value.is_empty() {
                    attributes.insert(key.to_string(), vec![value]);
                }
            }
            Some(Release {
                indexer: BuiltinId::Yts.display_name().to_string(),
                id: info_hash.clone(),
                guid: info_hash.clone(),
                link: link.clone(),
                download_url: magnet_link(&info_hash, &name),
                title: name,
                info_hash,
                size: int(torrent, "size_bytes"),
                seeders,
                peers: seeders.saturating_add(count(torrent, "peers")),
                published_at: from_unix(int(torrent, "date_uploaded_unix")),
                categories: vec![CATEGORY_MOVIES],
                attributes,
            })
        })
        .collect()
}

#[async_trait]
impl Indexer for Yts {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        if query.media_type != MediaType::Movie {
            return Ok(Vec::new());
        }
        let imdb = imdb_id(query);
        let by_id = !imdb.is_empty();
        let term = if by_id {
            imdb.as_str()
        } else {
            query.title.trim()
        };
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let movies = self
            .movies(&[("query_term", term), ("limit", "50")])
            .await?;
        let wanted = |movie: &&Value| {
            if by_id {
                // An IMDb search is exact; drop anything the API adds.
                let code = text(movie, "imdb_code");
                return code.is_empty() || code.eq_ignore_ascii_case(&imdb);
            }
            // A title search is fuzzy: keep the requested year, give or take
            // one for regional release dates.
            let year = int(movie, "year");
            query.year == 0 || year == 0 || (year - i64::from(query.year)).abs() <= 1
        };
        Ok(paginate(
            movies.iter().filter(wanted).flat_map(releases).collect(),
            query,
        ))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        self.movies(&[("limit", "1")]).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axum::{Json, Router, extract::Query as UrlQuery, routing::get};
    use serde_json::json;

    use super::*;
    use crate::{
        indexers::builtin::tests::{movie, tv, with_imdb},
        releases::{Kind, parse},
        testutil::{client, serve},
    };

    fn blade_runner() -> Value {
        json!({
            "id": 7, "url": "https://yts.invalid/movies/blade-runner-2049-2017", "imdb_code": "tt1856101",
            "title": "Blade Runner 2049", "title_long": "Blade Runner 2049 (2017)", "year": 2017,
            "torrents": [
                {"hash": "0123456789ABCDEF0123456789ABCDEF01234567", "quality": "1080p", "type": "bluray", "video_codec": "x264",
                 "bit_depth": "8", "audio_channels": "5.1", "seeds": 100, "peers": 20, "size": "2.5 GB",
                 "size_bytes": 2684354560u64, "date_uploaded_unix": 1515000000},
                {"hash": "1111111111111111111111111111111111111111", "quality": "2160p", "type": "web", "video_codec": "x265",
                 "seeds": "7", "peers": "1", "size_bytes": "5368709120", "date_uploaded_unix": "1515000001"},
                {"hash": "2222222222222222222222222222222222222222", "quality": "3D", "type": "bluray"},
                {"hash": "", "quality": "720p"},
                "junk"
            ]
        })
    }

    async fn server() -> String {
        serve(Router::new().route(
            "/api/v2/list_movies.json",
            get(|UrlQuery(params): UrlQuery<HashMap<String, String>>| async move {
                let ok = |movies: Value| json!({"status": "ok", "status_message": "Query was successful", "data": {"movie_count": 1, "limit": 50, "movies": movies}});
                if params.get("limit").map(String::as_str) == Some("1") && !params.contains_key("query_term") {
                    return Json(ok(json!([blade_runner()])));
                }
                if params.get("limit").map(String::as_str) != Some("50") {
                    return Json(json!(["bad limit"]));
                }
                Json(match params.get("query_term").map(String::as_str) {
                    Some("tt1856101") => ok(json!([blade_runner(), {"title": "Other", "year": 2000, "imdb_code": "tt0000001",
                        "torrents": [{"hash": "9999999999999999999999999999999999999999"}]}])),
                    Some("Blade Runner") => ok(json!([
                        blade_runner(),
                        {"title": "Blade Runner", "year": 1982, "imdb_code": "tt0083658",
                         "torrents": [{"hash": "3333333333333333333333333333333333333333", "quality": "720p", "type": "bluray", "video_codec": "x264"}]},
                        {"title": "No torrents", "year": 1982},
                        {"year": 1982, "torrents": [{"hash": "4444444444444444444444444444444444444444"}]}
                    ])),
                    Some("Nothing") => json!({"status": "ok", "data": {"movie_count": 0, "limit": 50, "page_number": 1}}),
                    Some("Broken") => json!({"status": "error", "status_message": "internal failure"}),
                    other => json!([format!("unexpected {other:?}")]),
                })
            }),
        ))
        .await
    }

    #[tokio::test]
    async fn imdb_search_builds_parseable_titles() {
        let yts = Yts::new(client(), Some(server().await));
        let results = yts
            .search(&with_imdb(
                movie("ignored when an id is present", 2017),
                "tt1856101",
            ))
            .await
            .unwrap();
        assert_eq!(
            results.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            [
                "Blade.Runner.2049.2017.1080p.BluRay.x264-YTS",
                "Blade.Runner.2049.2017.2160p.WEBRip.x265-YTS",
                "Blade.Runner.2049.2017.3D.BluRay-YTS"
            ]
        );
        let first = &results[0];
        assert_eq!(first.indexer, "YTS");
        assert_eq!(first.info_hash, "0123456789abcdef0123456789abcdef01234567");
        assert!(first.download_url.starts_with("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Blade.Runner.2049.2017.1080p.BluRay.x264-YTS&tr="));
        assert_eq!(
            (first.size, first.seeders, first.peers),
            (2_684_354_560, 100, 120)
        );
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_515_000_000);
        assert_eq!(
            first.link,
            "https://yts.invalid/movies/blade-runner-2049-2017"
        );
        assert_eq!(first.categories, [2000]);
        assert_eq!(first.attributes["imdb"], ["tt1856101"]);
        assert_eq!(
            (results[1].size, results[1].seeders, results[1].peers),
            (5_368_709_120, 7, 8)
        );

        let parsed = parse(&first.title);
        assert_eq!(parsed.title, "Blade Runner 2049");
        assert_eq!((parsed.kind, parsed.year), (Kind::Movie, 2017));
        assert_eq!(
            (
                parsed.resolution.as_str(),
                parsed.source.as_str(),
                parsed.video_codec.as_str()
            ),
            ("1080p", "blu-ray", "h264")
        );
        assert_eq!(parsed.release_group, "YTS");
        let web = parse(&results[1].title);
        assert_eq!(
            (
                web.resolution.as_str(),
                web.source.as_str(),
                web.video_codec.as_str()
            ),
            ("2160p", "web-rip", "h265")
        );
    }

    #[tokio::test]
    async fn title_search_filters_by_year() {
        let yts = Yts::new(client(), Some(server().await));
        let results = yts.search(&movie(" Blade Runner ", 1982)).await.unwrap();
        // The 1982 film, plus the entry without a title is dropped and the 2017 film is filtered out.
        assert_eq!(
            results.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            ["Blade.Runner.1982.720p.BluRay.x264-YTS"]
        );
        let any_year = yts.search(&movie("Blade Runner", 0)).await.unwrap();
        assert_eq!(any_year.len(), 4);
    }

    #[tokio::test]
    async fn empty_tv_and_error_statuses() {
        let yts = Yts::new(client(), Some(server().await));
        assert_eq!(yts.search(&movie("Nothing", 0)).await, Ok(vec![]));
        // TV is not this provider's business; the fixture would fail the request.
        assert_eq!(
            yts.search(&with_imdb(tv("Blade Runner", None, None), "tt1856101"))
                .await,
            Ok(vec![])
        );
        let broken = yts.search(&movie("Broken", 0)).await;
        assert!(
            matches!(&broken, Err(IndexerError::Http(m)) if m.contains("internal failure")),
            "{broken:?}"
        );
        let odd = yts.search(&movie("Odd", 0)).await;
        assert!(matches!(odd, Err(IndexerError::Parse(_))), "{odd:?}");
        yts.test().await.unwrap();
    }
}
