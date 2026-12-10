//! The provider-neutral contract used to discover downloadable releases.
//!
//! Implementations receive a [`vpnnet::HttpClient`] and have no other way to
//! reach the network.

pub mod builtin;
pub mod torznab;

use std::collections::BTreeMap;

use async_trait::async_trait;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// The kind of catalog item being searched for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    #[default]
    Movie,
    Tv,
}

/// A release search without provider-specific parameters. `external_ids`
/// uses lower-case namespaces such as `imdb`, `tmdb` and `tvdb`. Season and
/// episode are optional because season zero is meaningful.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub media_type: MediaType,
    pub title: String,
    pub year: i32,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub external_ids: BTreeMap<String, String>,
    pub categories: Vec<i32>,
    pub limit: usize,
    pub offset: usize,
}

impl Query {
    /// Checks the invariants shared by all indexer implementations.
    pub fn validate(&self) -> Result<(), IndexerError> {
        let invalid = |message: &str| Err(IndexerError::InvalidQuery(message.to_string()));
        if self.title.trim().is_empty() && self.external_ids.is_empty() {
            return invalid("title or external ID is required");
        }
        if self.media_type == MediaType::Movie && (self.season.is_some() || self.episode.is_some())
        {
            return invalid("season and episode are only valid for TV searches");
        }
        if self.season.is_some_and(|s| s < 0) {
            return invalid("season cannot be negative");
        }
        if self.episode.is_some_and(|e| e < 0) {
            return invalid("episode cannot be negative");
        }
        if self.year < 0 {
            return invalid("year cannot be negative");
        }
        if self
            .external_ids
            .iter()
            .any(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
        {
            return invalid("external ID namespace and value are required");
        }
        Ok(())
    }

    /// The trimmed external ID for a namespace, compared case-insensitively.
    /// Empty when absent.
    pub fn external_id(&self, namespace: &str) -> &str {
        external_id(&self.external_ids, namespace)
    }
}

pub(crate) fn external_id<'a>(ids: &'a BTreeMap<String, String>, namespace: &str) -> &'a str {
    ids.iter()
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(namespace))
        .map_or("", |(_, value)| value.trim())
}

/// A normalized indexer result. `attributes` preserves extended provider
/// data without making the contract depend on one protocol.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub indexer: String,
    pub id: String,
    pub title: String,
    pub guid: String,
    pub link: String,
    /// A `magnet:` URI or an HTTP(S) URL of a .torrent file.
    pub download_url: String,
    /// Lower-case hex; empty when unknown.
    pub info_hash: String,
    pub size: i64,
    pub seeders: i32,
    /// Seeders plus leechers.
    pub peers: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub published_at: Option<OffsetDateTime>,
    pub categories: Vec<i32>,
    pub attributes: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IndexerError {
    #[error("indexer query: {0}")]
    InvalidQuery(String),
    #[error("indexer configuration: {0}")]
    Config(String),
    #[error("the indexer rejected the credentials")]
    Unauthorized,
    #[error("the indexer rate limit was reached")]
    RateLimited,
    #[error("indexer request failed: {0}")]
    Http(String),
    #[error("invalid indexer response: {0}")]
    Parse(String),
    #[error("the indexer request timed out")]
    Timeout,
}

impl IndexerError {
    /// The error for a non-success HTTP status.
    pub(crate) fn from_status(status: StatusCode) -> Self {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Self::Unauthorized,
            StatusCode::TOO_MANY_REQUESTS => Self::RateLimited,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => Self::Timeout,
            other => Self::Http(format!("unexpected HTTP status {other}")),
        }
    }
}

impl From<vpnnet::HttpError> for IndexerError {
    fn from(error: vpnnet::HttpError) -> Self {
        use vpnnet::HttpError;
        match error {
            HttpError::Timeout => Self::Timeout,
            HttpError::Network(e) if e.kind() == std::io::ErrorKind::TimedOut => Self::Timeout,
            HttpError::TooLarge => Self::Parse("response is too large".into()),
            HttpError::Status(status) => Self::from_status(status),
            HttpError::Url(message) => Self::Config(format!("invalid URL: {message}")),
            other => Self::Http(other.to_string()),
        }
    }
}

/// Searches a release provider.
#[async_trait]
pub trait Indexer: Send + Sync {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError>;
    /// Checks that the provider is reachable and speaks the expected
    /// protocol.
    async fn test(&self) -> Result<(), IndexerError>;
}

/// A deterministic [`Indexer`] for tests. `search` validates the query, then
/// fails with `error` when set, and otherwise returns copies of `releases`
/// with the query's offset and limit applied.
#[derive(Clone, Debug, Default)]
pub struct StaticIndexer {
    pub releases: Vec<Release>,
    pub error: Option<String>,
}

#[async_trait]
impl Indexer for StaticIndexer {
    async fn search(&self, query: &Query) -> Result<Vec<Release>, IndexerError> {
        query.validate()?;
        self.test().await?;
        Ok(paginate(self.releases.clone(), query))
    }

    async fn test(&self) -> Result<(), IndexerError> {
        match &self.error {
            Some(message) => Err(IndexerError::Http(message.clone())),
            None => Ok(()),
        }
    }
}

/// Applies the query's offset and limit (zero limit means unlimited).
pub(crate) fn paginate(releases: Vec<Release>, query: &Query) -> Vec<Release> {
    let limit = if query.limit == 0 {
        usize::MAX
    } else {
        query.limit
    };
    releases
        .into_iter()
        .skip(query.offset)
        .take(limit)
        .collect()
}

