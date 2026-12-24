//! Kodi over JSON-RPC (HTTP transport), implementing [`Player`].

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use parking_lot::RwLock;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use url::Url;

use crate::jsutil::{decode_uri_component, encode_uri_component, js_number, js_string, js_truthy, num};
use crate::player::{
    ActivePlayback, Availability, InputAction, LibraryKind, LibraryNowPlaying, PlaybackState, Player, PlayerImage,
    SkipDirection, image_url,
};
use crate::state::KodiConfig;

const ARTWORK_PROPERTIES: [&str; 13] = [
    "title",
    "year",
    "genre",
    "plot",
    "runtime",
    "rating",
    "playcount",
    "resume",
    "art",
    "thumbnail",
    "premiered",
    "dateadded",
    "lastplayed",
];
const EPISODE_PROPERTIES: [&str; 12] = [
    "title",
    "plot",
    "runtime",
    "rating",
    "playcount",
    "resume",
    "art",
    "thumbnail",
    "season",
    "episode",
    "showtitle",
    "firstaired",
];
const TVSHOW_PROPERTIES: [&str; 13] = [
    "dateadded",
    "lastplayed",
    "title",
    "year",
    "genre",
    "plot",
    "rating",
    "playcount",
    "art",
    "thumbnail",
    "premiered",
    "episode",
    "watchedepisodes",
];
/// Catalog enrichment is best-effort decoration and must not slow the
/// catalog down while Kodi is offline.
const ENRICH_TIMEOUT: Duration = Duration::from_millis(1_000);

/// True when both addresses name the same scheme, host and port.
pub fn same_kodi_host(left: &str, right: &str) -> bool {
    match (Url::parse(left), Url::parse(right)) {
        (Ok(left), Ok(right)) => left.origin().is_tuple() && left.origin() == right.origin(),
        _ => false,
    }
}

/// Validate and normalize Kodi connection settings sent by a client. An
/// omitted or empty password keeps the stored one, but only for the Kodi it
/// was saved for: the stored password is never sent to a different address.
pub fn sanitize_kodi_config(input: &Value, current: &KodiConfig) -> Result<KodiConfig> {
    let address = input.get("address").filter(|value| !value.is_null()).map(js_string).unwrap_or_default();
    let mut url = Url::parse(address.trim()).map_err(|_| anyhow!("Enter a valid Kodi address."))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("Kodi must use an HTTP or HTTPS address.");
    }
    if !url.username().is_empty() || url.password().is_some() {
        // The address is echoed back to clients; credentials belong in the
        // dedicated fields, which are never returned.
        bail!("Enter the Kodi username and password in their own fields, not in the address.");
    }
    if url.path().is_empty() || url.path() == "/" {
        url.set_path("/jsonrpc");
    }
    let username: String = input
        .get("username")
        .filter(|value| !value.is_null())
        .map(js_string)
        .unwrap_or_default()
        .chars()
        .take(128)
        .collect();
    let kept = || if same_kodi_host(&current.address, url.as_str()) { current.password.clone() } else { String::new() };
    let password = match input.get("password") {
        None | Some(Value::Null) => kept(),
        Some(Value::String(text)) if text.is_empty() => kept(),
        Some(value) => js_string(value).chars().take(512).collect(),
    };
    Ok(KodiConfig { address: url.to_string(), username, password })
}

/// Build a JSON-RPC 2.0 request body.
pub fn rpc_body(id: Value, method: &str, params: Option<Value>) -> Value {
    let mut body = Map::new();
    body.insert("jsonrpc".into(), json!("2.0"));
    body.insert("id".into(), id);
    body.insert("method".into(), json!(method));
    if let Some(params) = params {
        body.insert("params".into(), params);
    }
    Value::Object(body)
}

fn describe_transport_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("Kodi did not respond in time.")
    } else {
        // The URL is stripped so nothing sensitive is echoed to clients.
        anyhow!("Unable to reach Kodi: {}", error.without_url())
    }
}

/// One JSON-RPC call against an explicit configuration.
pub async fn kodi_rpc(
    http: &reqwest::Client,
    config: &KodiConfig,
    timeout: Duration,
    method: &str,
    params: Option<Value>,
) -> Result<Value> {
    let body = rpc_body(json!(uuid::Uuid::new_v4().to_string()), method, params);
    let mut request = http.post(&config.address).timeout(timeout).json(&body);
    if config.has_credentials() {
        request = request.basic_auth(&config.username, Some(&config.password));
    }
    let response = request.send().await.map_err(describe_transport_error)?;
    if !response.status().is_success() {
        bail!("Kodi returned HTTP {}.", response.status().as_u16());
    }
    let mut payload: Value = response.json().await.map_err(|_| anyhow!("Kodi returned an invalid response."))?;
    if let Some(error) = payload.get("error").filter(|error| js_truthy(Some(error))) {
        let message = error.get("message").and_then(Value::as_str).unwrap_or("Kodi rejected the command.");
        bail!("{message}");
    }
    Ok(payload.get_mut("result").map(Value::take).unwrap_or(Value::Null))
}

pub struct KodiPlayer {
    http: reqwest::Client,
    config: RwLock<KodiConfig>,
    timeout: Duration,
}

impl KodiPlayer {
    pub fn new(http: reqwest::Client, config: KodiConfig, timeout: Duration) -> Self {
        Self { http, config: RwLock::new(config), timeout }
    }

    pub fn config(&self) -> KodiConfig {
        self.config.read().clone()
    }

    pub fn set_config(&self, config: KodiConfig) {
        *self.config.write() = config;
    }

    pub async fn rpc(&self, method: &str, params: Option<Value>) -> Result<Value> {
        kodi_rpc(&self.http, &self.config(), self.timeout, method, params).await
    }

    async fn rpc_quick(&self, method: &str, params: Value) -> Result<Value> {
        kodi_rpc(&self.http, &self.config(), ENRICH_TIMEOUT, method, Some(params)).await
    }

    // Kodi numbers streams from zero. The phone reserves zero for subtitles off.
    pub(crate) async fn options(&self) -> Result<Value> {
        let Some(id) = self.active_player_id().await? else { return Ok(json!({"tracks":[]})) };
        let props = self
            .rpc_quick(
                "Player.GetProperties",
                json!({"playerid":id,"properties":[
                    "audiostreams","currentaudiostream","subtitles","currentsubtitle","subtitleenabled"
                ]}),
            )
            .await?;
        Ok(Self::track_options(&props))
    }

    fn track_options(props: &Value) -> Value {
        let mut tracks = Vec::new();
        for (kind, key, current) in
            [("audio", "audiostreams", "currentaudiostream"), ("sub", "subtitles", "currentsubtitle")]
        {
            for stream in props[key].as_array().into_iter().flatten() {
                let Some(index) = stream["index"].as_u64().filter(|n| *n < 65536) else { continue };
                tracks.push(json!({
                    "id":index+1, "kind":kind, "title":text(stream,"name"),"language":text(stream,"language"),
                    "selected":props[current]["index"]==index && (kind=="audio" || props["subtitleenabled"]==true),
                    "forced":stream["isforced"]==true,"default":stream["isdefault"]==true,
                    "hearingImpaired":stream["isimpaired"]==true && kind=="sub" || stream["ishearingimpaired"]==true,
                    "visualImpaired":stream["isvisualimpaired"]==true,
                    "channels":stream["channels"].as_u64().unwrap_or_default()
                }));
            }
        }
        json!({"tracks":tracks,"speed":1})
    }

