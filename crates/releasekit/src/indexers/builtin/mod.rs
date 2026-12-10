//! Built-in indexers for public sites that need no account or API key.
//!
//! The sites move domains from time to time, so every provider accepts an
//! optional base URL. Their JSON is parsed defensively: numbers may arrive
//! as strings, optional fields may be missing, and an unusable shape is an
//! [`IndexerError::Parse`] rather than a panic.

mod apibay;
mod eztv;
mod knaben;
mod torrents_csv;
mod yts;

use std::sync::Arc;

use bytes::Bytes;
use http::Method;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use url::Url;
use vpnnet::{HttpClient, HttpResponse};

pub use apibay::ApiBay;
pub use eztv::Eztv;
pub use knaben::Knaben;
pub use torrents_csv::TorrentsCsv;
pub use yts::Yts;

use super::{Indexer, IndexerError, MediaType, Query, normalize_info_hash};

/// Torznab-style category assigned to movie results.
pub(crate) const CATEGORY_MOVIES: i32 = 2000;
/// Torznab-style category assigned to TV results.
pub(crate) const CATEGORY_TV: i32 = 5000;

/// Well-known public trackers added to every magnet link built here.
pub const TRACKERS: [&str; 10] = [
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.openbittorrent.com:6969/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://explodie.org:6969/announce",
    "udp://tracker.dler.org:6969/announce",
    "http://tracker.opentrackr.org:1337/announce",
    "https://tracker.tamersunion.org:443/announce",
];

/// Everything except RFC 3986 unreserved characters is percent-encoded.
const MAGNET_ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Builds `magnet:?xt=urn:btih:<hash>&dn=<name>&tr=...` with the built-in
/// tracker list. A recognizable info hash is written as lower-case hex; `dn`
/// is omitted when the name is blank.
pub fn magnet_link(info_hash: &str, display_name: &str) -> String {
    let normalized = normalize_info_hash(info_hash);
    let hash = if normalized.is_empty() {
        info_hash.trim()
    } else {
        &normalized
    };
    let mut link = format!(
        "magnet:?xt=urn:btih:{}",
        utf8_percent_encode(hash, MAGNET_ENCODE)
    );
    let name = display_name.trim();
    if !name.is_empty() {
        link.push_str(&format!("&dn={}", utf8_percent_encode(name, MAGNET_ENCODE)));
    }
    for tracker in TRACKERS {
        link.push_str(&format!(
            "&tr={}",
            utf8_percent_encode(tracker, MAGNET_ENCODE)
        ));
    }
    link
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BuiltinId {
    ApiBay,
    Yts,
    Eztv,
    TorrentsCsv,
    Knaben,
}

impl BuiltinId {
    pub const ALL: [BuiltinId; 5] = [
        Self::ApiBay,
        Self::Yts,
        Self::Eztv,
        Self::TorrentsCsv,
        Self::Knaben,
    ];

    /// Stable identifier for configuration and storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiBay => "apibay",
            Self::Yts => "yts",
            Self::Eztv => "eztv",
            Self::TorrentsCsv => "torrents-csv",
            Self::Knaben => "knaben",
        }
    }

    /// The name shown to users and written to `Release::indexer`.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::ApiBay => "The Pirate Bay",
            Self::Yts => "YTS",
            Self::Eztv => "EZTV",
            Self::TorrentsCsv => "Torrents-CSV",
            Self::Knaben => "Knaben",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::ApiBay => "https://apibay.org",
            Self::Yts => "https://yts.mx",
            Self::Eztv => "https://eztvx.to",
            Self::TorrentsCsv => "https://torrents-csv.com",
            Self::Knaben => "https://api.knaben.org",
        }
    }

    /// The inverse of [`as_str`](Self::as_str).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|id| id.as_str() == value)
    }

    /// Builds this provider; `None` uses its default base URL.
    pub fn build(self, http: HttpClient, base_url: Option<String>) -> Arc<dyn Indexer> {
        match self {
            Self::ApiBay => Arc::new(ApiBay::new(http, base_url)),
            Self::Yts => Arc::new(Yts::new(http, base_url)),
            Self::Eztv => Arc::new(Eztv::new(http, base_url)),
            Self::TorrentsCsv => Arc::new(TorrentsCsv::new(http, base_url)),
            Self::Knaben => Arc::new(Knaben::new(http, base_url)),
        }
    }
}

impl std::fmt::Display for BuiltinId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Every built-in provider at its default base URL.
pub fn builtin_indexers(http: &HttpClient) -> Vec<(BuiltinId, Arc<dyn Indexer>)> {
    BuiltinId::ALL
        .into_iter()
        .map(|id| (id, id.build(http.clone(), None)))
        .collect()
}

