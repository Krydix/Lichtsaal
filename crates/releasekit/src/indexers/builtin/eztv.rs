//! The EZTV API. TV only, and only searchable by IMDb identifier.

use std::collections::{BTreeMap, HashSet};

use async_trait::async_trait;
use serde_json::Value;

use super::{
    BuiltinId, CATEGORY_TV, Endpoint, count, http_url, imdb_id, int, magnet_link, optional_array,
    text, valid_hash,
};
use crate::{
    indexers::{
        Indexer, IndexerError, MediaType, Query, Release, from_unix, info_hash_from_magnet,
        paginate,
    },
    releases,
};

const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 3;

pub struct Eztv {
    endpoint: Endpoint,
}

struct Page {
    /// Number of torrents on the page, including ones that were unusable.
    len: usize,
    /// Total number of torrents the API reports for the show; 0 if unknown.
    total: usize,
    torrents: Vec<Value>,
}

impl Eztv {
    pub fn new(http: vpnnet::HttpClient, base_url: Option<String>) -> Self {
        Self {
            endpoint: Endpoint::new(http, base_url, BuiltinId::Eztv),
        }
    }

    /// Fetches one page. With no `imdb_digits` the API lists its latest
    /// torrents.
    async fn page(
        &self,
        imdb_digits: Option<&str>,
        limit: usize,
        page: usize,
    ) -> Result<Page, IndexerError> {
        let (limit, page) = (limit.to_string(), page.to_string());
        let mut parameters = vec![("limit", limit.as_str()), ("page", page.as_str())];
        if let Some(digits) = imdb_digits {
            parameters.insert(0, ("imdb_id", digits));
        }
        let document = self
            .endpoint
            .get_json("/api/get-torrents", &parameters)
            .await?;
        if !document.is_object() {
            return Err(IndexerError::Parse("expected a JSON object".into()));
        }
        let torrents = optional_array(&document, "torrents")?
            .cloned()
            .unwrap_or_default();
        Ok(Page {
            len: torrents.len(),
            total: usize::try_from(int(&document, "torrents_count")).unwrap_or(0),
            torrents,
        })
    }
}

/// Whether a torrent belongs to the requested season and episode. Season
/// packs (no episode number) match any episode of their season.
fn matches(query: &Query, torrent: &Value, title: &str) -> bool {
    let Some(wanted_season) = query.season else {
        return true;
    };
    let parsed = releases::parse(title);
    // The API reports "0" for values it does not know; fall back to the name.
    let season = match int(torrent, "season") {
        0 => i64::from(parsed.season),
        season => season,
    };
    if season != i64::from(wanted_season) {
        return false;
    }
    let Some(wanted_episode) = query.episode else {
        return true;
    };
    match int(torrent, "episode") {
        0 => parsed.episodes.is_empty() || parsed.episodes.contains(&wanted_episode),
        episode => episode == i64::from(wanted_episode),
    }
}

fn release(torrent: &Value, imdb: &str) -> Option<Release> {
    let magnet = text(torrent, "magnet_url");
    let magnet = if magnet.to_ascii_lowercase().starts_with("magnet:?") {
        magnet
    } else {
        String::new()
    };
    let info_hash = valid_hash(&text(torrent, "hash"))
        .or_else(|| valid_hash(&info_hash_from_magnet(&magnet)))?;
    let mut title = text(torrent, "title");
    if title.is_empty() {
        title = text(torrent, "filename");
    }
    if title.is_empty() {
        return None;
    }
    let seeders = count(torrent, "seeds");
    let mut attributes = BTreeMap::new();
    for (key, value) in [
        ("imdb", imdb.to_string()),
        ("season", text(torrent, "season")),
        ("episode", text(torrent, "episode")),
    ] {
        if !value.is_empty() {
            attributes.insert(key.to_string(), vec![value]);
        }
    }
    Some(Release {
        indexer: BuiltinId::Eztv.display_name().to_string(),
        id: info_hash.clone(),
        guid: info_hash.clone(),
        link: http_url(text(torrent, "episode_url")),
        download_url: if magnet.is_empty() {
            magnet_link(&info_hash, &title)
        } else {
            magnet
        },
        title,
        info_hash,
        size: int(torrent, "size_bytes"),
        seeders,
        peers: seeders.saturating_add(count(torrent, "peers")),
        published_at: from_unix(int(torrent, "date_released_unix")),
        categories: vec![CATEGORY_TV],
        attributes,
    })
}

