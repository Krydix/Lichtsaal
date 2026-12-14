//! The keyless Cinemeta catalog (the metadata addon behind Stremio), keyed by
//! IMDb id. It is the fallback when no TMDB token is configured.
//!
//! Endpoints used, relative to the configurable base URL:
//!
//! * `GET /catalog/{movie|series}/top.json`
//! * `GET /catalog/{movie|series}/top/search={percent-encoded query}.json`
//! * `GET /meta/{movie|series}/{imdb id}.json`
//!
//! The response shapes are not covered by a published contract, so every
//! field is read defensively: numbers may arrive as strings, optional fields
//! may be missing or null, and entries without a usable IMDb id are skipped.

use std::collections::BTreeMap;

use async_trait::async_trait;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

use super::{get_json, http_client, is_imdb_id, year_of};
use crate::{
    app::{
        Catalog, CatalogDetails, CatalogEpisode, CatalogResult, CatalogSeason, CatalogSeasonDetails, ExternalIds, MediaRef,
        MediaType, SOURCE_IMDB, SOURCE_TMDB,
    },
    error::{AppError, AppResult},
};

pub const DEFAULT_BASE_URL: &str = "https://v3-cinemeta.strem.io";

/// Everything except RFC 3986 unreserved characters is percent-encoded.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

pub struct Client {
    base_url: String,
    http: reqwest::Client,
}

impl Default for Client {
    fn default() -> Self {
        Self::new(DEFAULT_BASE_URL)
    }
}

impl Client {
    pub fn new(base_url: &str) -> Self {
        let base_url = base_url.trim().trim_end_matches('/');
        Self { base_url: if base_url.is_empty() { DEFAULT_BASE_URL } else { base_url }.to_string(), http: http_client() }
    }

    async fn get(&self, path: &str, action: &str) -> AppResult<Value> {
        let url = reqwest::Url::parse(&format!("{}{path}", self.base_url)).map_err(|_| AppError::invalid("Cinemeta base URL is invalid"))?;
        get_json(&self.http, url, None, action, "Cinemeta").await
    }

    async fn list(&self, path: &str, action: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let payload = self.get(path, action).await?;
        let metas = payload.get("metas").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        Ok(metas.iter().filter_map(|meta| catalog_result(meta, media_type)).take(limit).collect())
    }

    async fn meta(&self, media_type: MediaType, id: &str) -> AppResult<(String, Value)> {
        let id = id.trim();
        if !is_imdb_id(id) {
            return Err(AppError::invalid("catalog id must be an IMDb id such as tt0133093"));
        }
        let mut payload = self.get(&format!("/meta/{}/{id}.json", kind(media_type)), "get Cinemeta details").await?;
        let meta = payload.get_mut("meta").map(Value::take).unwrap_or(Value::Null);
        // An unknown id is answered with an empty or missing `meta` object.
        if !meta.is_object() || (text(&meta, &["name"]).is_empty() && text(&meta, &["id", "imdb_id"]).is_empty()) {
            return Err(AppError::NotFound);
        }
        Ok((id.to_string(), meta))
    }

    pub async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let path = format!("/catalog/{}/top/search={}.json", kind(media_type), utf8_percent_encode(query, SEGMENT));
        self.list(&path, "search Cinemeta", media_type, limit).await
    }

    pub async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        self.list(&format!("/catalog/{}/top.json", kind(media_type)), "discover Cinemeta", media_type, limit).await
    }

    pub async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        let (id, meta) = self.meta(media_type, id).await?;
        let mut external_ids = ExternalIds::from([(SOURCE_IMDB.to_string(), id.clone())]);
        if let Some(tmdb) = integer(&meta, &["moviedb_id"]).filter(|value| *value > 0) {
            external_ids.insert(SOURCE_TMDB.to_string(), tmdb.to_string());
        }
        let released = date(&text(&meta, &["released"]));
        let mut seasons: BTreeMap<i32, CatalogSeason> = BTreeMap::new();
        if media_type == MediaType::Tv {
            for episode in episodes(&meta) {
                let season = seasons.entry(episode.season).or_insert_with(|| CatalogSeason {
                    number: episode.season,
                    name: if episode.season == 0 { "Specials".to_string() } else { format!("Season {}", episode.season) },
                    ..CatalogSeason::default()
                });
                season.episode_count += 1;
                let air_date = &episode.entry.air_date;
                if !air_date.is_empty() && (season.air_date.is_empty() || *air_date < season.air_date) {
                    season.air_date = air_date.clone();
                }
            }
        }
        Ok(CatalogDetails {
            original_language: String::new(),
            media: MediaRef::new(SOURCE_IMDB, media_type, &id),
            external_ids,
            title: text(&meta, &["name"]),
            year: year(&meta),
            overview: text(&meta, &["description"]),
            poster_url: image(&meta, "poster"),
            backdrop_url: image(&meta, "background"),
            in_library: false,
            genres: strings(&meta, &["genres", "genre"]),
            release_date: released,
            runtime_minutes: runtime(&meta),
            seasons: seasons.into_values().collect(),
        })
    }

    pub async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        if season < 0 {
            return Err(AppError::invalid("season must be non-negative"));
        }
        let (id, meta) = self.meta(MediaType::Tv, id).await?;
        let mut entries: Vec<CatalogEpisode> = episodes(&meta).into_iter().filter(|episode| episode.season == season).map(|episode| episode.entry).collect();
        if entries.is_empty() {
            return Err(AppError::NotFound);
        }
        entries.sort_by_key(|episode| episode.number);
        entries.dedup_by_key(|episode| episode.number);
        Ok(CatalogSeasonDetails {
            media: MediaRef::new(SOURCE_IMDB, MediaType::Tv, &id),
            number: season,
            name: if season == 0 { "Specials".to_string() } else { format!("Season {season}") },
            overview: String::new(),
            poster_url: image(&meta, "poster"),
            episodes: entries,
        })
    }
}

