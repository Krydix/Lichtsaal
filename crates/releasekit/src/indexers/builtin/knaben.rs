//! The Knaben meta-search API.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    BuiltinId, CATEGORY_MOVIES, CATEGORY_TV, Endpoint, count, http_url, int, magnet_link,
    optional_array, parse_iso8601, search_text, text, valid_hash,
};
use crate::indexers::{
    Indexer, IndexerError, MediaType, Query, Release, info_hash_from_magnet, paginate,
};

/// Knaben's top-level category groups.
const GROUP_TV: i64 = 2_000_000;
const GROUP_MOVIES: i64 = 3_000_000;

pub struct Knaben {
    endpoint: Endpoint,
}

impl Knaben {
    pub fn new(http: vpnnet::HttpClient, base_url: Option<String>) -> Self {
        Self {
            endpoint: Endpoint::new(http, base_url, BuiltinId::Knaben),
        }
    }

    async fn fetch(
        &self,
        terms: &str,
        categories: &[i64],
        size: usize,
    ) -> Result<Vec<Release>, IndexerError> {
        let request = json!({
            "search_type": "100%",
            "search_field": "title",
            "query": terms,
            "order_by": "seeders",
            "order_direction": "desc",
            "categories": categories,
            "from": 0,
            "size": size,
            "hide_unsafe": true,
            "hide_xxx": true,
        });
        let document = self.endpoint.post_json("/v1", &request).await?;
        if !document.is_object() {
            return Err(IndexerError::Parse("expected a JSON object".into()));
        }
        Ok(optional_array(&document, "hits")?
            .into_iter()
            .flatten()
            .filter_map(release)
            .collect())
    }
}

fn release(hit: &Value) -> Option<Release> {
    let magnet = text(hit, "magnetUrl");
    let magnet = if magnet.to_ascii_lowercase().starts_with("magnet:?") {
        magnet
    } else {
        String::new()
    };
    // Some trackers only publish .torrent files; without a hash or magnet
    // there is nothing to download.
    let info_hash =
        valid_hash(&text(hit, "hash")).or_else(|| valid_hash(&info_hash_from_magnet(&magnet)))?;
    let title = text(hit, "title");
    if title.is_empty() {
        return None;
    }
    let ids: Vec<i64> = hit
        .get("categoryId")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .collect();
    let mut categories = Vec::new();
    for id in &ids {
        let mapped = match id / 1_000_000 * 1_000_000 {
            GROUP_MOVIES => CATEGORY_MOVIES,
            GROUP_TV => CATEGORY_TV,
            _ => continue,
        };
        if !categories.contains(&mapped) {
            categories.push(mapped);
        }
    }
    let mut attributes = BTreeMap::new();
    for (key, values) in [
        ("tracker", vec![text(hit, "tracker")]),
        ("category", vec![text(hit, "category")]),
        ("knaben_category", ids.iter().map(i64::to_string).collect()),
    ] {
        let values: Vec<String> = values.into_iter().filter(|v| !v.is_empty()).collect();
        if !values.is_empty() {
            attributes.insert(key.to_string(), values);
        }
    }
    let seeders = count(hit, "seeders");
    Some(Release {
        indexer: BuiltinId::Knaben.display_name().to_string(),
        id: info_hash.clone(),
        guid: info_hash.clone(),
        link: http_url(text(hit, "details")),
        download_url: if magnet.is_empty() {
            magnet_link(&info_hash, &title)
        } else {
            magnet
        },
        title,
        info_hash,
        size: int(hit, "bytes"),
        seeders,
        peers: seeders.saturating_add(count(hit, "peers")),
        published_at: parse_iso8601(&text(hit, "date")),
        categories,
        attributes,
    })
}

