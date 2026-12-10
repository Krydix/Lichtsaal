//! The Pirate Bay's JSON search API.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;

use super::{
    BuiltinId, CATEGORY_MOVIES, CATEGORY_TV, Endpoint, count, imdb_id, int, magnet_link,
    search_text, text, valid_hash,
};
use crate::indexers::{Indexer, IndexerError, MediaType, Query, Release, from_unix, paginate};

/// Site categories accepted for movie searches: Movies, Movies DVDR, HD
/// Movies, 3D and UHD/4K Movies.
const MOVIE_CATEGORIES: [i64; 5] = [201, 202, 207, 209, 211];
/// Site categories accepted for TV searches: TV Shows, HD TV Shows and
/// UHD/4K TV Shows.
const TV_CATEGORIES: [i64; 3] = [205, 208, 212];

pub struct ApiBay {
    endpoint: Endpoint,
}

impl ApiBay {
    pub fn new(http: vpnnet::HttpClient, base_url: Option<String>) -> Self {
        Self {
            endpoint: Endpoint::new(http, base_url, BuiltinId::ApiBay),
        }
    }

    /// Searches all video (`cat=200`) and returns the raw result rows.
    async fn rows(&self, terms: &str) -> Result<Vec<Value>, IndexerError> {
        match self
            .endpoint
            .get_json("/q.php", &[("q", terms), ("cat", "200")])
            .await?
        {
            Value::Array(rows) => Ok(rows),
            _ => Err(IndexerError::Parse(
                "expected a JSON array of results".into(),
            )),
        }
    }
}

fn release(row: &Value, media_type: MediaType) -> Option<Release> {
    // An empty result set is one placeholder row with id "0" and a zero hash.
    let info_hash = valid_hash(&text(row, "info_hash"))?;
    let id = text(row, "id");
    let title = text(row, "name");
    if id == "0" || title.is_empty() {
        return None;
    }
    let category = int(row, "category");
    let (wanted, mapped): (&[i64], i32) = match media_type {
        MediaType::Movie => (&MOVIE_CATEGORIES, CATEGORY_MOVIES),
        MediaType::Tv => (&TV_CATEGORIES, CATEGORY_TV),
    };
    // Rows without a category are kept; rows in another category are not.
    if category != 0 && !wanted.contains(&category) {
        return None;
    }
    let seeders = count(row, "seeders");
    let mut attributes = BTreeMap::new();
    for (key, field) in [
        ("category", "category"),
        ("imdb", "imdb"),
        ("files", "num_files"),
        ("uploader", "username"),
        ("status", "status"),
    ] {
        let value = text(row, field);
        if !value.is_empty() {
            attributes.insert(key.to_string(), vec![value]);
        }
    }
    Some(Release {
        indexer: BuiltinId::ApiBay.display_name().to_string(),
        guid: if id.is_empty() {
            info_hash.clone()
        } else {
            format!("apibay:{id}")
        },
        id: if id.is_empty() { info_hash.clone() } else { id },
        link: String::new(),
        download_url: magnet_link(&info_hash, &title),
        title,
        info_hash,
        size: int(row, "size"),
        seeders,
        peers: seeders.saturating_add(count(row, "leechers")),
        published_at: from_unix(int(row, "added")),
        categories: vec![mapped],
        attributes,
    })
}

#[async_trait]
impl Indexer for ApiBay {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        let mut terms = search_text(query);
        if terms.is_empty() {
            // The site also matches IMDb identifiers.
            terms = imdb_id(query);
        }
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.rows(&terms).await?;
        Ok(paginate(
            rows.iter()
                .filter_map(|row| release(row, query.media_type))
                .collect(),
            query,
        ))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        self.rows("test").await.map(|_| ())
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

