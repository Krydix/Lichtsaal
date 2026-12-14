//! Catalog metadata providers. Looking up titles is ordinary browsing, not
//! acquisition, so these clients use a plain HTTPS client (reqwest) rather
//! than the VPN tunnel. Nothing in this module may be used for indexer or
//! torrent traffic.
//!
//! The active catalog is TMDB when an API read access token is configured
//! (environment or settings) and the keyless Cinemeta catalog otherwise.
//! Results carry `source: "tmdb"` with a numeric id or `source: "imdb"` with
//! a `tt…` id; details and seasons are routed by the shape of the id, so an
//! item found through one catalog stays resolvable after the other becomes
//! active.

pub mod cinemeta;
pub mod tmdb;

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;

use crate::{
    app::{Catalog, CatalogDetails, CatalogResult, CatalogSeasonDetails, MediaType},
    error::{AppError, AppResult},
};

pub(crate) const USER_AGENT: &str = concat!("Lichtsaal/", env!("CARGO_PKG_VERSION"));

pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()
        .unwrap_or_default()
}

/// True for IMDb title ids such as `tt0133093`.
pub fn is_imdb_id(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|digits| !digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// GETs a JSON document. 404 is [`AppError::NotFound`]; other failures carry
/// `action` but never the request URL or credentials.
pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    url: reqwest::Url,
    bearer: Option<&str>,
    action: &str,
    provider: &str,
) -> AppResult<T> {
    let mut request = http.get(url).header("Accept", "application/json");
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|error| AppError::invalid(format!("{action}: {}", describe(&error))))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(AppError::NotFound);
    }
    if !status.is_success() {
        return Err(AppError::invalid(format!("{action}: status {}", status.as_u16())));
    }
    let body = response.bytes().await.map_err(|error| AppError::invalid(format!("{action}: {}", describe(&error))))?;
    serde_json::from_slice(&body).map_err(|error| AppError::invalid(format!("decode {provider} response: {error}")))
}

/// A reqwest error without its URL (which may carry query parameters).
pub(crate) fn describe(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".to_string()
    } else if error.is_connect() {
        "connection failed".to_string()
    } else {
        "request failed".to_string()
    }
}

pub(crate) fn year_of(date: &str) -> i32 {
    date.get(..4).and_then(|year| year.parse().ok()).unwrap_or(0)
}

/// TMDB when a token is configured, Cinemeta otherwise.
pub struct ActiveCatalog {
    tmdb: Arc<tmdb::Provider>,
    cinemeta: Arc<cinemeta::Client>,
}

impl ActiveCatalog {
    pub fn new(tmdb: Arc<tmdb::Provider>, cinemeta: Arc<cinemeta::Client>) -> Self {
        Self { tmdb, cinemeta }
    }

    /// `"tmdb"` or `"imdb"`: the source of search and discover results.
    pub async fn active_source(&self) -> AppResult<&'static str> {
        Ok(if self.tmdb.status().await?.configured { crate::app::SOURCE_TMDB } else { crate::app::SOURCE_IMDB })
    }
}

#[async_trait]
impl Catalog for ActiveCatalog {
    async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        if self.tmdb.status().await?.configured {
            self.tmdb.search(query, media_type, limit).await
        } else {
            self.cinemeta.search(query, media_type, limit).await
        }
    }

    async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        if self.tmdb.status().await?.configured {
            self.tmdb.discover(media_type, limit).await
        } else {
            self.cinemeta.discover(media_type, limit).await
        }
    }

    async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        if is_imdb_id(id.trim()) {
            self.cinemeta.details(media_type, id).await
        } else {
            self.tmdb.details(media_type, id).await
        }
    }

    async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        if is_imdb_id(id.trim()) {
            self.cinemeta.season(id, season).await
        } else {
            self.tmdb.season(id, season).await
        }
    }
}

#[cfg(test)]
pub(crate) mod testserver {
    //! A fixture HTTP server on 127.0.0.1 for catalog tests.
    use std::{
        net::SocketAddr,
        sync::{Arc, Mutex},
    };

    use axum::{Router, extract::Request, http::StatusCode, response::IntoResponse};