    pub(crate) async fn set_option(&self, option: crate::OutputOption) -> Result<()> {
        let player = self.active_player_id().await?.ok_or_else(|| anyhow!("No video is playing."))?;
        let (method, params) = Self::track_command(player, option)?;
        self.rpc_quick(method, params).await.map(drop)
    }

    fn track_command(player: Value, option: crate::OutputOption) -> Result<(&'static str, Value)> {
        use crate::OutputOption::*;
        let (method, params) = match option {
            Audio { id: track @ 1..=65536 } => ("Player.SetAudioStream", json!({"playerid":player,"stream":track-1})),
            Sub { id: Some(track @ 1..=65536) } => {
                ("Player.SetSubtitle", json!({"playerid":player,"subtitle":track-1,"enable":true}))
            }
            Sub { id: None } => ("Player.SetSubtitle", json!({"playerid":player,"subtitle":"off"})),
            _ => bail!("Unsupported Kodi option"),
        };
        Ok((method, params))
    }

    async fn active_player_id(&self) -> Result<Option<Value>> {
        let players = self.rpc("Player.GetActivePlayers", None).await?;
        Ok(players
            .as_array()
            .and_then(|players| players.iter().find(|player| player["type"] == "video"))
            .and_then(|player| player.get("playerid"))
            .filter(|id| !id.is_null())
            .cloned())
    }
}

fn list(result: &mut Value, key: &str) -> Vec<Value> {
    match result.get_mut(key).map(Value::take) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn first_text<'a>(candidates: &[&'a str]) -> &'a str {
    candidates.iter().copied().find(|candidate| !candidate.is_empty()).unwrap_or("")
}

/// Add the UI-facing fields to a raw Kodi library item.
pub fn normalize_kodi_item(item: Value, kind: LibraryKind) -> Result<Value> {
    let Value::Object(mut object) = item else { bail!("Kodi did not return the library item.") };
    let id_key = match kind {
        LibraryKind::Movies => "movieid",
        LibraryKind::TvShows => "tvshowid",
        LibraryKind::Episodes => "episodeid",
    };
    let (poster, fanart, watched, progress) = {
        let view = |key: &str| object.get(key);
        let art = view("art");
        let art_text = |key: &str| art.and_then(|art| art.get(key)).and_then(Value::as_str).unwrap_or("");
        let thumbnail = view("thumbnail").and_then(Value::as_str).unwrap_or("");
        let poster = image_url(first_text(&[art_text("poster"), thumbnail]));
        let fanart = image_url(art_text("fanart"));
        let watched = view("playcount").map(js_number).is_some_and(|count| count > 0.0);
        let resume = view("resume");
        let total = resume.and_then(|resume| resume.get("total")).map(js_number).unwrap_or(0.0);
        let position = resume.and_then(|resume| resume.get("position")).map(js_number).unwrap_or(0.0);
        let progress = if total.is_finite() && total != 0.0 { position / total } else { 0.0 };
        (poster, fanart, watched, progress)
    };
    let id = object.get(id_key).cloned().unwrap_or(Value::Null);
    object.insert("id".into(), id);
    object.insert("type".into(), json!(kind.as_str()));
    object.insert("poster".into(), json!(poster));
    object.insert("fanart".into(), json!(fanart));
    object.insert("watched".into(), json!(watched));
    object.insert("progress".into(), num(progress));
    Ok(Value::Object(object))
}

fn normalize_all(items: Vec<Value>, kind: LibraryKind) -> Vec<Value> {
    items.into_iter().filter_map(|item| normalize_kodi_item(item, kind).ok()).collect()
}

/// `{ time: { hours, minutes, seconds, milliseconds } }` for Player.Seek.
pub fn kodi_seek_value(seconds: f64) -> Value {
    let rounded = (seconds * 1000.0).round();
    let total = if rounded.is_finite() && rounded > 0.0 { rounded.min(u64::MAX as f64) as u64 } else { 0 };
    json!({
        "time": {
            "hours": total / 3_600_000,
            "minutes": (total % 3_600_000) / 60_000,
            "seconds": (total % 60_000) / 1000,
            "milliseconds": total % 1000,
        }
    })
}

/// Seconds from a Kodi `{ hours, minutes, seconds, milliseconds }` object.
pub fn kodi_time_seconds(value: Option<&Value>) -> f64 {
    let part = |key: &str| {
        let number = value.and_then(|value| value.get(key)).map(js_number).unwrap_or(0.0);
        if number.is_finite() { number } else { 0.0 }
    };
    part("hours") * 3600.0 + part("minutes") * 60.0 + part("seconds") + part("milliseconds") / 1000.0
}

/// Map the item Kodi reports as playing to a library "now playing" entry.
/// Streams handed to Kodi by URL have type "unknown" and yield None.
pub fn library_now_playing(item: &Value) -> Option<LibraryNowPlaying> {
    let media_type = text(item, "type");
    if !matches!(media_type, "movie" | "episode" | "musicvideo") {
        return None;
    }
    let art = |key: &str| item.get("art").and_then(|art| art.get(key)).and_then(Value::as_str).unwrap_or("");
    let subtitle = if media_type == "episode" {
        let show = first_text(&[text(item, "showtitle"), "TV Show"]);
        match (item.get("season").filter(|v| !v.is_null()), item.get("episode").filter(|v| !v.is_null())) {
            (Some(season), Some(episode)) => format!("{show} · S{} E{}", js_string(season), js_string(episode)),
            _ => show.to_string(),
        }
    } else {
        "Kodi library".to_string()
    };
    Some(LibraryNowPlaying {
        series_id: item["tvshowid"].as_i64().filter(|n| *n > 0),
        id: item.get("id").cloned().unwrap_or(Value::Null),
        media_type: media_type.to_string(),
        title: first_text(&[text(item, "title"), text(item, "label"), "Now playing"]).to_string(),
        subtitle,
        thumbnail: first_text(&[
            art("fanart"),
            art("tvshow.fanart"),
            art("landscape"),
            text(item, "thumbnail"),
            art("poster"),
        ])
        .to_string(),
        poster: first_text(&[art("poster"), art("tvshow.poster"), text(item, "thumbnail")]).to_string(),
    })
}

// ---------------------------------------------------------------------------
// Availability matching (pure)
// ---------------------------------------------------------------------------

pub fn normalized_kodi_path(value: &str) -> String {
    let slashed = value.replace('\\', "/");
    // Kodi can return paths containing literal percent characters.
    let decoded = decode_uri_component(&slashed).unwrap_or(slashed);
    decoded.trim_end_matches('/').to_lowercase()
}

pub fn kodi_path_matches(file: &str, relative_paths: &[String]) -> bool {
    let actual = normalized_kodi_path(file);
    relative_paths.iter().any(|relative_path| {
        let expected = normalized_kodi_path(relative_path);
        let without_source = expected.split_once('/').map(|(_, rest)| rest).unwrap_or("");
        actual.ends_with(&format!("/{expected}")) || actual.ends_with(&format!("/{without_source}"))
    })
}

