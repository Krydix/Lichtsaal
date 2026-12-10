//! The Torrents-CSV search service.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;

use super::{
    BuiltinId, Endpoint, count, int, magnet_link, optional_array, search_text, text, valid_hash,
};
use crate::indexers::{Indexer, IndexerError, Query, Release, from_unix, paginate};

pub struct TorrentsCsv {
    endpoint: Endpoint,
}

impl TorrentsCsv {
    pub fn new(http: vpnnet::HttpClient, base_url: Option<String>) -> Self {
        Self {
            endpoint: Endpoint::new(http, base_url, BuiltinId::TorrentsCsv),
        }
    }

    async fn fetch(&self, terms: &str, size: &str) -> Result<Vec<Release>, IndexerError> {
        let document = self
            .endpoint
            .get_json("/service/search", &[("q", terms), ("size", size)])
            .await?;
        if !document.is_object() {
            return Err(IndexerError::Parse("expected a JSON object".into()));
        }
        let torrents = optional_array(&document, "torrents")?;
        Ok(torrents.into_iter().flatten().filter_map(release).collect())
    }
}

fn release(torrent: &Value) -> Option<Release> {
    let info_hash = valid_hash(&text(torrent, "infohash"))?;
    let title = text(torrent, "name");
    if title.is_empty() {
        return None;
    }
    let seeders = count(torrent, "seeders");
    let mut attributes = BTreeMap::new();
    if torrent.get("completed").is_some_and(|v| !v.is_null()) {
        attributes.insert(
            "completed".to_string(),
            vec![int(torrent, "completed").to_string()],
        );
    }
    Some(Release {
        indexer: BuiltinId::TorrentsCsv.display_name().to_string(),
        id: info_hash.clone(),
        guid: info_hash.clone(),
        link: String::new(),
        download_url: magnet_link(&info_hash, &title),
        title,
        info_hash,
        size: int(torrent, "size_bytes"),
        seeders,
        peers: seeders.saturating_add(count(torrent, "leechers")),
        published_at: from_unix(int(torrent, "created_unix")),
        // The service does not categorize its results.
        categories: Vec::new(),
        attributes,
    })
}

#[async_trait]
impl Indexer for TorrentsCsv {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        let terms = search_text(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        Ok(paginate(self.fetch(&terms, "50").await?, query))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        self.fetch("test", "1").await.map(|_| ())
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
        testutil::{client, serve},
    };

    async fn server() -> String {
        serve(Router::new().route(
            "/service/search",
            get(|UrlQuery(params): UrlQuery<HashMap<String, String>>| async move {
                match (params.get("q").map(String::as_str), params.get("size").map(String::as_str)) {
                    (Some("Arrival 2016"), Some("50")) => Json(json!({
                        "torrents": [
                            {"infohash": "0123456789ABCDEF0123456789abcdef01234567", "name": "Arrival 2016 1080p BluRay x264",
                             "size_bytes": 7340032000u64, "seeders": 40, "leechers": 5, "completed": 900,
                             "created_unix": 1478808000, "scraped_date": 1700000000},
                            {"infohash": "1111111111111111111111111111111111111111", "name": "Strings", "size_bytes": "12",
                             "seeders": "3", "leechers": null, "created_unix": "1478808000"},
                            {"infohash": null, "name": "No hash"},
                            {"infohash": "2222222222222222222222222222222222222222"},
                            []
                        ],
                        "next": 12345
                    })),
                    (Some("The Bear S01"), Some("50")) => Json(json!({"torrents": null, "next": null})),
                    (Some("Empty"), Some("50")) => Json(json!({})),
                    (Some("test"), Some("1")) => Json(json!({"torrents": []})),
                    other => Json(json!([format!("unexpected {other:?}")])),
                }
            }),
        ))
        .await
    }

    #[tokio::test]
    async fn search_maps_results() {
        let indexer = TorrentsCsv::new(client(), Some(server().await));
        let results = indexer.search(&movie("Arrival", 2016)).await.unwrap();
        assert_eq!(results.len(), 2);
        let first = &results[0];
        assert_eq!(first.indexer, "Torrents-CSV");
        assert_eq!(first.info_hash, "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(first.id, first.info_hash);
        assert!(first.download_url.starts_with(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Arrival%202016"
        ));
        assert_eq!(
            (first.size, first.seeders, first.peers),
            (7_340_032_000, 40, 45)
        );
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_478_808_000);
        assert_eq!(first.attributes["completed"], ["900"]);
        assert_eq!(
            (results[1].size, results[1].seeders, results[1].peers),
            (12, 3, 3)
        );
        assert!(results[1].attributes.is_empty());
    }

    #[tokio::test]
    async fn empty_shapes_and_id_only_queries_return_nothing() {
        let indexer = TorrentsCsv::new(client(), Some(server().await));
        assert_eq!(
            indexer.search(&tv("The Bear", Some(1), None)).await,
            Ok(vec![])
        );
        assert_eq!(indexer.search(&movie("Empty", 0)).await, Ok(vec![]));
        assert_eq!(
            indexer.search(&with_imdb(movie("", 0), "tt1")).await,
            Ok(vec![])
        );
        indexer.test().await.unwrap();
        let result = indexer.search(&movie("Other", 0)).await;
        assert!(matches!(result, Err(IndexerError::Parse(_))), "{result:?}");
    }
}
