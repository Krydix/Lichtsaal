//! The Movie Database catalog. Needs an API read access token, supplied by
//! the environment (which wins and cannot be changed through the API) or
//! stored encrypted in the settings table.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures::future::join_all;
use serde::{Deserialize, Deserializer, Serialize};

use super::{get_json, http_client, year_of};
use crate::{
    app::{
        Catalog, CatalogDetails, CatalogEpisode, CatalogResult, CatalogSeason, CatalogSeasonDetails, ExternalIds, MediaRef,
        MediaType, SOURCE_IMDB, SOURCE_TMDB,
    },
    error::{AppError, AppResult},
    store::Store,
};

const DEFAULT_BASE_URL: &str = "https://api.themoviedb.org/3";
const DEFAULT_IMAGE_URL: &str = "https://image.tmdb.org/t/p/w500";
/// Backdrops fill the window, where the poster size looks blurred.
const DEFAULT_BACKDROP_URL: &str = "https://image.tmdb.org/t/p/w1280";
const PAGE_SIZE: usize = 20;
/// Going back and forth between pages asks for the same titles again.
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const CACHE_ENTRIES: usize = 200;
pub const TOKEN_SETTING: &str = "catalog.tmdb.token";

/// JSON `null` reads as the type's default.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchResponse {
    #[serde(deserialize_with = "nullable")]
    page: i64,
    #[serde(deserialize_with = "nullable")]
    total_pages: i64,
    #[serde(deserialize_with = "nullable")]
    results: Vec<SearchItem>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchItem {
    id: i64,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    overview: String,
    #[serde(deserialize_with = "nullable")]
    poster_path: String,
    #[serde(deserialize_with = "nullable")]
    release_date: String,
    #[serde(deserialize_with = "nullable")]
    first_air_date: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DetailsResponse {
    #[serde(deserialize_with = "nullable")]
    original_language: String,
    id: i64,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    overview: String,
    #[serde(deserialize_with = "nullable")]
    poster_path: String,
    #[serde(deserialize_with = "nullable")]
    backdrop_path: String,
    #[serde(deserialize_with = "nullable")]
    release_date: String,
    #[serde(deserialize_with = "nullable")]
    first_air_date: String,
    #[serde(deserialize_with = "nullable")]
    runtime: i32,
    #[serde(deserialize_with = "nullable")]
    episode_run_time: Vec<i32>,
    #[serde(deserialize_with = "nullable")]
    genres: Vec<Genre>,
    #[serde(deserialize_with = "nullable")]
    seasons: Vec<SeasonSummary>,
    /// Movies carry the IMDb id at the top level …
    #[serde(deserialize_with = "nullable")]
    imdb_id: String,
    /// … TV shows only in the appended `external_ids` object.
    #[serde(deserialize_with = "nullable")]
    external_ids: ExternalIdsResponse,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExternalIdsResponse {
    #[serde(deserialize_with = "nullable")]
    imdb_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Genre {
    #[serde(deserialize_with = "nullable")]
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeasonSummary {
    #[serde(deserialize_with = "nullable")]
    air_date: String,
    #[serde(deserialize_with = "nullable")]
    episode_count: i32,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    poster_path: String,
    #[serde(deserialize_with = "nullable")]
    season_number: i32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeasonResponse {
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    overview: String,
    #[serde(deserialize_with = "nullable")]
    poster_path: String,
    #[serde(deserialize_with = "nullable")]
    season_number: i32,
    #[serde(deserialize_with = "nullable")]
    episodes: Vec<EpisodeResponse>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EpisodeResponse {
    #[serde(deserialize_with = "nullable")]
    air_date: String,
    #[serde(deserialize_with = "nullable")]
    episode_number: i32,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    overview: String,
    #[serde(deserialize_with = "nullable")]
    still_path: String,
}

/// Recent answers by URL.
#[derive(Default)]
struct Cache(Mutex<HashMap<String, (Instant, serde_json::Value)>>);

impl Cache {
    fn get(&self, url: &str) -> Option<serde_json::Value> {
        let entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.get(url).filter(|(at, _)| at.elapsed() < CACHE_TTL).map(|(_, value)| value.clone())
    }

    fn put(&self, url: String, value: serde_json::Value) {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= CACHE_ENTRIES {
            entries.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        }
        if entries.len() >= CACHE_ENTRIES
            && let Some(oldest) = entries.iter().min_by_key(|(_, (at, _))| *at).map(|(url, _)| url.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(url, (Instant::now(), value));
    }

    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// A TMDB API client bound to one token.
pub struct Client {
    token: String,
    language: String,
    base_url: String,
    image_url: String,
    backdrop_url: String,
    http: reqwest::Client,
    cache: Arc<Cache>,
}

impl Client {
    pub fn new(token: &str, language: &str) -> Self {
        let language = language.trim();
        Self {
            token: token.trim().to_string(),
            language: if language.is_empty() { "en-US".to_string() } else { language.to_string() },
            base_url: DEFAULT_BASE_URL.to_string(),
            image_url: DEFAULT_IMAGE_URL.to_string(),
            backdrop_url: DEFAULT_BACKDROP_URL.to_string(),
            http: http_client(),
            cache: Arc::default(),
        }
    }

    fn sharing(mut self, http: reqwest::Client, cache: Arc<Cache>) -> Self {
        (self.http, self.cache) = (http, cache);
        self
    }

    pub fn with_base_url(mut self, value: &str) -> Self {
        self.base_url = value.trim_end_matches('/').to_string();
        self
    }

    pub fn with_image_url(mut self, value: &str) -> Self {
        self.image_url = value.trim_end_matches('/').to_string();
        self.backdrop_url = self.image_url.clone();
        self
    }

    fn require_token(&self) -> AppResult<()> {
        if self.token.is_empty() { Err(AppError::NotConfigured) } else { Ok(()) }
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str, parameters: &[(&str, &str)], action: &str) -> AppResult<T> {
        let url = reqwest::Url::parse_with_params(&format!("{}{path}", self.base_url), parameters)
            .map_err(|_| AppError::invalid("TMDB base URL is invalid"))?;
        let key = url.to_string();
        let value = match self.cache.get(&key) {
            Some(value) => value,
            None => {
                let value: serde_json::Value = get_json(&self.http, url, Some(&self.token), action, "TMDB").await?;
                self.cache.put(key, value.clone());
                value
            }
        };
        serde_json::from_value(value).map_err(|error| AppError::invalid(format!("decode TMDB response: {error}")))
    }

    async fn paged(&self, path: &str, base: &[(&str, &str)], action: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        let mut results = Vec::with_capacity(limit);
        let mut next = 1;
        while results.len() < limit {
            let count = (limit - results.len()).div_ceil(PAGE_SIZE);
            let pages = join_all((next..next + count).map(|page| async move {
                let number = page.to_string();
                let mut parameters = base.to_vec();
                parameters.push(("page", &number));
                self.get::<SearchResponse>(path, &parameters, action).await
            }))
            .await;
            for page in pages {
                let response = page?;
                let empty = response.results.is_empty();
                results.extend(response.results.into_iter().take(limit - results.len()).map(|item| self.catalog_result(item, media_type)));
                // Pages after the last one were asked for in vain.
                if response.page >= response.total_pages || empty {
                    return Ok(results);
                }
            }
            next += count;
        }
        Ok(results)
    }

    pub async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        self.require_token()?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let path = format!("/search/{}", endpoint(media_type));
        let parameters = [("query", query.trim()), ("include_adult", "false"), ("language", self.language.as_str())];
        self.paged(&path, &parameters, "search TMDB", media_type, limit).await
    }

    pub async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        self.require_token()?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let path = format!("/discover/{}", endpoint(media_type));
        let parameters =
            [("include_adult", "false"), ("include_video", "false"), ("language", self.language.as_str()), ("sort_by", "popularity.desc")];
        self.paged(&path, &parameters, "discover TMDB", media_type, limit).await
    }

    pub async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        self.require_token()?;
        let id = catalog_id(id)?;
        let path = format!("/{}/{id}", endpoint(media_type));
        let parameters = [("language", self.language.as_str()), ("append_to_response", "external_ids")];
        let payload: DetailsResponse = self.get(&path, &parameters, "get TMDB details").await?;
        let (title, date, runtime) = match media_type {
            MediaType::Movie => (payload.title, payload.release_date, payload.runtime),
            MediaType::Tv => {
                (payload.name, payload.first_air_date, payload.episode_run_time.iter().copied().find(|value| *value > 0).unwrap_or(0))
            }
        };
        let tmdb_id = payload.id.to_string();
        let mut external_ids = ExternalIds::from([(SOURCE_TMDB.to_string(), tmdb_id.clone())]);
        let imdb = if payload.imdb_id.trim().is_empty() { payload.external_ids.imdb_id.trim() } else { payload.imdb_id.trim() };
        if super::is_imdb_id(imdb) {
            external_ids.insert(SOURCE_IMDB.to_string(), imdb.to_string());
        }
        Ok(CatalogDetails {
            original_language: payload.original_language,
            media: MediaRef::new(SOURCE_TMDB, media_type, &tmdb_id),
            external_ids,
            title,
            year: year_of(&date),
            overview: payload.overview,
            poster_url: self.image(&payload.poster_path),
            backdrop_url: image(&self.backdrop_url, &payload.backdrop_path),
            in_library: false,
            genres: payload.genres.into_iter().map(|genre| genre.name.trim().to_string()).filter(|name| !name.is_empty()).collect(),
            release_date: date,
            runtime_minutes: runtime,
            seasons: payload
                .seasons
                .into_iter()
                .map(|season| CatalogSeason {
                    number: season.season_number,
                    name: season.name,
                    episode_count: season.episode_count,
                    air_date: season.air_date,
                    poster_url: self.image(&season.poster_path),
                    in_library: false,
                })
                .collect(),
        })
    }

    pub async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        self.require_token()?;
        let id = catalog_id(id)?;
        if season < 0 {
            return Err(AppError::invalid("season must be non-negative"));
        }
        let path = format!("/tv/{id}/season/{season}");
        let payload: SeasonResponse = self.get(&path, &[("language", self.language.as_str())], "get TMDB season").await?;
        Ok(CatalogSeasonDetails {
            media: MediaRef::new(SOURCE_TMDB, MediaType::Tv, &id),
            number: payload.season_number,
            name: payload.name,
            overview: payload.overview,
            poster_url: self.image(&payload.poster_path),
            episodes: payload
                .episodes
                .into_iter()
                .map(|episode| CatalogEpisode {
                    number: episode.episode_number,
                    name: episode.name,
                    overview: episode.overview,
                    air_date: episode.air_date,
                    still_url: self.image(&episode.still_path),
                    in_library: false,
                    request_id: String::new(),
                })
                .collect(),
        })
    }

    /// Checks that TMDB accepts the token.
    pub async fn validate(&self) -> AppResult<()> {
        self.require_token()?;
        let response = self
            .http
            .get(format!("{}/authentication", self.base_url))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|error| AppError::invalid(format!("validate TMDB token: {}", super::describe(&error))))?;
        if !response.status().is_success() {
            return Err(AppError::invalid(format!("TMDB rejected the API read access token (status {})", response.status().as_u16())));
        }
        Ok(())
    }

    fn catalog_result(&self, item: SearchItem, media_type: MediaType) -> CatalogResult {
        let (title, date) = match media_type {
            MediaType::Movie => (item.title, item.release_date),
            MediaType::Tv => (item.name, item.first_air_date),
        };
        CatalogResult {
            media: MediaRef::new(SOURCE_TMDB, media_type, &item.id.to_string()),
            title,
            year: year_of(&date),
            overview: item.overview,
            poster_url: self.image(&item.poster_path),
            in_library: false,
            request_id: String::new(),
        }
    }

    fn image(&self, path: &str) -> String {
        image(&self.image_url, path)
    }
}

fn image(base: &str, path: &str) -> String {
    if path.trim().is_empty() { String::new() } else { format!("{base}/{}", path.trim_start_matches('/')) }
}

fn endpoint(media_type: MediaType) -> &'static str {
    match media_type {
        MediaType::Movie => "movie",
        MediaType::Tv => "tv",
    }
}

fn catalog_id(id: &str) -> AppResult<String> {
    match id.trim().parse::<i64>() {
        Ok(value) if value >= 1 => Ok(value.to_string()),
        _ => Err(AppError::invalid("catalog id must be a positive integer")),
    }
}

/// Whether a token is available and where it comes from. Never the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationStatus {
    pub configured: bool,
    /// True when the token comes from the environment and cannot be changed
    /// through the API.
    pub managed: bool,
    /// `none`, `settings` or `environment`.
    pub source: String,
}

/// Runtime-configurable TMDB access that never exposes the stored token.
pub struct Provider {
    store: Store,
    environment: String,
    language: String,
    base_url: Option<String>,
    image_url: Option<String>,
    /// Kept between requests: connections stay open and answers are reused.
    http: reqwest::Client,
    cache: Arc<Cache>,
}

impl Provider {
    pub fn new(store: Store, environment_token: &str, language: &str) -> Self {
        Self { store, environment: environment_token.trim().to_string(), language: language.to_string(), base_url: None, image_url: None, http: http_client(), cache: Arc::default() }
    }

    pub fn with_base_url(mut self, value: &str) -> Self {
        self.base_url = Some(value.to_string());
        self
    }

    pub fn with_image_url(mut self, value: &str) -> Self {
        self.image_url = Some(value.to_string());
        self
    }

    fn client(&self, token: &str) -> Client {
        let mut client = Client::new(token, &self.language).sharing(self.http.clone(), self.cache.clone());
        if let Some(base_url) = &self.base_url {
            client = client.with_base_url(base_url);
        }
        if let Some(image_url) = &self.image_url {
            client = client.with_image_url(image_url);
        }
        client
    }

    async fn stored_token(&self) -> AppResult<String> {
        Ok(self.store.setting(TOKEN_SETTING.to_string()).await?.trim().to_string())
    }

    async fn token(&self) -> AppResult<String> {
        if !self.environment.is_empty() {
            return Ok(self.environment.clone());
        }
        let token = self.stored_token().await?;
        if token.is_empty() { Err(AppError::NotConfigured) } else { Ok(token) }
    }

    pub async fn status(&self) -> AppResult<ConfigurationStatus> {
        if !self.environment.is_empty() {
            return Ok(ConfigurationStatus { configured: true, managed: true, source: "environment".into() });
        }
        let configured = !self.stored_token().await?.is_empty();
        Ok(ConfigurationStatus { configured, managed: false, source: if configured { "settings" } else { "none" }.into() })
    }

    /// Validates the token against TMDB before storing it.
    pub async fn configure(&self, token: &str) -> AppResult<ConfigurationStatus> {
        if !self.environment.is_empty() {
            return Err(AppError::conflict("the TMDB token is managed by the environment"));
        }
        let token = token.trim();
        if token.is_empty() {
            return Err(AppError::NotConfigured);
        }
        self.client(token).validate().await?;
        self.store.set_setting(TOKEN_SETTING.to_string(), token.to_string()).await?;
        self.status().await
    }

    pub async fn validate(&self) -> AppResult<()> {
        self.client(&self.token().await?).validate().await
    }

    pub async fn remove(&self) -> AppResult<ConfigurationStatus> {
        if !self.environment.is_empty() {
            return Err(AppError::conflict("the TMDB token is managed by the environment"));
        }
        self.store.set_setting(TOKEN_SETTING.to_string(), String::new()).await?;
        self.cache.clear();
        self.status().await
    }
}

#[async_trait]
impl Catalog for Provider {
    async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        self.client(&self.token().await?).search(query, media_type, limit).await
    }

    async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        self.client(&self.token().await?).discover(media_type, limit).await
    }

    async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        self.client(&self.token().await?).details(media_type, id).await
    }

    async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        self.client(&self.token().await?).season(id, season).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::testserver, testutil::open_store};

    fn page(page: i64, total: i64, ids: std::ops::Range<i64>) -> String {
        let results: Vec<_> = ids
            .map(|id| serde_json::json!({"id": id, "title": format!("Movie {id}"), "name": format!("Show {id}"), "overview": null,
                "poster_path": "/poster.jpg", "release_date": "2017-10-04", "first_air_date": "2022-02-18"}))
            .collect();
        serde_json::json!({"page": page, "total_pages": total, "results": results}).to_string()
    }

    #[tokio::test]
    async fn search_pages_until_limit_and_sends_bearer_token() {
        let server = testserver::serve(|path, query| match path {
            "/search/movie" if query.contains("page=1") => Some((200, page(1, 2, 1..21))),
            "/search/movie" => Some((200, page(2, 2, 21..41))),
            _ => None,
        })
        .await;
        let client = Client::new(" token ", "").with_base_url(&format!("{}/", server.base_url)).with_image_url("https://images.test/w500/");
        let results = client.search("  blade runner ", MediaType::Movie, 25).await.unwrap();
        assert_eq!(results.len(), 25);
        assert_eq!(results[0].media, MediaRef::new("tmdb", MediaType::Movie, "1"));
        assert_eq!((results[0].title.as_str(), results[0].year), ("Movie 1", 2017));
        assert_eq!(results[0].poster_url, "https://images.test/w500/poster.jpg");
        let seen = server.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].authorization, "Bearer token");
        assert!(seen[0].query.contains("query=blade+runner") && seen[0].query.contains("language=en-US") && seen[0].query.contains("include_adult=false"));
        assert!(client.search("x", MediaType::Movie, 0).await.unwrap().is_empty());
        assert!(matches!(Client::new("", "").search("x", MediaType::Movie, 1).await, Err(AppError::NotConfigured)));
    }

    #[tokio::test]
    async fn discover_and_tv_details_and_season() {
        let server = testserver::serve(|path, _| match path {
            "/discover/tv" => Some((200, page(1, 1, 1..3))),
            "/tv/95396" => Some((
                200,
                r#"{"id":95396,"name":"Severance","overview":"Work.","poster_path":"/p.jpg","backdrop_path":null,
                    "first_air_date":"2022-02-18","episode_run_time":[0,50],"genres":[{"name":" Drama "},{"name":""}],
                    "seasons":[{"air_date":"2022-02-18","episode_count":9,"name":"Season 1","poster_path":"/s1.jpg","season_number":1}],
                    "external_ids":{"imdb_id":"tt11280740","tvdb_id":371980}}"#
                    .into(),
            )),
            "/tv/95396/season/1" => Some((
                200,
                r#"{"name":"Season 1","overview":"","poster_path":"/s1.jpg","season_number":1,
                    "episodes":[{"air_date":"2022-02-18","episode_number":1,"name":"Good News About Hell","overview":"Mark.","still_path":"/e1.jpg"},
                                {"episode_number":2,"name":"Half Loop","still_path":null}]}"#
                    .into(),
            )),
            "/movie/500" => Some((500, r#"{"status_message":"secret internals"}"#.into())),
            _ => None,
        })
        .await;
        let client = Client::new("token", "de-DE").with_base_url(&server.base_url);
        let discovered = client.discover(MediaType::Tv, 2).await.unwrap();
        assert_eq!((discovered.len(), discovered[1].title.as_str(), discovered[1].year), (2, "Show 2", 2022));
        assert!(server.seen.lock().unwrap()[0].query.contains("sort_by=popularity.desc"));

        let details = client.details(MediaType::Tv, " 95396 ").await.unwrap();
        assert_eq!(details.media, MediaRef::new("tmdb", MediaType::Tv, "95396"));
        assert_eq!(details.external_ids, ExternalIds::from([("imdb".into(), "tt11280740".into()), ("tmdb".into(), "95396".into())]));
        assert_eq!((details.title.as_str(), details.year, details.runtime_minutes), ("Severance", 2022, 50));
        assert_eq!(details.genres, vec!["Drama"]);
        assert_eq!(details.backdrop_url, "");
        assert_eq!((details.seasons[0].number, details.seasons[0].episode_count), (1, 9));
        assert!(server.seen.lock().unwrap()[1].query.contains("append_to_response=external_ids"));

        let season = client.season("95396", 1).await.unwrap();
        assert_eq!((season.number, season.episodes.len()), (1, 2));
        assert_eq!(season.episodes[0].still_url, "https://image.tmdb.org/t/p/w500/e1.jpg");
        assert_eq!(season.episodes[1].still_url, "");

        assert!(client.details(MediaType::Movie, "404").await.unwrap_err().is_not_found());
        let failure = client.details(MediaType::Movie, "500").await.unwrap_err().to_string();
        assert!(failure.contains("status 500") && !failure.contains("secret internals") && !failure.contains("127.0.0.1"), "{failure}");
        for bad in ["", "abc", "0", "-1", "tt123", "1/../2"] {
            assert!(client.details(MediaType::Movie, bad).await.is_err(), "{bad}");
        }
        assert!(client.season("95396", -1).await.is_err());
    }

    #[tokio::test]
    async fn provider_stores_validated_token_and_environment_wins() {
        let server = testserver::serve(|path, _| match path {
            "/authentication" => Some((200, r#"{"success":true}"#.into())),
            "/search/movie" => Some((200, r#"{"page":1,"total_pages":1,"results":[{"id":1,"title":"One"}]}"#.into())),
            _ => None,
        })
        .await;
        let rejecting = testserver::serve(|_, _| Some((401, "{}".into()))).await;
        let directory = tempfile::tempdir().unwrap();
        let store = open_store(directory.path()).await;

        let provider = Provider::new(store.clone(), "", "en-US").with_base_url(&server.base_url);
        assert_eq!(provider.status().await.unwrap(), ConfigurationStatus { configured: false, managed: false, source: "none".into() });
        assert!(matches!(provider.search("one", MediaType::Movie, 1).await, Err(AppError::NotConfigured)));
        assert!(matches!(provider.configure("  ").await, Err(AppError::NotConfigured)));

        let bad = Provider::new(store.clone(), "", "en-US").with_base_url(&rejecting.base_url);
        let error = bad.configure("wrong-token").await.unwrap_err().to_string();
        assert!(error.contains("rejected") && !error.contains("wrong-token"), "{error}");
        assert!(!bad.status().await.unwrap().configured, "a rejected token was stored");

        let status = provider.configure(" stored-token ").await.unwrap();
        assert_eq!(status, ConfigurationStatus { configured: true, managed: false, source: "settings".into() });
        assert!(!serde_json::to_string(&status).unwrap().contains("stored-token"));
        assert_eq!(provider.search("one", MediaType::Movie, 1).await.unwrap().len(), 1);
        assert_eq!(server.seen.lock().unwrap().last().unwrap().authorization, "Bearer stored-token");
        provider.validate().await.unwrap();
        assert_eq!(provider.remove().await.unwrap().source, "none");

        let managed = Provider::new(store, " env-token ", "en-US").with_base_url(&server.base_url);
        assert_eq!(managed.status().await.unwrap(), ConfigurationStatus { configured: true, managed: true, source: "environment".into() });
        assert!(managed.configure("other").await.unwrap_err().is_conflict());
        assert!(managed.remove().await.unwrap_err().is_conflict());
        managed.search("one", MediaType::Movie, 1).await.unwrap();
        assert_eq!(server.seen.lock().unwrap().last().unwrap().authorization, "Bearer env-token");
    }
}