    #[derive(Clone, Debug)]
    pub struct Seen {
        #[allow(dead_code)]
        pub path: String,
        pub query: String,
        pub authorization: String,
    }

    pub struct Fixture {
        pub base_url: String,
        pub seen: Arc<Mutex<Vec<Seen>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Serves `respond(path, query)`; `None` is a 404.
    pub async fn serve(respond: impl Fn(&str, &str) -> Option<(u16, String)> + Clone + Send + Sync + 'static) -> Fixture {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let app = Router::new().fallback(move |request: Request| {
            let respond = respond.clone();
            let recorded = recorded.clone();
            async move {
                // The raw (still percent-encoded) path is what the client sent.
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let authorization =
                    request.headers().get("authorization").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
                recorded.lock().unwrap().push(Seen { path: path.clone(), query: query.clone(), authorization });
                match respond(&path, &query) {
                    Some((status, body)) => (
                        StatusCode::from_u16(status).unwrap(),
                        [("content-type", "application/json")],
                        body,
                    )
                        .into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Fixture { base_url, seen, task }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::open_store;

    #[test]
    fn imdb_id_shape() {
        assert!(is_imdb_id("tt0133093"));
        for bad in ["", "tt", "603", "ttabc", "tt12/..", "TT123"] {
            assert!(!is_imdb_id(bad), "{bad}");
        }
        assert_eq!(year_of("2019-05-01"), 2019);
        assert_eq!(year_of("é"), 0);
    }

    #[tokio::test]
    async fn active_catalog_follows_token_and_routes_details_by_id_shape() {
        let tmdb_server = testserver::serve(|path, _| match path {
            "/authentication" => Some((200, r#"{"success":true}"#.into())),
            "/search/movie" => Some((200, r#"{"page":1,"total_pages":1,"results":[{"id":603,"title":"The Matrix","release_date":"1999-03-31"}]}"#.into())),
            "/movie/603" => Some((200, r#"{"id":603,"title":"The Matrix","imdb_id":"tt0133093","release_date":"1999-03-31"}"#.into())),
            _ => None,
        })
        .await;
        let cinemeta_server = testserver::serve(|path, _| match path {
            "/catalog/movie/top/search=matrix.json" => {
                Some((200, r#"{"metas":[{"id":"tt0133093","type":"movie","name":"The Matrix","releaseInfo":"1999"}]}"#.into()))
            }
            "/meta/movie/tt0133093.json" => Some((200, r#"{"meta":{"id":"tt0133093","type":"movie","name":"The Matrix","moviedb_id":603}}"#.into())),
            _ => None,
        })
        .await;
        let directory = tempfile::tempdir().unwrap();
        let store = open_store(directory.path()).await;
        let provider = Arc::new(tmdb::Provider::new(store, "", "en-US").with_base_url(&tmdb_server.base_url));
        let catalog = ActiveCatalog::new(provider.clone(), Arc::new(cinemeta::Client::new(&cinemeta_server.base_url)));

        assert_eq!(catalog.active_source().await.unwrap(), "imdb");
        let keyless = catalog.search("matrix", MediaType::Movie, 5).await.unwrap();
        assert_eq!((keyless[0].media.source.as_str(), keyless[0].media.id.as_str()), ("imdb", "tt0133093"));
        // A numeric id needs TMDB, which is not configured yet.
        assert!(matches!(catalog.details(MediaType::Movie, "603").await, Err(AppError::NotConfigured)));

        provider.configure("token-value").await.unwrap();
        assert_eq!(catalog.active_source().await.unwrap(), "tmdb");
        let with_token = catalog.search("matrix", MediaType::Movie, 5).await.unwrap();
        assert_eq!((with_token[0].media.source.as_str(), with_token[0].media.id.as_str()), ("tmdb", "603"));
        // Items found earlier through Cinemeta stay resolvable.
        let by_imdb = catalog.details(MediaType::Movie, "tt0133093").await.unwrap();
        assert_eq!(by_imdb.external_ids.get("tmdb").map(String::as_str), Some("603"));
        let by_tmdb = catalog.details(MediaType::Movie, "603").await.unwrap();
        assert_eq!(by_tmdb.external_ids.get("imdb").map(String::as_str), Some("tt0133093"));
    }
}