pub fn kodi_unique_id_matches(item: &Value, provider_id: &Value) -> bool {
    let wanted = js_string(provider_id);
    ["tmdb", "themoviedb", "themoviedb.org"]
        .iter()
        .filter_map(|key| item.get("uniqueid").and_then(|unique| unique.get(key)))
        .filter(|value| !value.is_null())
        .any(|value| js_string(value) == wanted)
}

/// Does the item's `uniqueid` carry `provider_id` for the catalog `source`
/// ("tmdb" or "imdb")?
pub fn unique_id_matches_source(item: &Value, source: &str, provider_id: &Value) -> bool {
    match source {
        "tmdb" => kodi_unique_id_matches(item, provider_id),
        "imdb" => {
            let wanted = js_string(provider_id);
            wanted.starts_with("tt")
                && item
                    .get("uniqueid")
                    .and_then(|unique| unique.get("imdb"))
                    .filter(|value| !value.is_null())
                    .is_some_and(|value| js_string(value).eq_ignore_ascii_case(&wanted))
        }
        _ => false,
    }
}

pub fn normalized_catalog_title(value: Option<&Value>) -> String {
    let raw = value.filter(|value| !value.is_null()).map(js_string).unwrap_or_default();
    let folded: String = raw
        .nfkd()
        .filter(|ch| !is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn kodi_catalog_item_matches(kodi_item: &Value, catalog_item: &Value) -> bool {
    let media = &catalog_item["media"];
    if let Some(source) = media["source"].as_str()
        && unique_id_matches_source(kodi_item, source, &media["id"])
    {
        return true;
    }
    let title = normalized_catalog_title(catalog_item.get("title"));
    let year = catalog_item.get("year").map(js_number).unwrap_or(f64::NAN);
    if title.is_empty() || !year.is_finite() || year.fract() != 0.0 || year <= 0.0 {
        return false;
    }
    if kodi_item.get("year").map(js_number) != Some(year) {
        return false;
    }
    ["title", "originaltitle"].iter().any(|key| normalized_catalog_title(kodi_item.get(*key)) == title)
}

pub(crate) fn same_number(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            let (left, right) = (js_number(left), js_number(right));
            left == right
        }
        _ => false,
    }
}

pub(crate) fn season_episode_key(season: Option<&Value>, episode: Option<&Value>) -> String {
    let part = |value: Option<&Value>| value.map(js_number).map(num).map(|v| v.to_string()).unwrap_or_default();
    format!("{}:{}", part(season), part(episode))
}