#[async_trait]
impl Indexer for Eztv {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        let imdb = imdb_id(query);
        if query.media_type != MediaType::Tv || imdb.is_empty() {
            return Ok(Vec::new());
        }
        let digits = &imdb[2..];
        let mut seen = HashSet::new();
        let mut results = Vec::new();
        for number in 1..=MAX_PAGES {
            let page = match self.page(Some(digits), PAGE_SIZE, number).await {
                Ok(page) => page,
                // Keep what the earlier pages returned.
                Err(_) if number > 1 => break,
                Err(error) => return Err(error),
            };
            for torrent in &page.torrents {
                if let Some(release) = release(torrent, &imdb)
                    && matches(query, torrent, &release.title)
                    && seen.insert(release.info_hash.clone())
                {
                    results.push(release);
                }
            }
            if page.len < PAGE_SIZE || (page.total > 0 && number * PAGE_SIZE >= page.total) {
                break;
            }
        }
        Ok(paginate(results, query))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        self.page(None, 1, 1).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use axum::{
        Json, Router, extract::Query as UrlQuery, http::StatusCode, response::IntoResponse,
        routing::get,
    };
    use serde_json::json;

    use super::*;
    use crate::{
        indexers::builtin::tests::{movie, tv, with_imdb},
        testutil::{client, serve},
    };

    fn hash(n: usize) -> String {
        format!("{:040X}", n + 1)
    }
    fn torrent(n: usize, title: &str, season: &str, episode: &str) -> Value {
        json!({
            "id": n, "hash": hash(n), "filename": format!("{title}.mkv"), "title": title,
            "episode_url": format!("https://eztv.invalid/ep/{n}/"),
            "magnet_url": format!("magnet:?xt=urn:btih:{}&dn=x&tr=udp://tracker.invalid:80", hash(n)),
            "imdb_id": "0903747", "season": season, "episode": episode,
            "seeds": 12, "peers": 3, "date_released_unix": 1_500_000_000 + n, "size_bytes": "734003200"
        })
    }
    fn filler(range: std::ops::Range<usize>) -> Vec<Value> {
        range
            .map(|n| {
                torrent(
                    n,
                    &format!("Show S09E{:02} 720p HDTV x264-GRP", n % 90 + 1),
                    "9",
                    &(n % 90 + 1).to_string(),
                )
            })
            .collect()
    }