/// A provider's HTTP client and base URL.
#[derive(Clone)]
pub(crate) struct Endpoint {
    http: HttpClient,
    base_url: String,
}

impl Endpoint {
    pub(crate) fn new(http: HttpClient, base_url: Option<String>, id: BuiltinId) -> Self {
        let base_url = base_url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());
        Self {
            http,
            base_url: base_url.unwrap_or_else(|| id.default_base_url().to_string()),
        }
    }

    /// The base URL joined with `path` and the form-encoded parameters.
    fn url(&self, path: &str, parameters: &[(&str, &str)]) -> Result<Url, IndexerError> {
        let invalid = || {
            IndexerError::Config(
                "base URL must be an absolute HTTP(S) URL without credentials".to_string(),
            )
        };
        let base = Url::parse(&self.base_url).map_err(|_| invalid())?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none_or(str::is_empty)
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err(invalid());
        }
        let mut url = base.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.set_path(&format!("{}{path}", base.path().trim_end_matches('/')));
        if !parameters.is_empty() {
            url.query_pairs_mut().extend_pairs(parameters);
        }
        Ok(url)
    }

    pub(crate) async fn get_json(
        &self,
        path: &str,
        parameters: &[(&str, &str)],
    ) -> Result<Value, IndexerError> {
        let url = self.url(path, parameters)?;
        let response = self
            .http
            .request(
                Method::GET,
                url.as_str(),
                &[("Accept", "application/json")],
                None,
            )
            .await?;
        decode_json(response)
    }

    pub(crate) async fn post_json(&self, path: &str, body: &Value) -> Result<Value, IndexerError> {
        let url = self.url(path, &[])?;
        let headers = [
            ("Accept", "application/json"),
            ("Content-Type", "application/json"),
        ];
        let response = self
            .http
            .request(
                Method::POST,
                url.as_str(),
                &headers,
                Some(Bytes::from(body.to_string())),
            )
            .await?;
        decode_json(response)
    }
}

fn decode_json(response: HttpResponse) -> Result<Value, IndexerError> {
    if !response.status.is_success() {
        return Err(IndexerError::from_status(response.status));
    }
    serde_json::from_slice(&response.body).map_err(|_| {
        let html = response.body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<');
        IndexerError::Parse(
            if html {
                "expected JSON, got an HTML page"
            } else {
                "response is not valid JSON"
            }
            .into(),
        )
    })
}

/// A non-negative integer from a JSON number or numeric string; 0 otherwise.
pub(crate) fn int(object: &Value, key: &str) -> i64 {
    let number = match object.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => {
            let s = s.trim();
            s.parse::<i64>().ok().or_else(|| {
                s.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(|f| f as i64)
            })
        }
        _ => None,
    };
    number.unwrap_or(0).max(0)
}

/// Like [`int`], saturated to `i32`.
pub(crate) fn count(object: &Value, key: &str) -> i32 {
    i32::try_from(int(object, key)).unwrap_or(i32::MAX)
}

/// A trimmed string from a JSON string or number; empty otherwise.
pub(crate) fn text(object: &Value, key: &str) -> String {
    match object.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// An optional array field. Missing and `null` are `None`; any other
/// non-array value is a parse error.
pub(crate) fn optional_array<'a>(
    object: &'a Value,
    key: &str,
) -> Result<Option<&'a Vec<Value>>, IndexerError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => Ok(Some(items)),
        Some(_) => Err(IndexerError::Parse(format!("{key:?} is not an array"))),
    }
}

/// A lower-case hex info hash, or `None` for missing, malformed and all-zero
/// values.
pub(crate) fn valid_hash(value: &str) -> Option<String> {
    let hash = normalize_info_hash(value);
    (!hash.is_empty() && hash.bytes().any(|b| b != b'0')).then_some(hash)
}

/// `value` when it is an HTTP(S) URL, otherwise empty.
pub(crate) fn http_url(value: String) -> String {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        value
    } else {
        String::new()
    }
}

/// The `imdb` external ID as `tt` followed by digits, or empty.
pub(crate) fn imdb_id(query: &Query) -> String {
    let raw = query.external_id("imdb");
    let digits = raw
        .get(..2)
        .filter(|p| p.eq_ignore_ascii_case("tt"))
        .map_or(raw, |_| &raw[2..]);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    format!("tt{digits}")
}