/// Canonical lower-case hex form of a BitTorrent info hash given as 40 or 64
/// hex digits or 32 base32 characters. Empty when the value is anything else.
pub(crate) fn normalize_info_hash(value: &str) -> String {
    let value = value.trim();
    if (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return value.to_ascii_lowercase();
    }
    if value.len() == 32 {
        let mut bits = 0u64;
        let mut count = 0;
        let mut out = String::with_capacity(40);
        for byte in value.bytes() {
            let digit = match byte.to_ascii_uppercase() {
                c @ b'A'..=b'Z' => c - b'A',
                c @ b'2'..=b'7' => c - b'2' + 26,
                _ => return String::new(),
            };
            bits = (bits << 5) | u64::from(digit);
            count += 5;
            while count >= 4 {
                count -= 4;
                out.push(char::from_digit(((bits >> count) & 0xf) as u32, 16).unwrap_or('0'));
            }
        }
        return out;
    }
    String::new()
}

/// The info hash named by a magnet URI's `xt=urn:btih:` parameter.
pub(crate) fn info_hash_from_magnet(value: &str) -> String {
    let Ok(parsed) = url::Url::parse(value.trim()) else {
        return String::new();
    };
    if parsed.scheme() != "magnet" {
        return String::new();
    }
    const PREFIX: &str = "urn:btih:";
    parsed
        .query_pairs()
        .filter(|(key, _)| key == "xt")
        .find_map(|(_, topic)| {
            let head = topic.get(..PREFIX.len())?;
            head.eq_ignore_ascii_case(PREFIX)
                .then(|| normalize_info_hash(&topic[PREFIX.len()..]))
        })
        .unwrap_or_default()
}

/// A positive Unix timestamp in seconds as a UTC time.
pub(crate) fn from_unix(seconds: i64) -> Option<OffsetDateTime> {
    if seconds <= 0 {
        return None;
    }
    OffsetDateTime::from_unix_timestamp(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn static_returns_limited_copy() {
        let provider = StaticIndexer {
            releases: vec![
                Release {
                    title: "one".into(),
                    categories: vec![2000],
                    attributes: BTreeMap::from([("source".to_string(), vec!["one".to_string()])]),
                    ..Release::default()
                },
                Release {
                    title: "two".into(),
                    ..Release::default()
                },
                Release {
                    title: "three".into(),
                    ..Release::default()
                },
            ],
            error: None,
        };
        let query = Query {
            title: "test".into(),
            offset: 1,
            limit: 1,
            ..Query::default()
        };
        let results = provider.search(&query).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "two");

        let mut all = provider
            .search(&Query {
                title: "test".into(),
                ..Query::default()
            })
            .await
            .unwrap();
        assert_eq!(all.len(), 3);
        all[0].categories[0] = 9999;
        all[0].attributes.get_mut("source").unwrap()[0] = "changed".into();
        assert_eq!(provider.releases[0].categories[0], 2000);
        assert_eq!(provider.releases[0].attributes["source"][0], "one");

        let past_end = provider
            .search(&Query {
                title: "test".into(),
                offset: 9,
                ..Query::default()
            })
            .await
            .unwrap();
        assert!(past_end.is_empty());
    }

    #[tokio::test]
    async fn static_reports_configured_error_and_validates() {
        let failing = StaticIndexer {
            releases: vec![],
            error: Some("boom".into()),
        };
        let query = Query {
            title: "test".into(),
            ..Query::default()
        };
        assert_eq!(
            failing.search(&query).await,
            Err(IndexerError::Http("boom".into()))
        );
        assert!(failing.test().await.is_err());
        let invalid = StaticIndexer::default().search(&Query::default()).await;
        assert!(matches!(invalid, Err(IndexerError::InvalidQuery(_))));
    }

    #[test]
    fn query_validation() {
        let movie_season = Query {
            title: "movie".into(),
            season: Some(1),
            ..Query::default()
        };
        assert!(matches!(
            movie_season.validate(),
            Err(IndexerError::InvalidQuery(_))
        ));
        let by_id = Query {
            media_type: MediaType::Tv,
            external_ids: BTreeMap::from([("tvdb".to_string(), "123".to_string())]),
            ..Query::default()
        };
        assert_eq!(by_id.validate(), Ok(()));
        let negative = Query {
            media_type: MediaType::Tv,
            title: "x".into(),
            episode: Some(-1),
            ..Query::default()
        };
        assert!(negative.validate().is_err());
        let blank_id = Query {
            title: "x".into(),
            external_ids: BTreeMap::from([("imdb".to_string(), " ".to_string())]),
            ..Query::default()
        };
        assert!(blank_id.validate().is_err());
    }

    #[test]
    fn info_hash_forms() {
        assert_eq!(normalize_info_hash(&"AB".repeat(20)), "ab".repeat(20));
        assert_eq!(
            normalize_info_hash("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            "0".repeat(40)
        );
        assert_eq!(
            normalize_info_hash("77777777777777777777777777777777"),
            "f".repeat(40)
        );
        assert_eq!(normalize_info_hash("not a hash"), "");
        assert_eq!(normalize_info_hash(&"é".repeat(20)), "");
        assert_eq!(
            info_hash_from_magnet(&format!("magnet:?dn=x&xt=URN:BTIH:{}", "C".repeat(40))),
            "c".repeat(40)
        );
        assert_eq!(info_hash_from_magnet("magnet:?xt=urn:é"), "");
        assert_eq!(
            info_hash_from_magnet("http://example.invalid/?xt=urn:btih:x"),
            ""
        );
    }
}