    /// Serves `pages` for imdb id 0903747 and records the requested pages.
    async fn server(pages: Vec<Value>) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let base = serve(Router::new().route(
            "/api/get-torrents",
            get(move |UrlQuery(params): UrlQuery<HashMap<String, String>>| {
                let get = |key: &str| params.get(key).cloned().unwrap_or_default();
                let page: usize = get("page").parse().unwrap_or(0);
                log.lock().unwrap().push(format!("{}:{}:{}", get("imdb_id"), get("limit"), get("page")));
                let response = match (get("imdb_id").as_str(), pages.get(page.wrapping_sub(1))) {
                    ("0903747", Some(Value::Null)) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    ("0903747", Some(body)) => Json(body.clone()).into_response(),
                    ("", _) if get("limit") == "1" => Json(json!({"torrents_count": 1, "limit": 1, "page": 1, "torrents": [torrent(1, "Any S01E01", "1", "1")]})).into_response(),
                    _ => Json(json!({"imdb_id": get("imdb_id"), "torrents_count": 0, "limit": 100, "page": page})).into_response(),
                };
                async move { response }
            }),
        ))
        .await;
        (base, seen)
    }

    fn page(total: usize, number: usize, torrents: Vec<Value>) -> Value {
        json!({"imdb_id": "0903747", "torrents_count": total, "limit": 100, "page": number, "torrents": torrents})
    }

    #[tokio::test]
    async fn filters_by_season_and_episode() {
        let torrents = vec![
            torrent(1, "Show S01E02 1080p WEB H264-GRP EZTV", "1", "2"),
            torrent(2, "Show S01E03 1080p WEB H264-GRP EZTV", "1", "3"),
            torrent(3, "Show S01 COMPLETE 720p WEB x264-GRP", "1", "0"),
            torrent(4, "Show S02E02 1080p WEB H264-GRP", "2", "2"),
            torrent(5, "Show S01E02 720p HDTV x264-GRP", "0", "0"),
            torrent(6, "Show S01E01-E03 720p HDTV x264-GRP", "", ""),
            torrent(1, "Duplicate hash S01E02", "1", "2"),
            json!({"title": "No hash S01E02", "season": "1", "episode": "2"}),
            json!("junk"),
        ];
        let (base, seen) = server(vec![page(9, 1, torrents)]).await;
        let eztv = Eztv::new(client(), Some(base));
        let show = with_imdb(tv("Show", Some(1), Some(2)), "tt0903747");

        let results = eztv.search(&show).await.unwrap();
        assert_eq!(
            results
                .iter()
                .map(|r| r.info_hash.clone())
                .collect::<Vec<_>>(),
            [1, 3, 5, 6].map(|n| hash(n).to_lowercase())
        );
        assert_eq!(*seen.lock().unwrap(), ["0903747:100:1"]);
        let first = &results[0];
        assert_eq!(first.indexer, "EZTV");
        assert_eq!(first.title, "Show S01E02 1080p WEB H264-GRP EZTV");
        assert_eq!(
            first.download_url,
            format!(
                "magnet:?xt=urn:btih:{}&dn=x&tr=udp://tracker.invalid:80",
                hash(1)
            )
        );
        assert_eq!(
            (first.size, first.seeders, first.peers),
            (734_003_200, 12, 15)
        );
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_500_000_001);
        assert_eq!(first.link, "https://eztv.invalid/ep/1/");
        assert_eq!(first.categories, [5000]);
        assert_eq!(first.attributes["imdb"], ["tt0903747"]);

        let season = eztv
            .search(&with_imdb(tv("Show", Some(1), None), "0903747"))
            .await
            .unwrap();
        assert_eq!(season.len(), 5);
        let everything = eztv
            .search(&with_imdb(tv("", None, None), "tt0903747"))
            .await
            .unwrap();
        assert_eq!(everything.len(), 6);
        eztv.test().await.unwrap();
    }

    #[tokio::test]
    async fn builds_a_magnet_when_the_site_gives_none() {
        let mut bare = torrent(7, "Show S01E02 720p", "1", "2");
        bare["magnet_url"] = json!(null);
        let mut only_magnet = torrent(8, "Show S01E02 480p", "1", "2");
        only_magnet["hash"] = json!("");
        let (base, _) = server(vec![page(2, 1, vec![bare, only_magnet])]).await;
        let results = Eztv::new(client(), Some(base))
            .search(&with_imdb(tv("Show", Some(1), Some(2)), "tt0903747"))
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].download_url.starts_with(&format!(
            "magnet:?xt=urn:btih:{}&dn=Show%20S01E02%20720p&tr=",
            hash(7).to_lowercase()
        )));
        assert_eq!(results[1].info_hash, hash(8).to_lowercase());
    }

    #[tokio::test]
    async fn fetches_at_most_three_pages_while_results_remain() {
        let pages = vec![
            page(1000, 1, filler(0..100)),
            page(1000, 2, filler(100..200)),
            page(1000, 3, filler(200..300)),
            page(1000, 4, filler(300..400)),
        ];
        let (base, seen) = server(pages).await;
        let results = Eztv::new(client(), Some(base))
            .search(&with_imdb(tv("Show", Some(9), None), "tt0903747"))
            .await
            .unwrap();
        assert_eq!(results.len(), 300);
        assert_eq!(
            *seen.lock().unwrap(),
            ["0903747:100:1", "0903747:100:2", "0903747:100:3"]
        );
    }

    #[tokio::test]
    async fn stops_paging_at_the_reported_total_a_short_page_or_an_error() {
        // Exactly one full page in total.
        let (base, seen) = server(vec![page(100, 1, filler(0..100)), page(100, 2, vec![])]).await;
        let query = with_imdb(tv("Show", None, None), "tt0903747");
        assert_eq!(
            Eztv::new(client(), Some(base))
                .search(&query)
                .await
                .unwrap()
                .len(),
            100
        );
        assert_eq!(seen.lock().unwrap().len(), 1);

        // No total reported: a missing "torrents" on page two ends the search.
        let (base, seen) = server(vec![page(0, 1, filler(0..100))]).await;
        assert_eq!(
            Eztv::new(client(), Some(base))
                .search(&query)
                .await
                .unwrap()
                .len(),
            100
        );
        assert_eq!(seen.lock().unwrap().len(), 2);

        // A failing later page keeps the earlier results.
        let (base, seen) = server(vec![page(500, 1, filler(0..100)), Value::Null]).await;
        assert_eq!(
            Eztv::new(client(), Some(base))
                .search(&query)
                .await
                .unwrap()
                .len(),
            100
        );
        assert_eq!(seen.lock().unwrap().len(), 2);

        // A failing first page is an error.
        let (base, _) = server(vec![Value::Null]).await;
        assert!(matches!(
            Eztv::new(client(), Some(base)).search(&query).await,
            Err(IndexerError::Http(_))
        ));
    }

    #[tokio::test]
    async fn needs_tv_and_an_imdb_id() {
        // Port 1 is closed, so any request would be an error rather than empty.
        let eztv = Eztv::new(client(), Some("http://127.0.0.1:1".into()));
        assert_eq!(eztv.search(&tv("Show", Some(1), None)).await, Ok(vec![]));
        assert_eq!(
            eztv.search(&with_imdb(movie("Film", 2020), "tt0903747"))
                .await,
            Ok(vec![])
        );
        assert_eq!(
            eztv.search(&with_imdb(tv("Show", None, None), "nm123"))
                .await,
            Ok(vec![])
        );
        let (base, _) = server(vec![]).await;
        assert_eq!(
            Eztv::new(client(), Some(base))
                .search(&with_imdb(tv("Show", None, None), "tt0903747"))
                .await,
            Ok(vec![])
        );
    }
}