#[async_trait]
impl Catalog for Client {
    async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        Client::search(self, query, media_type, limit).await
    }

    async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        Client::discover(self, media_type, limit).await
    }

    async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        Client::details(self, media_type, id).await
    }

    async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        Client::season(self, id, season).await
    }
}

fn kind(media_type: MediaType) -> &'static str {
    match media_type {
        MediaType::Movie => "movie",
        MediaType::Tv => "series",
    }
}

/// The first non-blank string (or number, rendered) among `keys`.
fn text(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        match value.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => return text.trim().to_string(),
            Some(Value::Number(number)) => return number.to_string(),
            _ => {}
        }
    }
    String::new()
}

/// The first integer among `keys`; numeric strings and whole floats count.
fn integer(value: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| match value.get(key)? {
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().filter(|float| float.fract() == 0.0).map(|float| float as i64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    })
}

fn strings(value: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|key| value.get(key)?.as_array())
        .map(|items| items.iter().filter_map(Value::as_str).map(str::trim).filter(|item| !item.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Only absolute HTTP(S) image URLs are passed on.
fn image(value: &Value, key: &str) -> String {
    let url = text(value, &[key]);
    if url.starts_with("https://") || url.starts_with("http://") { url } else { String::new() }
}

/// `2019`, `2019-2022` and `2019-` all read as 2019.
fn year(meta: &Value) -> i32 {
    for candidate in [text(meta, &["releaseInfo"]), text(meta, &["year"]), text(meta, &["released"])] {
        let digits: String = candidate.trim().chars().take_while(char::is_ascii_digit).collect();
        if digits.len() == 4 {
            return year_of(&digits);
        }
    }
    0
}

/// The `YYYY-MM-DD` part of an ISO timestamp; empty when it is not one.
fn date(value: &str) -> String {
    match value.get(..10) {
        Some(day) if day.bytes().enumerate().all(|(index, byte)| if index == 4 || index == 7 { byte == b'-' } else { byte.is_ascii_digit() }) => {
            day.to_string()
        }
        _ => String::new(),
    }
}

/// `"136 min"`, `"2h 16min"` and a bare number of minutes.
fn runtime(meta: &Value) -> i32 {
    if let Some(Value::Number(number)) = meta.get("runtime") {
        return number.as_i64().and_then(|value| i32::try_from(value).ok()).filter(|value| *value > 0).unwrap_or(0);
    }
    let value = text(meta, &["runtime"]).to_ascii_lowercase();
    let (mut total, mut number, mut seen_hours) = (0i64, String::new(), false);
    for character in value.chars() {
        if character.is_ascii_digit() {
            number.push(character);
        } else if character == 'h' && !number.is_empty() && !seen_hours {
            total += number.parse::<i64>().unwrap_or(0).saturating_mul(60);
            number.clear();
            seen_hours = true;
        } else if !character.is_whitespace() && !number.is_empty() {
            break;
        }
    }
    total = total.saturating_add(number.parse::<i64>().unwrap_or(0));
    i32::try_from(total).ok().filter(|value| (1..=6000).contains(value)).unwrap_or(0)
}

fn catalog_result(meta: &Value, media_type: MediaType) -> Option<CatalogResult> {
    let id = [text(meta, &["imdb_id"]), text(meta, &["id"])].into_iter().find(|id| is_imdb_id(id))?;
    let title = text(meta, &["name"]);
    if title.is_empty() {
        return None;
    }
    Some(CatalogResult {
        media: MediaRef::new(SOURCE_IMDB, media_type, &id),
        title,
        year: year(meta),
        overview: text(meta, &["description"]),
        poster_url: image(meta, "poster"),
        in_library: false,
        request_id: String::new(),
    })
}

struct Episode {
    season: i32,
    entry: CatalogEpisode,
}

fn episodes(meta: &Value) -> Vec<Episode> {
    let videos = meta.get("videos").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    videos
        .iter()
        .filter_map(|video| {
            // Fall back to the `tt123:season:episode` id when fields are missing.
            let id = text(video, &["id"]);
            let mut parts = id.split(':').skip(1).map(|part| part.parse::<i64>().ok());
            let (id_season, id_episode) = (parts.next().flatten(), parts.next().flatten());
            let season = i32::try_from(integer(video, &["season"]).or(id_season)?).ok().filter(|value| *value >= 0)?;
            let number = i32::try_from(integer(video, &["episode", "number"]).or(id_episode)?).ok().filter(|value| *value >= 1)?;
            let name = text(video, &["name", "title"]);
            Some(Episode {
                season,
                entry: CatalogEpisode {
                    number,
                    name: if name.is_empty() { format!("Episode {number}") } else { name },
                    overview: text(video, &["overview", "description"]),
                    air_date: date(&text(video, &["released", "firstAired"])),
                    still_url: image(video, "thumbnail"),
                    in_library: false,
                    request_id: String::new(),
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::catalog::testserver;

    fn series_meta() -> String {
        json!({"meta": {
            "id": "tt11280740", "imdb_id": "tt11280740", "type": "series", "name": "Severance",
            "poster": "https://images.test/poster.jpg", "background": "https://images.test/bg.jpg",
            "description": "Work and life.", "releaseInfo": "2022-", "imdbRating": "8.7",
            "genres": ["Drama", " ", "Mystery"], "runtime": "50 min", "released": "2022-02-18T00:00:00.000Z",
            "moviedb_id": "95396",
            "videos": [
                {"id": "tt11280740:1:2", "name": "Half Loop", "season": 1, "episode": 2, "released": "2022-02-18T05:00:00.000Z", "overview": "Second."},
                {"id": "tt11280740:1:1", "title": "Good News About Hell", "season": "1", "number": "1", "released": "2022-02-17T05:00:00.000Z",
                 "description": "First.", "thumbnail": "https://images.test/e1.jpg"},
                {"id": "tt11280740:2:1", "released": null},
                {"id": "tt11280740:0:1", "name": "Special", "season": 0, "episode": 1, "thumbnail": "javascript:alert(1)"},
                {"id": "broken", "name": "No numbers"},
                "not an object"
            ]
        }})
        .to_string()
    }

    #[tokio::test]
    async fn search_and_discover_parse_metas_defensively() {
        let server = testserver::serve(|path, _| match path {
            "/catalog/movie/top/search=blade%20runner%20%2F%202049%3F.json" => Some((
                200,
                json!({"metas": [
                    {"id": "tt1856101", "type": "movie", "name": "Blade Runner 2049", "poster": "https://images.test/br.jpg",
                     "description": "Replicants.", "releaseInfo": "2017", "imdbRating": "8.0", "genres": ["Sci-Fi"]},
                    {"id": "tmdb:123", "imdb_id": "tt0083658", "name": "Blade Runner", "year": 1982, "poster": "/relative.jpg"},
                    {"id": "kitsu:1", "name": "No IMDb id"},
                    {"id": "tt0000001"},
                    null
                ]})
                .to_string(),
            )),
            "/catalog/series/top.json" => Some((
                200,
                json!({"metas": [
                    {"id": "tt0903747", "name": "Breaking Bad", "releaseInfo": "2008-2013"},
                    {"id": "tt11280740", "name": "Severance", "releaseInfo": "2022-"},
                    {"id": "tt0944947", "name": "Game of Thrones", "year": "2011–2019"}
                ]})
                .to_string(),
            )),
            "/catalog/movie/top.json" => Some((200, r#"{"unexpected":true}"#.into())),
            "/catalog/series/top/search=broken.json" => Some((200, "<html>".into())),
            _ => None,
        })
        .await;
        let client = Client::new(&format!("{}/", server.base_url));
        let found = client.search(" blade runner / 2049? ", MediaType::Movie, 10).await.unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].media, MediaRef::new("imdb", MediaType::Movie, "tt1856101"));
        assert_eq!((found[0].title.as_str(), found[0].year, found[0].poster_url.as_str()), ("Blade Runner 2049", 2017, "https://images.test/br.jpg"));
        assert_eq!((found[1].media.id.as_str(), found[1].year, found[1].poster_url.as_str()), ("tt0083658", 1982, ""));
        assert_eq!(server.seen.lock().unwrap()[0].authorization, "");

        let top = client.discover(MediaType::Tv, 2).await.unwrap();
        assert_eq!(top.iter().map(|item| item.year).collect::<Vec<_>>(), vec![2008, 2022]);
        assert_eq!(client.discover(MediaType::Tv, 10).await.unwrap()[2].year, 2011);
        assert!(client.discover(MediaType::Movie, 10).await.unwrap().is_empty());
        assert!(client.search("  ", MediaType::Movie, 10).await.unwrap().is_empty());
        let broken = client.search("broken", MediaType::Tv, 10).await.unwrap_err().to_string();
        assert!(broken.contains("decode Cinemeta response") && !broken.contains("127.0.0.1"), "{broken}");
        assert!(client.search("missing", MediaType::Tv, 10).await.unwrap_err().is_not_found());
    }

    #[tokio::test]
    async fn details_and_seasons_come_from_meta_videos() {
        let server = testserver::serve(|path, _| match path {
            "/meta/series/tt11280740.json" => Some((200, series_meta())),
            "/meta/movie/tt0133093.json" => Some((
                200,
                json!({"meta": {"id": "tt0133093", "name": "The Matrix", "year": "1999", "runtime": "2h 16min",
                    "released": "1999-03-31T00:00:00.000Z", "moviedb_id": 603, "genre": ["Action"], "videos": []}})
                .to_string(),
            )),
            "/meta/movie/tt0000404.json" => Some((200, r#"{"meta":{}}"#.into())),
            _ => None,
        })
        .await;
        let client = Client::new(&server.base_url);
        let show = client.details(MediaType::Tv, " tt11280740 ").await.unwrap();
        assert_eq!(show.media, MediaRef::new("imdb", MediaType::Tv, "tt11280740"));
        assert_eq!(show.external_ids, ExternalIds::from([("imdb".into(), "tt11280740".into()), ("tmdb".into(), "95396".into())]));
        assert_eq!((show.title.as_str(), show.year, show.runtime_minutes), ("Severance", 2022, 50));
        assert_eq!(show.release_date, "2022-02-18");
        assert_eq!(show.genres, vec!["Drama", "Mystery"]);
        assert_eq!(show.backdrop_url, "https://images.test/bg.jpg");
        let seasons: Vec<_> = show.seasons.iter().map(|season| (season.number, season.name.as_str(), season.episode_count, season.air_date.as_str())).collect();
        assert_eq!(seasons, vec![(0, "Specials", 1, ""), (1, "Season 1", 2, "2022-02-17"), (2, "Season 2", 1, "")]);

        let season = client.season("tt11280740", 1).await.unwrap();
        assert_eq!(season.media, MediaRef::new("imdb", MediaType::Tv, "tt11280740"));
        assert_eq!((season.number, season.name.as_str()), (1, "Season 1"));
        let episodes: Vec<_> = season.episodes.iter().map(|episode| (episode.number, episode.name.as_str(), episode.overview.as_str())).collect();
        assert_eq!(episodes, vec![(1, "Good News About Hell", "First."), (2, "Half Loop", "Second.")]);
        assert_eq!(season.episodes[0].still_url, "https://images.test/e1.jpg");
        assert_eq!(client.season("tt11280740", 2).await.unwrap().episodes[0].name, "Episode 1");
        assert_eq!(client.season("tt11280740", 0).await.unwrap().episodes[0].still_url, "");
        assert!(client.season("tt11280740", 9).await.unwrap_err().is_not_found());
        assert!(client.season("tt11280740", -1).await.is_err());

        let movie = client.details(MediaType::Movie, "tt0133093").await.unwrap();
        assert_eq!((movie.year, movie.runtime_minutes, movie.seasons.len()), (1999, 136, 0));
        assert_eq!(movie.external_ids.get("tmdb").map(String::as_str), Some("603"));
        assert_eq!(movie.genres, vec!["Action"]);
        assert!(client.details(MediaType::Movie, "tt0000404").await.unwrap_err().is_not_found());
        assert!(client.details(MediaType::Movie, "tt9999999").await.unwrap_err().is_not_found());
        for bad in ["603", "", "tt12/../x", "tt"] {
            assert!(matches!(client.details(MediaType::Movie, bad).await, Err(AppError::Invalid(_))), "{bad}");
        }
    }

    #[test]
    fn runtime_forms() {
        for (value, want) in [(json!("136 min"), 136), (json!("2h 16min"), 136), (json!("1h"), 60), (json!(45), 45), (json!("n/a"), 0), (json!(null), 0), (json!("45 min per episode, 10 episodes"), 45)] {
            assert_eq!(runtime(&json!({"runtime": value})), want, "{value}");
        }
    }
}