/// Free-text search terms: `"<title> <year>"` for movies, `"<title> S01E02"`
/// or `"<title> S01"` for TV. Punctuation is dropped because the sites match
/// whole words. Empty when the query has no title.
pub(crate) fn search_text(query: &Query) -> String {
    let mut words = String::new();
    for c in query.title.chars() {
        if c.is_alphanumeric() {
            words.push(c);
        } else if !matches!(c, '\'' | '\u{2019}') && !words.ends_with(' ') {
            words.push(' ');
        }
    }
    let mut out = words.trim().to_string();
    if out.is_empty() {
        return out;
    }
    match (query.media_type, query.season, query.episode) {
        (MediaType::Movie, _, _) if query.year > 0 => out.push_str(&format!(" {}", query.year)),
        (MediaType::Tv, Some(season), Some(episode)) => {
            out.push_str(&format!(" S{season:02}E{episode:02}"))
        }
        (MediaType::Tv, Some(season), None) => out.push_str(&format!(" S{season:02}")),
        _ => {}
    }
    out
}

/// Parses an ISO 8601 timestamp, treating a missing zone as UTC.
pub(crate) fn parse_iso8601(value: &str) -> Option<OffsetDateTime> {
    let value = value.trim().replacen(' ', "T", 1);
    if value.is_empty() {
        return None;
    }
    let candidates = [
        value.clone(),
        format!("{value}Z"),
        format!("{value}T00:00:00Z"),
    ];
    candidates
        .iter()
        .find_map(|candidate| OffsetDateTime::parse(candidate, &Rfc3339).ok())
        .map(|t| t.to_offset(UtcOffset::UTC))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use axum::{Router, http::StatusCode};

    use super::*;
    use crate::testutil::{client, serve};

    pub fn movie(title: &str, year: i32) -> Query {
        Query {
            title: title.into(),
            year,
            ..Query::default()
        }
    }
    pub fn tv(title: &str, season: Option<i32>, episode: Option<i32>) -> Query {
        Query {
            media_type: MediaType::Tv,
            title: title.into(),
            season,
            episode,
            ..Query::default()
        }
    }
    pub fn with_imdb(mut query: Query, id: &str) -> Query {
        query.external_ids = BTreeMap::from([("imdb".to_string(), id.to_string())]);
        query
    }

    #[test]
    fn magnet_link_shape() {
        let link = magnet_link(&"AB".repeat(20), "Some Movie (2019) & more");
        assert!(
            link.starts_with(&format!(
                "magnet:?xt=urn:btih:{}&dn=Some%20Movie%20%282019%29%20%26%20more&tr=",
                "ab".repeat(20)
            )),
            "{link}"
        );
        assert_eq!(link.matches("&tr=").count(), TRACKERS.len());
        assert!(link.contains("&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce"));
        assert_eq!(
            crate::indexers::info_hash_from_magnet(&link),
            "ab".repeat(20)
        );
        let parsed = Url::parse(&link).unwrap();
        let trackers: Vec<String> = parsed
            .query_pairs()
            .filter(|(k, _)| k == "tr")
            .map(|(_, v)| v.into_owned())
            .collect();
        assert_eq!(trackers, TRACKERS);
        assert!(!magnet_link("abc", " ").contains("&dn="));
    }

    #[test]
    fn search_text_forms() {
        assert_eq!(
            search_text(&movie("Spider-Man: No Way Home", 2021)),
            "Spider Man No Way Home 2021"
        );
        assert_eq!(
            search_text(&movie("Schindler's List", 0)),
            "Schindlers List"
        );
        assert_eq!(
            search_text(&tv("The Bear", Some(1), Some(2))),
            "The Bear S01E02"
        );
        assert_eq!(search_text(&tv("The Bear", Some(12), None)), "The Bear S12");
        assert_eq!(search_text(&tv("The Bear", None, None)), "The Bear");
        assert_eq!(search_text(&with_imdb(movie(" ", 2020), "tt1")), "");
    }

    #[test]
    fn lenient_json_accessors() {
        let v = serde_json::json!({"a": "12", "b": 7, "c": "x", "d": -4, "e": 3.9, "f": " 5.0 ", "g": null, "h": [1], "big": "99999999999"});
        assert_eq!(
            ["a", "b", "c", "d", "e", "f", "g", "h", "missing"].map(|k| int(&v, k)),
            [12, 7, 0, 0, 3, 5, 0, 0, 0]
        );
        assert_eq!(count(&v, "big"), i32::MAX);
        assert_eq!(text(&v, "b"), "7");
        assert_eq!(text(&v, "g"), "");
        assert!(optional_array(&v, "g").unwrap().is_none());
        assert!(optional_array(&v, "h").unwrap().is_some());
        assert!(optional_array(&v, "a").is_err());
        assert_eq!(int(&serde_json::json!("not an object"), "a"), 0);
    }

    #[test]
    fn ids_and_dates() {
        assert_eq!(imdb_id(&with_imdb(movie("x", 0), "tt0133093")), "tt0133093");
        assert_eq!(imdb_id(&with_imdb(movie("x", 0), "0133093")), "tt0133093");
        assert_eq!(imdb_id(&with_imdb(movie("x", 0), "tt13x")), "");
        assert_eq!(imdb_id(&with_imdb(movie("x", 0), "é1")), "");
        assert_eq!(imdb_id(&movie("x", 0)), "");
        assert_eq!(valid_hash(&"0".repeat(40)), None);
        assert_eq!(valid_hash("nope"), None);
        for value in [
            "2024-03-05T10:20:30+00:00",
            "2024-03-05T10:20:30Z",
            "2024-03-05T10:20:30",
            "2024-03-05 10:20:30",
            "2024-03-05T11:20:30.123+01:00",
        ] {
            assert_eq!(
                parse_iso8601(value).map(|t| t.unix_timestamp()),
                Some(1_709_634_030),
                "{value}"
            );
        }
        assert_eq!(
            parse_iso8601("2024-03-05").map(|t| t.unix_timestamp()),
            Some(1_709_596_800)
        );
        assert_eq!(parse_iso8601("soon"), None);
        assert_eq!(parse_iso8601(""), None);
    }

    #[test]
    fn ids_round_trip_and_registry_is_complete() {
        for id in BuiltinId::ALL {
            assert_eq!(BuiltinId::parse(id.as_str()), Some(id));
            assert!(!id.display_name().is_empty());
            assert!(id.default_base_url().starts_with("https://"));
        }
        assert_eq!(BuiltinId::parse("nope"), None);
        let all = builtin_indexers(&client());
        assert_eq!(
            all.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            BuiltinId::ALL
        );
    }

    #[tokio::test]
    async fn bad_base_url_is_a_config_error() {
        for base in [
            "ftp://example.invalid",
            "not a url",
            "https://user:pw@example.invalid",
        ] {
            for id in BuiltinId::ALL {
                let indexer = id.build(client(), Some(base.to_string()));
                let query = with_imdb(
                    if id == BuiltinId::Yts {
                        movie("x", 0)
                    } else {
                        tv("x", None, None)
                    },
                    "tt1",
                );
                let result = indexer.search(&query).await;
                assert!(
                    matches!(result, Err(IndexerError::Config(_))),
                    "{id} {base}: {result:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn every_provider_maps_http_failures_and_junk_bodies() {
        type Check = fn(&IndexerError) -> bool;
        let cases: [(StatusCode, &'static str, Check); 7] = [
            (StatusCode::TOO_MANY_REQUESTS, "slow down", |e| {
                *e == IndexerError::RateLimited
            }),
            (StatusCode::FORBIDDEN, "<html>blocked</html>", |e| {
                *e == IndexerError::Unauthorized
            }),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "",
                |e| matches!(e, IndexerError::Http(m) if m.contains("503")),
            ),
            (
                StatusCode::OK,
                "<!DOCTYPE html><html>challenge</html>",
                |e| matches!(e, IndexerError::Parse(m) if m.contains("HTML")),
            ),
            (StatusCode::OK, "", |e| matches!(e, IndexerError::Parse(_))),
            (StatusCode::OK, "\"just a string\"", |e| {
                matches!(e, IndexerError::Parse(_))
            }),
            (
                StatusCode::OK,
                "{\"torrents\": 5, \"hits\": \"x\", \"status\": \"ok\", \"data\": {\"movies\": {}}}",
                |e| matches!(e, IndexerError::Parse(_)),
            ),
        ];
        for (status, body, expected) in cases {
            let base = serve(Router::new().fallback(move || async move { (status, body) })).await;
            for id in BuiltinId::ALL {
                let indexer = id.build(client(), Some(base.clone()));
                let query = with_imdb(
                    if id == BuiltinId::Yts {
                        movie("x", 0)
                    } else {
                        tv("x", None, None)
                    },
                    "tt1",
                );
                let error = indexer
                    .search(&query)
                    .await
                    .expect_err(&format!("{id} {status} {body}"));
                assert!(expected(&error), "{id} search {status} {body:?}: {error:?}");
                let error = indexer
                    .test()
                    .await
                    .expect_err(&format!("{id} test {status} {body}"));
                assert!(expected(&error), "{id} test {status} {body:?}: {error:?}");
            }
        }
    }

    #[tokio::test]
    async fn invalid_queries_are_rejected_before_any_request() {
        for id in BuiltinId::ALL {
            // Port 1 is closed; reaching it would yield an Http error instead.
            let indexer = id.build(client(), Some("http://127.0.0.1:1".to_string()));
            let result = indexer.search(&Query::default()).await;
            assert!(
                matches!(result, Err(IndexerError::InvalidQuery(_))),
                "{id}: {result:?}"
            );
        }
    }
}