    fn fixture() -> Value {
        json!([
            {"id": "101", "name": "Arrival.2016.1080p.BluRay.x264-GRP", "info_hash": "0123456789ABCDEF0123456789ABCDEF01234567",
             "leechers": "5", "seeders": "40", "num_files": "3", "size": "7340032000", "username": "someone",
             "added": "1478808000", "status": "vip", "category": "207", "imdb": "tt2543164"},
            {"id": 102, "name": "Arrival 2016 2160p UHD", "info_hash": "1111111111111111111111111111111111111111",
             "leechers": 1, "seeders": 2, "size": 9, "added": 0, "category": 211},
            {"id": "103", "name": "Arrival S01E01 720p", "info_hash": "2222222222222222222222222222222222222222",
             "leechers": "0", "seeders": "9", "size": "1", "added": "1478808000", "category": "208"},
            {"id": "104", "name": "Arrival soundtrack", "info_hash": "3333333333333333333333333333333333333333", "category": "101"},
            {"id": "105", "name": "No category", "info_hash": "4444444444444444444444444444444444444444", "seeders": "x"},
            {"id": "106", "name": "Bad hash", "info_hash": "xyz", "category": "201"},
            {"id": "107", "name": "", "info_hash": "5555555555555555555555555555555555555555", "category": "201"},
            "junk", null, 7, {}
        ])
    }

    async fn server() -> String {
        serve(Router::new().route(
            "/q.php",
            get(|UrlQuery(params): UrlQuery<HashMap<String, String>>| async move {
                if params.get("cat").map(String::as_str) != Some("200") {
                    return Json(json!({"error": "cat"}));
                }
                match params.get("q").map(String::as_str) {
                    Some("Arrival 2016" | "Arrival S01E01" | "tt2543164" | "test") => Json(fixture()),
                    Some("Nothing 1999") => Json(json!([{"id": "0", "name": "No results returned",
                        "info_hash": "0000000000000000000000000000000000000000", "leechers": "0", "seeders": "0",
                        "num_files": "0", "size": "0", "username": "", "added": "0", "status": "member", "category": "0", "imdb": ""}])),
                    other => Json(json!({"error": format!("unexpected q {other:?}")})),
                }
            }),
        ))
        .await
    }

    #[tokio::test]
    async fn movie_search_maps_and_filters_rows() {
        let apibay = ApiBay::new(client(), Some(server().await));
        let results = apibay.search(&movie("Arrival", 2016)).await.unwrap();
        assert_eq!(
            results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["101", "102", "105"]
        );
        let first = &results[0];
        assert_eq!(first.indexer, "The Pirate Bay");
        assert_eq!(first.title, "Arrival.2016.1080p.BluRay.x264-GRP");
        assert_eq!(first.info_hash, "0123456789abcdef0123456789abcdef01234567");
        assert!(first.download_url.starts_with(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Arrival.2016"
        ));
        assert_eq!(
            (first.size, first.seeders, first.peers),
            (7_340_032_000, 40, 45)
        );
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_478_808_000);
        assert_eq!(first.categories, [2000]);
        assert_eq!(first.attributes["imdb"], ["tt2543164"]);
        assert_eq!(first.attributes["category"], ["207"]);
        assert_eq!(
            (
                results[1].seeders,
                results[1].peers,
                results[1].published_at
            ),
            (2, 3, None)
        );
        assert_eq!(results[2].seeders, 0);

        let limited = apibay
            .search(&Query {
                limit: 1,
                offset: 1,
                ..movie("Arrival", 2016)
            })
            .await
            .unwrap();
        assert_eq!(
            limited.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["102"]
        );
    }

    #[tokio::test]
    async fn tv_search_and_id_only_search() {
        let apibay = ApiBay::new(client(), Some(format!("{}/", server().await)));
        let results = apibay
            .search(&tv("Arrival", Some(1), Some(1)))
            .await
            .unwrap();
        assert_eq!(
            results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["103", "105"]
        );
        assert_eq!(results[0].categories, [5000]);
        let by_id = apibay
            .search(&with_imdb(movie("", 0), "tt2543164"))
            .await
            .unwrap();
        assert_eq!(by_id.len(), 3);
        apibay.test().await.unwrap();
    }

    #[tokio::test]
    async fn no_results_placeholder_is_empty() {
        let apibay = ApiBay::new(client(), Some(server().await));
        assert_eq!(apibay.search(&movie("Nothing", 1999)).await, Ok(vec![]));
    }

    #[tokio::test]
    async fn unexpected_shape_is_a_parse_error() {
        let apibay = ApiBay::new(client(), Some(server().await));
        let result = apibay.search(&movie("Something else", 0)).await;
        assert!(matches!(result, Err(IndexerError::Parse(_))), "{result:?}");
    }
}