#[async_trait]
impl Indexer for Knaben {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        let terms = search_text(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let group = match query.media_type {
            MediaType::Movie => GROUP_MOVIES,
            MediaType::Tv => GROUP_TV,
        };
        Ok(paginate(self.fetch(&terms, &[group], 50).await?, query))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        self.fetch("test", &[GROUP_MOVIES], 1).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use axum::{Json, Router, http::HeaderMap, routing::post};

    use super::*;
    use crate::{
        indexers::builtin::tests::{movie, tv, with_imdb},
        testutil::{client, serve},
    };

    fn expected_request(query: &str, category: i64, size: usize) -> Value {
        json!({"search_type": "100%", "search_field": "title", "query": query, "order_by": "seeders", "order_direction": "desc",
               "categories": [category], "from": 0, "size": size, "hide_unsafe": true, "hide_xxx": true})
    }

    async fn server() -> String {
        serve(Router::new().route(
            "/v1",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                if headers.get("content-type").and_then(|v| v.to_str().ok()) != Some("application/json") {
                    return Json(json!(["bad content type"]));
                }
                if body == expected_request("Arrival 2016", 3_000_000, 50) {
                    return Json(json!({
                        "hits": [
                            {"id": "a", "title": "Arrival.2016.1080p.BluRay.x264-GRP", "hash": "0123456789ABCDEF0123456789ABCDEF01234567",
                             "magnetUrl": "magnet:?xt=urn:btih:0123456789ABCDEF0123456789ABCDEF01234567&dn=Arrival&tr=udp://tracker.invalid:1",
                             "bytes": 7340032000u64, "seeders": 40, "peers": 5, "date": "2016-11-10T20:00:00+00:00",
                             "tracker": "SomeTracker", "category": "Movies HD", "categoryId": [3000000, 3001000],
                             "details": "https://tracker.invalid/t/1", "link": "https://tracker.invalid/dl/1.torrent"},
                            {"title": "Hash only", "hash": "1111111111111111111111111111111111111111", "magnetUrl": null,
                             "bytes": "12", "seeders": "3", "peers": null, "date": "not a date", "details": "javascript:alert(1)"},
                            {"title": "Magnet only", "hash": null,
                             "magnetUrl": "magnet:?xt=urn:btih:2222222222222222222222222222222222222222", "categoryId": [2001000, "x"]},
                            {"title": "Neither", "hash": null, "magnetUrl": null, "link": "https://tracker.invalid/dl/2.torrent"},
                            {"title": "Not a magnet", "magnetUrl": "https://tracker.invalid/x"},
                            {"hash": "3333333333333333333333333333333333333333"},
                            null
                        ],
                        "total": {"value": 7, "relation": "eq"}, "max_score": null
                    }));
                }
                if body == expected_request("The Bear S01E02", 2_000_000, 50) {
                    return Json(json!({"hits": [], "total": {"value": 0}}));
                }
                if body == expected_request("Empty", 3_000_000, 50) {
                    return Json(json!({"total": {"value": 0}}));
                }
                if body == expected_request("test", 3_000_000, 1) {
                    return Json(json!({"hits": null}));
                }
                Json(json!([format!("unexpected request {body}")]))
            }),
        ))
        .await
    }

    #[tokio::test]
    async fn search_posts_the_documented_request_and_maps_hits() {
        let knaben = Knaben::new(client(), Some(server().await));
        let results = knaben.search(&movie("Arrival", 2016)).await.unwrap();
        assert_eq!(
            results.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            [
                "Arrival.2016.1080p.BluRay.x264-GRP",
                "Hash only",
                "Magnet only"
            ]
        );
        let first = &results[0];
        assert_eq!(first.indexer, "Knaben");
        assert_eq!(first.info_hash, "0123456789abcdef0123456789abcdef01234567");
        assert!(first.download_url.starts_with(
            "magnet:?xt=urn:btih:0123456789ABCDEF0123456789ABCDEF01234567&dn=Arrival&tr="
        ));
        assert_eq!(
            (first.size, first.seeders, first.peers),
            (7_340_032_000, 40, 45)
        );
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_478_808_000);
        assert_eq!(first.link, "https://tracker.invalid/t/1");
        assert_eq!(first.categories, [2000]);
        assert_eq!(first.attributes["tracker"], ["SomeTracker"]);
        assert_eq!(first.attributes["knaben_category"], ["3000000", "3001000"]);

        let hash_only = &results[1];
        assert!(hash_only.download_url.starts_with(
            "magnet:?xt=urn:btih:1111111111111111111111111111111111111111&dn=Hash%20only&tr="
        ));
        assert_eq!(
            (hash_only.size, hash_only.seeders, hash_only.peers),
            (12, 3, 3)
        );
        assert_eq!(
            (hash_only.published_at, hash_only.link.as_str()),
            (None, "")
        );
        assert!(hash_only.categories.is_empty());

        assert_eq!(results[2].info_hash, "2".repeat(40));
        assert_eq!(results[2].categories, [5000]);
    }

    #[tokio::test]
    async fn empty_shapes_and_id_only_queries_return_nothing() {
        let knaben = Knaben::new(client(), Some(server().await));
        assert_eq!(
            knaben.search(&tv("The Bear", Some(1), Some(2))).await,
            Ok(vec![])
        );
        assert_eq!(knaben.search(&movie("Empty", 0)).await, Ok(vec![]));
        assert_eq!(
            knaben.search(&with_imdb(movie("", 0), "tt1")).await,
            Ok(vec![])
        );
        knaben.test().await.unwrap();
        let odd = knaben.search(&movie("Odd", 0)).await;
        assert!(matches!(odd, Err(IndexerError::Parse(_))), "{odd:?}");
    }
}