#[async_trait]
impl Player for KodiPlayer {
    fn name(&self) -> &'static str {
        "kodi"
    }

    async fn ping(&self) -> Result<()> {
        self.rpc("JSONRPC.Ping", None).await.map(drop)
    }

    async fn play_url(&self, url: &str) -> Result<()> {
        self.rpc("Player.Open", Some(json!({ "item": { "file": url } }))).await.map(drop)
    }

    async fn play_stream(&self, url: &str, _audio: Option<&str>, start: f64, _title: Option<&str>) -> Result<()> {
        if start <= 0. {
            return self.play_url(url).await;
        }
        let params = json!({"item": {"file":url}, "options":{"resume":kodi_seek_value(start)["time"]}});
        self.rpc("Player.Open", Some(params)).await.map(drop)
    }

    async fn play_library_item(&self, kind: LibraryKind, id: i64, resume: bool) -> Result<()> {
        let key = if kind == LibraryKind::Movies { "movieid" } else { "episodeid" };
        let mut params = json!({ "item": { key: id } });
        if resume {
            params["options"] = json!({ "resume": true });
        }
        self.rpc("Player.Open", Some(params)).await.map(drop)
    }

    async fn play_pause(&self) -> Result<()> {
        if let Some(playerid) = self.active_player_id().await? {
            self.rpc("Player.PlayPause", Some(json!({ "playerid": playerid }))).await?;
        }
        Ok(())
    }

    async fn seek(&self, seconds: f64) -> Result<()> {
        if let Some(playerid) = self.active_player_id().await? {
            self.rpc("Player.Seek", Some(json!({ "playerid": playerid, "value": kodi_seek_value(seconds) }))).await?;
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        if let Some(playerid) = self.active_player_id().await? {
            self.rpc("Player.Stop", Some(json!({ "playerid": playerid }))).await?;
        }
        Ok(())
    }

    async fn skip(&self, direction: SkipDirection) -> Result<()> {
        if let Some(playerid) = self.active_player_id().await? {
            let to = if direction == SkipDirection::Next { "next" } else { "previous" };
            self.rpc("Player.GoTo", Some(json!({ "playerid": playerid, "to": to }))).await?;
        }
        Ok(())
    }

    async fn set_volume(&self, volume: f64) -> Result<()> {
        let clamped = if volume.is_finite() { volume.clamp(0.0, 100.0) } else { 0.0 };
        self.rpc("Application.SetVolume", Some(json!({ "volume": num(clamped) }))).await.map(drop)
    }

    async fn input(&self, action: InputAction) -> Result<()> {
        let method = match action {
            InputAction::Up => "Input.Up",
            InputAction::Down => "Input.Down",
            InputAction::Left => "Input.Left",
            InputAction::Right => "Input.Right",
            InputAction::Select => "Input.Select",
            InputAction::Back => "Input.Back",
            InputAction::Home => "Input.Home",
            InputAction::Info => "Input.Info",
            InputAction::Osd => "Input.ShowOSD",
            InputAction::ContextMenu => "Input.ContextMenu",
        };
        self.rpc(method, None).await.map(drop)
    }

    async fn send_text(&self, text: &str) -> Result<()> {
        self.rpc("Input.SendText", Some(json!({ "text": text, "done": true }))).await.map(drop)
    }

    async fn playback_state(&self) -> Result<PlaybackState> {
        let playerid = self.active_player_id().await?;
        let app = self.rpc("Application.GetProperties", Some(json!({ "properties": ["volume"] }))).await?;
        let volume = app.get("volume").and_then(Value::as_f64);
        let Some(playerid) = playerid else { return Ok(PlaybackState { volume, active: None }) };
        let (props, playing) = tokio::try_join!(
            self.rpc(
                "Player.GetProperties",
                Some(json!({ "playerid": playerid, "properties": ["time", "totaltime", "speed"] })),
            ),
            self.rpc(
                "Player.GetItem",
                Some(json!({
                    "playerid": playerid,
                    "properties": ["title", "showtitle", "tvshowid", "season", "episode", "thumbnail", "art", "file"],
                })),
            ),
        )?;
        Ok(PlaybackState {
            volume,
            active: Some(ActivePlayback {
                position: kodi_time_seconds(props.get("time")),
                duration: kodi_time_seconds(props.get("totaltime")),
                paused: props.get("speed").and_then(Value::as_f64) == Some(0.0),
                library_item: playing.get("item").and_then(library_now_playing),
            }),
        })
    }

    async fn library_movies(&self) -> Result<Vec<Value>> {
        let mut result = self
            .rpc(
                "VideoLibrary.GetMovies",
                Some(json!({ "properties": ARTWORK_PROPERTIES, "sort": { "method": "title", "order": "ascending" } })),
            )
            .await?;
        Ok(normalize_all(list(&mut result, "movies"), LibraryKind::Movies))
    }

    async fn library_tvshows(&self) -> Result<Vec<Value>> {
        let mut result = self
            .rpc(
                "VideoLibrary.GetTVShows",
                Some(json!({ "properties": TVSHOW_PROPERTIES, "sort": { "method": "title", "order": "ascending" } })),
            )
            .await?;
        Ok(normalize_all(list(&mut result, "tvshows"), LibraryKind::TvShows))
    }

    async fn library_episodes(&self, tvshow_id: i64) -> Result<Vec<Value>> {
        let mut result = self
            .rpc(
                "VideoLibrary.GetEpisodes",
                Some(json!({
                    "tvshowid": tvshow_id,
                    "properties": EPISODE_PROPERTIES,
                    "sort": { "method": "episode", "order": "ascending" },
                })),
            )
            .await?;
        Ok(normalize_all(list(&mut result, "episodes"), LibraryKind::Episodes))
    }

    async fn movie_details(&self, id: i64) -> Result<Value> {
        let mut properties: Vec<&str> = ARTWORK_PROPERTIES.to_vec();
        properties.extend(["director", "cast", "studio", "tagline"]);
        let mut result =
            self.rpc("VideoLibrary.GetMovieDetails", Some(json!({ "movieid": id, "properties": properties }))).await?;
        let details = result.get_mut("moviedetails").map(Value::take).unwrap_or(Value::Null);
        normalize_kodi_item(details, LibraryKind::Movies)
    }

    async fn tvshow_details(&self, id: i64) -> Result<Value> {
        let mut properties: Vec<&str> = TVSHOW_PROPERTIES.to_vec();
        properties.push("studio");
        let mut result =
            self.rpc("VideoLibrary.GetTVShowDetails", Some(json!({ "tvshowid": id, "properties": properties }))).await?;
        let episodes = self.library_episodes(id).await?;
        let details = result.get_mut("tvshowdetails").map(Value::take).unwrap_or(Value::Null);
        let mut show = normalize_kodi_item(details, LibraryKind::TvShows)?;
        show["episodes"] = Value::Array(episodes);
        Ok(show)
    }

    async fn scan_library(&self) -> Result<()> {
        self.rpc("VideoLibrary.Scan", None).await.map(drop)
    }

    async fn set_watched(&self, kind: LibraryKind, id: i64, watched: bool) -> Result<()> {
        let (method, key) = if kind == LibraryKind::Movies {
            ("VideoLibrary.SetMovieDetails", "movieid")
        } else {
            ("VideoLibrary.SetEpisodeDetails", "episodeid")
        };
        self.rpc(method, Some(json!({ key: id, "playcount": u8::from(watched) }))).await.map(drop)
    }

    async fn fetch_image(&self, source: &str) -> Result<PlayerImage> {
        let config = self.config();
        // The request always targets the configured Kodi host; the client
        // only chooses the (encoded) image reference below /image/.
        let base = Url::parse(&config.address).map_err(|_| anyhow!("Kodi address is not configured."))?;
        let artwork = base
            .join(&format!("/image/{}", encode_uri_component(source)))
            .map_err(|_| anyhow!("Artwork not found."))?;
        let mut request = self.http.get(artwork).timeout(self.timeout);
        if config.has_credentials() {
            request = request.basic_auth(&config.username, Some(&config.password));
        }
        let response = request.send().await.map_err(describe_transport_error)?;
        if !response.status().is_success() {
            bail!("Kodi artwork returned HTTP {}.", response.status().as_u16());
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .unwrap_or("image/jpeg")
            .to_string();
        let bytes = response.bytes().await.map_err(describe_transport_error)?;
        Ok(PlayerImage { content_type, bytes })
    }

    async fn availability(&self, task: &Value) -> Result<Availability> {
        let media = &task["media"];
        let scope = &task["scope"];
        let relative_paths: Vec<String> = task["relativePaths"]
            .as_array()
            .map(|paths| paths.iter().filter(|path| !path.is_null()).map(js_string).collect())
            .unwrap_or_default();
        let source = media["source"].as_str().unwrap_or("");
        let media_type = media["type"].as_str().unwrap_or("");
        if !matches!(source, "tmdb" | "imdb")
            || !matches!(media_type, "movie" | "tv")
            || !js_truthy(media.get("id"))
            || !js_truthy(scope.get("kind"))
        {
            bail!("Invalid Kodi availability task.");
        }

        if media_type == "movie" {
            let mut result =
                self.rpc("VideoLibrary.GetMovies", Some(json!({ "properties": ["title", "file", "uniqueid"] }))).await?;
            let movies = list(&mut result, "movies");
            let movie = movies.iter().find(|item| {
                unique_id_matches_source(item, source, &media["id"]) || kodi_path_matches(text(item, "file"), &relative_paths)
            });
            return Ok(Availability {
                available: movie.is_some(),
                item_type: if movie.is_some() { "movie".into() } else { String::new() },
                item_id: movie.and_then(|movie| movie["movieid"].as_i64()).unwrap_or(0),
            });
        }

        let mut shows =
            self.rpc("VideoLibrary.GetTVShows", Some(json!({ "properties": ["title", "file", "uniqueid"] }))).await?;
        let shows = list(&mut shows, "tvshows");
        let show = shows.iter().find(|item| unique_id_matches_source(item, source, &media["id"]));
        let mut params = json!({ "properties": ["file", "season", "episode", "uniqueid"] });
        if let Some(show) = show {
            params["tvshowid"] = show["tvshowid"].clone();
        }
        let mut episode_result = self.rpc("VideoLibrary.GetEpisodes", Some(params)).await?;
        let episodes = list(&mut episode_result, "episodes");
        let matching: Vec<&Value> = match scope["kind"].as_str() {
            Some("episode") => episodes
                .iter()
                .filter(|item| {
                    same_number(item.get("season"), scope.get("season"))
                        && same_number(item.get("episode"), scope.get("episode"))
                })
                .collect(),
            Some("season") => {
                episodes.iter().filter(|item| same_number(item.get("season"), scope.get("season"))).collect()
            }
            _ => Vec::new(),
        };
        let paths_visible = relative_paths.iter().all(|relative_path| {
            matching.iter().any(|item| kodi_path_matches(text(item, "file"), std::slice::from_ref(relative_path)))
        });
        let available = !matching.is_empty() && paths_visible;
        Ok(Availability {
            available,
            item_type: if available { "episode".into() } else { String::new() },
            item_id: if available { matching[0]["episodeid"].as_i64().unwrap_or(0) } else { 0 },
        })
    }

    async fn enrich_catalog(&self, payload: &mut Value) -> Result<()> {
        let is_tv = payload["media"]["type"] == "tv";
        let catalog_properties = json!({ "properties": ["uniqueid", "title", "originaltitle", "year"] });

        if is_tv && payload["seasons"].is_array() {
            let mut shows = self.rpc_quick("VideoLibrary.GetTVShows", catalog_properties).await?;
            let shows = list(&mut shows, "tvshows");
            let show = shows.iter().find(|item| kodi_catalog_item_matches(item, payload));
            payload["inLibrary"] = json!(show.is_some());
            let Some(show) = show else { return Ok(()) };
            let mut result = self
                .rpc_quick(
                    "VideoLibrary.GetEpisodes",
                    json!({ "tvshowid": show["tvshowid"], "properties": ["season", "episode"] }),
                )
                .await?;
            let mut counts: HashMap<String, u64> = HashMap::new();
            for episode in list(&mut result, "episodes") {
                *counts.entry(season_episode_key(episode.get("season"), None)).or_default() += 1;
            }
            if let Some(seasons) = payload["seasons"].as_array_mut() {
                for season in seasons.iter_mut().filter(|season| season.is_object()) {
                    let expected = season.get("episodeCount").map(js_number).unwrap_or(f64::NAN);
                    let have = counts.get(&season_episode_key(season.get("number"), None)).copied().unwrap_or(0);
                    season["inLibrary"] = json!(expected > 0.0 && have as f64 >= expected);
                }
            }
            return Ok(());
        }

        if is_tv && payload["episodes"].is_array() {
            let mut shows = self.rpc_quick("VideoLibrary.GetTVShows", json!({ "properties": ["uniqueid"] })).await?;
            let shows = list(&mut shows, "tvshows");
            let Some(show) = shows.iter().find(|item| kodi_unique_id_matches(item, &payload["media"]["id"])) else {
                return Ok(());
            };
            let mut result = self
                .rpc_quick(
                    "VideoLibrary.GetEpisodes",
                    json!({ "tvshowid": show["tvshowid"], "properties": ["season", "episode"] }),
                )
                .await?;
            let available: HashSet<String> = list(&mut result, "episodes")
                .iter()
                .map(|item| season_episode_key(item.get("season"), item.get("episode")))
                .collect();
            let season_number = payload.get("number").cloned();
            if let Some(episodes) = payload["episodes"].as_array_mut() {
                for episode in episodes.iter_mut().filter(|episode| episode.is_object()) {
                    let key = season_episode_key(season_number.as_ref(), episode.get("number"));
                    episode["inLibrary"] = json!(available.contains(&key));
                }
            }
            return Ok(());
        }

        let single = !payload["items"].is_array() && payload.get("media").is_some_and(|media| js_truthy(Some(media)));
        let media_types: HashSet<String> = if single {
            payload["media"]["type"].as_str().map(str::to_string).into_iter().collect()
        } else {
            payload["items"]
                .as_array()
                .map(|items| items.iter().filter_map(|item| item["media"]["type"].as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        if !single && payload["items"].as_array().is_none_or(Vec::is_empty) {
            return Ok(());
        }
        let mut movies = Vec::new();
        let mut shows = Vec::new();
        if media_types.contains("movie") {
            let mut result = self.rpc_quick("VideoLibrary.GetMovies", catalog_properties.clone()).await?;
            movies = list(&mut result, "movies");
        }
        if media_types.contains("tv") {
            let mut result = self.rpc_quick("VideoLibrary.GetTVShows", catalog_properties).await?;
            shows = list(&mut result, "tvshows");
        }
        let annotate = |item: &mut Value| {
            if !item.is_object() || item["media"]["source"] != "tmdb" {
                return;
            }
            let pool = match item["media"]["type"].as_str() {
                Some("movie") => &movies,
                Some("tv") => &shows,
                _ => return,
            };
            let in_library = pool.iter().any(|kodi_item| kodi_catalog_item_matches(kodi_item, item));
            item["inLibrary"] = json!(in_library);
        };
        if single {
            annotate(payload);
        } else if let Some(items) = payload["items"].as_array_mut() {
            items.iter_mut().for_each(annotate);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockKodi;

    fn player(mock: &MockKodi, username: &str, password: &str) -> KodiPlayer {
        KodiPlayer::new(
            reqwest::Client::new(),
            KodiConfig { address: mock.address(), username: username.into(), password: password.into() },
            Duration::from_secs(2),
        )
    }

    #[test]
    fn sanitize_normalizes_and_validates_addresses() {
        let stored =
            KodiConfig { address: "http://10.0.0.5:8080/jsonrpc".into(), username: "kodi".into(), password: "old".into() };
        let config =
            sanitize_kodi_config(&json!({ "address": " http://10.0.0.5:8080 ", "username": "kodi" }), &stored).unwrap();
        assert_eq!(config.address, "http://10.0.0.5:8080/jsonrpc");
        assert_eq!(config.password, "old");
        let config =
            sanitize_kodi_config(&json!({ "address": "https://kodi.lan/custom", "password": "new" }), &stored).unwrap();
        assert_eq!(config.address, "https://kodi.lan/custom");
        assert_eq!((config.username.as_str(), config.password.as_str()), ("", "new"));
        assert_eq!(
            sanitize_kodi_config(&json!({ "address": "http://10.0.0.5:8080/other", "password": "" }), &stored)
                .unwrap()
                .password,
            "old"
        );
        // The stored password is for the stored Kodi only: another host or port does not get it.
        for elsewhere in ["http://10.0.0.66:8080", "http://10.0.0.5:9090", "https://10.0.0.5:8080"] {
            let config = sanitize_kodi_config(&json!({ "address": elsewhere, "username": "kodi" }), &stored).unwrap();
            assert_eq!(config.password, "", "{elsewhere}");
        }

        let none = KodiConfig { address: String::new(), username: String::new(), password: String::new() };
        let error = |input: Value| sanitize_kodi_config(&input, &none).unwrap_err().to_string();
        assert_eq!(error(json!({})), "Enter a valid Kodi address.");
        assert_eq!(error(json!({ "address": "not a url" })), "Enter a valid Kodi address.");
        assert_eq!(error(json!({ "address": "file:///etc/passwd" })), "Kodi must use an HTTP or HTTPS address.");
        assert!(error(json!({ "address": "http://user:secret@kodi.lan/" })).contains("own fields"));
        let long = sanitize_kodi_config(&json!({ "address": "http://k", "username": "u".repeat(500) }), &none).unwrap();
        assert_eq!(long.username.len(), 128);
    }

    #[test]
    fn rpc_body_omits_params_when_absent() {
        assert_eq!(rpc_body(json!(1), "JSONRPC.Ping", None), json!({ "jsonrpc": "2.0", "id": 1, "method": "JSONRPC.Ping" }));
        assert_eq!(rpc_body(json!("a"), "X", Some(json!({ "k": 1 })))["params"], json!({ "k": 1 }));
    }

    #[test]
    fn seek_values_and_time_parsing() {
        assert_eq!(
            kodi_seek_value(3725.4567),
            json!({ "time": { "hours": 1, "minutes": 2, "seconds": 5, "milliseconds": 457 } })
        );
        assert_eq!(kodi_seek_value(-5.0)["time"]["seconds"], json!(0));
        assert_eq!(kodi_seek_value(f64::NAN)["time"]["milliseconds"], json!(0));
        let time = json!({ "hours": 1, "minutes": 1, "seconds": 1, "milliseconds": 500 });
        assert_eq!(kodi_time_seconds(Some(&time)), 3661.5);
        assert_eq!(kodi_time_seconds(None), 0.0);
    }

    #[test]
    fn library_items_gain_ui_fields() {
        let item = normalize_kodi_item(
            json!({
                "movieid": 7, "title": "Film", "playcount": 2,
                "art": { "poster": "image://poster/", "fanart": "image://fan/" },
                "resume": { "position": 30, "total": 120 }
            }),
            LibraryKind::Movies,
        )
        .unwrap();
        assert_eq!(item["id"], json!(7));
        assert_eq!(item["type"], json!("movies"));
        assert_eq!(item["poster"], json!("/api/kodi/image?url=image%3A%2F%2Fposter%2F"));
        assert_eq!(item["watched"], json!(true));
        assert_eq!(item["progress"], json!(0.25));
        assert_eq!(item["title"], json!("Film"));

        let bare = normalize_kodi_item(json!({ "episodeid": 3, "thumbnail": "t" }), LibraryKind::Episodes).unwrap();
        assert_eq!(bare["poster"], json!("/api/kodi/image?url=t"));
        assert_eq!(bare["fanart"], json!(""));
        assert_eq!(bare["progress"], json!(0));
        assert!(normalize_kodi_item(Value::Null, LibraryKind::Movies).is_err());
    }

    #[test]
    fn now_playing_mapping() {
        let episode = library_now_playing(&json!({
            "id": 12, "type": "episode", "label": "Pilot", "title": "", "showtitle": "Show",
            "season": 1, "episode": 2, "thumbnail": "thumb", "art": { "tvshow.poster": "tvposter" }
        }))
        .unwrap();
        assert_eq!(episode.title, "Pilot");
        assert_eq!(episode.subtitle, "Show · S1 E2");
        assert_eq!(episode.thumbnail, "thumb");
        assert_eq!(episode.poster, "tvposter");
        let movie = library_now_playing(&json!({ "id": 1, "type": "movie" })).unwrap();
        assert_eq!((movie.title.as_str(), movie.subtitle.as_str()), ("Now playing", "Kodi library"));
        assert!(library_now_playing(&json!({ "type": "unknown", "label": "stream" })).is_none());
    }

    #[test]
    fn path_and_id_matching() {
        let paths = vec!["Movies/Film (2020)/Film.mkv".to_string()];
        assert!(kodi_path_matches("nfs://nas/media/Movies/Film (2020)/Film.mkv", &paths));
        assert!(kodi_path_matches("smb://NAS/share/Film%20(2020)/film.MKV", &paths));
        assert!(kodi_path_matches("C:\\media\\Film (2020)\\Film.mkv", &paths));
        assert!(!kodi_path_matches("nfs://nas/media/Movies/Other/Film.mkv", &paths));
        assert_eq!(normalized_kodi_path("/a/100%/B//"), "/a/100%/b");

        assert!(kodi_unique_id_matches(&json!({ "uniqueid": { "tmdb": "603" } }), &json!(603)));
        assert!(kodi_unique_id_matches(&json!({ "uniqueid": { "themoviedb.org": 603 } }), &json!("603")));
        assert!(!kodi_unique_id_matches(&json!({ "uniqueid": { "imdb": "603" } }), &json!(603)));
        assert!(!kodi_unique_id_matches(&json!({}), &json!(603)));
    }

    #[test]
    fn catalog_title_matching() {
        assert_eq!(normalized_catalog_title(Some(&json!("Amélie: The  Movie!"))), "amelie the movie");
        let catalog = json!({ "title": "Amelie", "year": 2001, "media": { "source": "tmdb", "id": 194 } });
        assert!(kodi_catalog_item_matches(&json!({ "title": "Amélie", "year": 2001 }), &catalog));
        assert!(kodi_catalog_item_matches(&json!({ "title": "x", "originaltitle": "AMELIE", "year": 2001 }), &catalog));
        assert!(!kodi_catalog_item_matches(&json!({ "title": "Amélie", "year": 2002 }), &catalog));
        assert!(kodi_catalog_item_matches(&json!({ "title": "zzz", "uniqueid": { "tmdb": "194" } }), &catalog));
        let no_year = json!({ "title": "Amelie", "media": { "source": "tmdb", "id": 1 } });
        assert!(!kodi_catalog_item_matches(&json!({ "title": "Amelie" }), &no_year));
    }

    #[tokio::test]
    async fn rpc_sends_json_rpc_with_basic_auth() {
        let mock = MockKodi::start(|method, _| match method {
            "JSONRPC.Ping" => json!("pong"),
            _ => Value::Null,
        })
        .await;
        let kodi = player(&mock, "kodi", "secret");
        kodi.ping().await.unwrap();
        kodi.play_library_item(LibraryKind::Episodes, 9, true).await.unwrap();
        kodi.set_watched(LibraryKind::Movies, 4, true).await.unwrap();
        kodi.send_text("hello").await.unwrap();
        kodi.set_volume(250.0).await.unwrap();

        let calls = mock.calls();
        assert_eq!(calls[0].body["jsonrpc"], json!("2.0"));
        assert_eq!(calls[0].body["method"], json!("JSONRPC.Ping"));
        assert!(calls[0].body.get("params").is_none());
        assert!(calls[0].body["id"].as_str().is_some_and(|id| id.len() == 36));
        // base64("kodi:secret")
        assert_eq!(calls[0].authorization.as_deref(), Some("Basic a29kaTpzZWNyZXQ="));
        assert_eq!(calls[0].content_type.as_deref(), Some("application/json"));
        assert_eq!(calls[1].body["params"], json!({ "item": { "episodeid": 9 }, "options": { "resume": true } }));
        assert_eq!(calls[2].body["method"], json!("VideoLibrary.SetMovieDetails"));
        assert_eq!(calls[2].body["params"], json!({ "movieid": 4, "playcount": 1 }));
        assert_eq!(calls[3].body["params"], json!({ "text": "hello", "done": true }));
        assert_eq!(calls[4].body["params"], json!({ "volume": 100 }));
    }

    #[tokio::test]
    async fn rpc_without_credentials_sends_no_authorization() {
        let mock = MockKodi::start(|_, _| json!("pong")).await;
        player(&mock, "", "").ping().await.unwrap();
        assert_eq!(mock.calls()[0].authorization, None);
    }

    #[tokio::test]
    async fn rpc_errors_are_reported() {
        let mock = MockKodi::start(|method, _| match method {
            "Fail.Message" => json!({ "__error": { "code": -1, "message": "Method not found." } }),
            "Fail.Bare" => json!({ "__error": { "code": -1 } }),
            "Fail.Http" => json!({ "__status": 401 }),
            _ => Value::Null,
        })
        .await;
        let kodi = player(&mock, "", "");
        assert_eq!(kodi.rpc("Fail.Message", None).await.unwrap_err().to_string(), "Method not found.");
        assert_eq!(kodi.rpc("Fail.Bare", None).await.unwrap_err().to_string(), "Kodi rejected the command.");
        assert_eq!(kodi.rpc("Fail.Http", None).await.unwrap_err().to_string(), "Kodi returned HTTP 401.");
    }

    #[tokio::test]
    async fn transport_errors_hide_credentials_and_distinguish_timeouts() {
        // Closed ports can take longer than the request timeout on Windows.
        // Control both outcomes without relying on the OS connection retry policy.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let player = |timeout| KodiPlayer::new(
            client.clone(),
            KodiConfig {
                address: format!("http://user:secret-password@127.0.0.1:{port}/private-path"),
                username: String::new(),
                password: String::new(),
            },
            timeout,
        );
        let close = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
            // Keep the listener alive without answering the next call.
            listener
        });
        let message = player(Duration::from_secs(5)).ping().await.unwrap_err().to_string();
        assert!(message.starts_with("Unable to reach Kodi"), "{message}");
        assert!(!message.contains("secret-password") && !message.contains("private-path"), "{message}");
        let _listener = close.await.unwrap();
        let message = player(Duration::from_millis(150)).ping().await.unwrap_err().to_string();
        assert_eq!(message, "Kodi did not respond in time.");
    }

    #[test]
    fn first_kodi_track_and_subtitles_off_are_distinct() {
        use crate::OutputOption::*;
        let options = KodiPlayer::track_options(&json!({"subtitles":[{"index":0,"language":"eng","isforced":true}],
            "currentsubtitle":{"index":0},"subtitleenabled":true}));
        assert_eq!(options["tracks"][0]["id"], 1);
        assert_eq!(options["tracks"][0]["forced"], true);
        assert_eq!(options["tracks"][0]["selected"], true);
        let command = |option| KodiPlayer::track_command(json!(2), option).unwrap();
        assert_eq!(command(Audio { id: 1 }), ("Player.SetAudioStream", json!({"playerid":2,"stream":0})));
        assert_eq!(
            command(Sub { id: Some(1) }),
            ("Player.SetSubtitle", json!({"playerid":2,"subtitle":0,"enable":true}))
        );
        assert_eq!(command(Sub { id: None }), ("Player.SetSubtitle", json!({"playerid":2,"subtitle":"off"})));
        assert!(KodiPlayer::track_command(json!(2), Sub { id: Some(0) }).is_err());
    }

    #[tokio::test]
    async fn tracks_translate_zero_based_kodi_indices_and_enable_subtitles() {
        use crate::OutputOption::*;
        let mock=MockKodi::start(|method,_|match method {
            "Player.GetActivePlayers"=>json!([{"playerid":1,"type":"video"}]),
            "Player.GetProperties"=>json!({"audiostreams":[{"index":0,"language":"eng"}],"currentaudiostream":{"index":0},
                "subtitles":[{"index":0,"language":"ger","isforced":true}],"currentsubtitle":{"index":0},"subtitleenabled":false}),
            _=>json!("OK"),
        }).await;
        let kodi = player(&mock, "", "");
        let options = kodi.options().await.unwrap();
        assert_eq!(options["tracks"][0]["id"], 1);
        assert_eq!(options["tracks"][0]["selected"], true);
        assert_eq!(options["tracks"][1]["selected"], false);
        kodi.set_option(Audio { id: 1 }).await.unwrap();
        kodi.set_option(Sub { id: Some(1) }).await.unwrap();
        kodi.set_option(Sub { id: None }).await.unwrap();
        let calls: Vec<_> = mock
            .calls()
            .into_iter()
            .filter(|c| c.body["method"].as_str().unwrap().starts_with("Player.Set"))
            .map(|c| c.body["params"].clone())
            .collect();
        assert_eq!(
            calls,
            vec![
                json!({"playerid":1,"stream":0}),
                json!({"playerid":1,"subtitle":0,"enable":true}),
                json!({"playerid":1,"subtitle":"off"})
            ]
        );
    }

    #[tokio::test]
    async fn playback_state_and_seek_use_the_video_player() {
        let mock = MockKodi::start(|method, _| match method {
            "Player.GetActivePlayers" => json!([{ "playerid": 0, "type": "audio" }, { "playerid": 1, "type": "video" }]),
            "Application.GetProperties" => json!({ "volume": 64 }),
            "Player.GetProperties" => json!({
                "time": { "hours": 0, "minutes": 1, "seconds": 5, "milliseconds": 250 },
                "totaltime": { "hours": 1, "minutes": 0, "seconds": 0, "milliseconds": 0 },
                "speed": 0
            }),
            "Player.GetItem" => json!({ "item": { "id": 5, "type": "movie", "title": "Film", "art": { "fanart": "f" } } }),
            _ => json!("OK"),
        })
        .await;
        let kodi = player(&mock, "", "");
        let state = kodi.playback_state().await.unwrap();
        assert_eq!(state.volume, Some(64.0));
        let active = state.active.unwrap();
        assert_eq!((active.position, active.duration, active.paused), (65.25, 3600.0, true));
        assert_eq!(active.library_item.unwrap().thumbnail, "f");

        kodi.seek(90.0).await.unwrap();
        let seek = mock.calls().into_iter().find(|call| call.body["method"] == "Player.Seek").unwrap();
        assert_eq!(
            seek.body["params"],
            json!({ "playerid": 1, "value": { "time": { "hours": 0, "minutes": 1, "seconds": 30, "milliseconds": 0 } } })
        );
    }

    #[tokio::test]
    async fn controls_are_noops_without_an_active_player() {
        let mock = MockKodi::start(|method, _| match method {
            "Player.GetActivePlayers" => json!([]),
            "Application.GetProperties" => json!({ "volume": 10 }),
            _ => json!("OK"),
        })
        .await;
        let kodi = player(&mock, "", "");
        kodi.play_pause().await.unwrap();
        kodi.stop().await.unwrap();
        kodi.skip(SkipDirection::Next).await.unwrap();
        assert!(kodi.playback_state().await.unwrap().active.is_none());
        assert!(mock.calls().iter().all(|call| {
            matches!(call.body["method"].as_str(), Some("Player.GetActivePlayers" | "Application.GetProperties"))
        }));
    }

    #[tokio::test]
    async fn library_requests_and_details() {
        let mock = MockKodi::start(|method, _| match method {
            "VideoLibrary.GetMovies" => json!({ "movies": [{ "movieid": 1, "title": "A", "playcount": 0 }] }),
            "VideoLibrary.GetTVShowDetails" => json!({ "tvshowdetails": { "tvshowid": 3, "title": "Show" } }),
            "VideoLibrary.GetEpisodes" => json!({ "episodes": [{ "episodeid": 30, "season": 1, "episode": 1 }] }),
            "VideoLibrary.GetMovieDetails" => json!({}),
            _ => json!({}),
        })
        .await;
        let kodi = player(&mock, "", "");
        let movies = kodi.library_movies().await.unwrap();
        assert_eq!(movies[0]["id"], json!(1));
        let call = &mock.calls()[0];
        assert_eq!(call.body["params"]["sort"], json!({ "method": "title", "order": "ascending" }));
        let properties = call.body["params"]["properties"].as_array().unwrap();
        for field in ["title", "playcount", "resume", "art", "thumbnail", "dateadded", "lastplayed"] {
            assert!(properties.contains(&json!(field)), "missing movie property {field}");
        }

        let show = kodi.tvshow_details(3).await.unwrap();
        assert_eq!(show["type"], json!("tvshows"));
        assert_eq!(show["episodes"][0]["type"], json!("episodes"));
        assert_eq!(show["episodes"][0]["id"], json!(30));
        assert!(kodi.movie_details(99).await.is_err());
    }

    #[tokio::test]
    async fn availability_for_movies_and_episodes() {
        let mock = MockKodi::start(|method, params| match method {
            "VideoLibrary.GetMovies" => json!({ "movies": [
                { "movieid": 11, "file": "nfs://nas/Movies/Film (2020)/Film.mkv", "uniqueid": { "imdb": "tt1" } },
                { "movieid": 12, "file": "nfs://nas/Movies/Other/Other.mkv", "uniqueid": { "tmdb": "42" } }
            ] }),
            "VideoLibrary.GetTVShows" => json!({ "tvshows": [{ "tvshowid": 5, "uniqueid": { "tmdb": "100" } }] }),
            "VideoLibrary.GetEpisodes" => {
                assert_eq!(params["tvshowid"], json!(5));
                json!({ "episodes": [
                    { "episodeid": 51, "season": 1, "episode": 1, "file": "nfs://nas/TV/Show/Season 01/S01E01.mkv" },
                    { "episodeid": 52, "season": 1, "episode": 2, "file": "nfs://nas/TV/Show/Season 01/S01E02.mkv" }
                ] })
            }
            _ => Value::Null,
        })
        .await;
        let kodi = player(&mock, "", "");
        let movie = |id: i64, paths: Value| {
            json!({ "media": { "source": "tmdb", "type": "movie", "id": id }, "scope": { "kind": "movie" }, "relativePaths": paths })
        };
        let by_id = kodi.availability(&movie(42, json!([]))).await.unwrap();
        assert_eq!(by_id.to_json(), json!({ "available": true, "itemType": "movie", "itemId": 12 }));
        let by_path = kodi.availability(&movie(7, json!(["Movies/Film (2020)/Film.mkv"]))).await.unwrap();
        assert_eq!(by_path.item_id, 11);
        let missing = kodi.availability(&movie(7, json!(["Movies/Nope/Nope.mkv"]))).await.unwrap();
        assert_eq!(missing.to_json(), json!({ "available": false, "itemType": "", "itemId": 0 }));

        let tv = |scope: Value, paths: Value| {
            json!({ "media": { "source": "tmdb", "type": "tv", "id": 100 }, "scope": scope, "relativePaths": paths })
        };
        let episode = kodi
            .availability(&tv(json!({ "kind": "episode", "season": 1, "episode": 2 }), json!(["TV/Show/Season 01/S01E02.mkv"])))
            .await
            .unwrap();
        assert_eq!(episode.to_json(), json!({ "available": true, "itemType": "episode", "itemId": 52 }));
        let season_missing_file = kodi
            .availability(&tv(
                json!({ "kind": "season", "season": 1 }),
                json!(["TV/Show/Season 01/S01E01.mkv", "TV/Show/Season 01/S01E03.mkv"]),
            ))
            .await
            .unwrap();
        assert!(!season_missing_file.available);

        let invalid = kodi.availability(&json!({ "media": { "source": "tvdb", "type": "movie", "id": 1 } })).await;
        assert_eq!(invalid.unwrap_err().to_string(), "Invalid Kodi availability task.");
    }

    #[tokio::test]
    async fn catalog_enrichment_marks_library_items() {
        let mock = MockKodi::start(|method, _| match method {
            "VideoLibrary.GetMovies" => json!({ "movies": [{ "movieid": 1, "title": "Film", "year": 2020 }] }),
            "VideoLibrary.GetTVShows" => {
                json!({ "tvshows": [{ "tvshowid": 5, "title": "Show", "year": 2019, "uniqueid": { "tmdb": "100" } }] })
            }
            "VideoLibrary.GetEpisodes" => json!({ "episodes": [
                { "season": 1, "episode": 1 }, { "season": 1, "episode": 2 }, { "season": 2, "episode": 1 }
            ] }),
            _ => Value::Null,
        })
        .await;
        let kodi = player(&mock, "", "");

        let mut list = json!({ "items": [
            { "title": "Film", "year": 2020, "media": { "source": "tmdb", "type": "movie", "id": 9 } },
            { "title": "Unknown", "year": 2020, "media": { "source": "tmdb", "type": "movie", "id": 8 } },
            { "title": "Show", "year": 1999, "media": { "source": "tmdb", "type": "tv", "id": 100 } }
        ] });
        kodi.enrich_catalog(&mut list).await.unwrap();
        let flags: Vec<&Value> = list["items"].as_array().unwrap().iter().map(|item| &item["inLibrary"]).collect();
        assert_eq!(flags, [&json!(true), &json!(false), &json!(true)]);

        let mut show = json!({
            "title": "Show", "year": 2019, "media": { "source": "tmdb", "type": "tv", "id": 100 },
            "seasons": [{ "number": 1, "episodeCount": 2 }, { "number": 2, "episodeCount": 8 }, { "number": 3, "episodeCount": 0 }]
        });
        kodi.enrich_catalog(&mut show).await.unwrap();
        assert_eq!(show["inLibrary"], json!(true));
        let seasons: Vec<&Value> = show["seasons"].as_array().unwrap().iter().map(|s| &s["inLibrary"]).collect();
        assert_eq!(seasons, [&json!(true), &json!(false), &json!(false)]);

        let mut season = json!({
            "number": 1, "media": { "source": "tmdb", "type": "tv", "id": 100 },
            "episodes": [{ "number": 1 }, { "number": 3 }]
        });
        kodi.enrich_catalog(&mut season).await.unwrap();
        assert_eq!(season["episodes"][0]["inLibrary"], json!(true));
        assert_eq!(season["episodes"][1]["inLibrary"], json!(false));

        let mut single = json!({ "title": "Film", "year": 2020, "media": { "source": "tmdb", "type": "movie", "id": 9 } });
        kodi.enrich_catalog(&mut single).await.unwrap();
        assert_eq!(single["inLibrary"], json!(true));
    }

    #[tokio::test]
    async fn images_are_fetched_from_the_configured_host_with_credentials() {
        let mock = MockKodi::start(|_, _| Value::Null).await;
        let kodi = player(&mock, "kodi", "secret");
        let image = kodi.fetch_image("image://http%3a%2f%2fevil.example%2fx.jpg/").await.unwrap();
        assert_eq!(image.content_type, "image/png");
        assert_eq!(&image.bytes[..], b"PNGDATA");
        let request = mock.image_requests().pop().unwrap();
        assert_eq!(request.0, "/image/image%3A%2F%2Fhttp%253a%252f%252fevil.example%252fx.jpg%2F");
        assert_eq!(request.1.as_deref(), Some("Basic a29kaTpzZWNyZXQ="));
        assert_eq!(kodi.fetch_image("missing").await.unwrap_err().to_string(), "Kodi artwork returned HTTP 404.");
    }
}
