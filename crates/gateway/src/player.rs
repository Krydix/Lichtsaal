//! The player abstraction. Routes and the playback engine talk to
//! `Arc<dyn Player>`; Kodi is one implementation (`crate::kodi::KodiPlayer`).

use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use serde_json::{Value, json};

use crate::jsutil::encode_uri_component;

/// Gateway route that serves player artwork. Library items returned by a
/// `Player` reference artwork through this route so the browser never needs
/// direct (credentialed) access to the player.
pub const IMAGE_ROUTE: &str = "/api/kodi/image";

/// Client-facing artwork URL for a player-specific image reference.
pub fn image_url(source: &str) -> String {
    if source.is_empty() { String::new() } else { format!("{IMAGE_ROUTE}?url={}", encode_uri_component(source)) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    Movies,
    TvShows,
    Episodes,
}

impl LibraryKind {
    /// The name used in API paths and in the `type` field of library items.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::TvShows => "tvshows",
            Self::Episodes => "episodes",
        }
    }
}

/// Navigation / remote-control keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
    Home,
    Info,
    Osd,
    ContextMenu,
}

impl InputAction {
    pub fn parse(action: &str) -> Option<Self> {
        Some(match action {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "select" => Self::Select,
            "back" => Self::Back,
            "home" => Self::Home,
            "info" => Self::Info,
            "osd" => Self::Osd,
            "context" => Self::ContextMenu,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipDirection {
    Next,
    Previous,
}

/// A library item the player is currently playing on its own (not a stream
/// the gateway handed it).
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryNowPlaying {
    pub series_id: Option<i64>,
    pub id: Value,
    /// "movie", "episode" or "musicvideo".
    pub media_type: String,
    pub title: String,
    /// Secondary line, e.g. "Show · S1 E2".
    pub subtitle: String,
    /// Player-specific image references (see [`Player::fetch_image`]).
    pub thumbnail: String,
    pub poster: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivePlayback {
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub library_item: Option<LibraryNowPlaying>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlaybackState {
    /// 0..=100 when the player reports it.
    pub volume: Option<f64>,
    /// None when no video is playing.
    pub active: Option<ActivePlayback>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerImage {
    pub content_type: String,
    pub bytes: Bytes,
}

/// Result of an availability lookup for an imported media request.
#[derive(Debug, Clone, PartialEq)]
pub struct Availability {
    pub available: bool,
    /// "movie", "episode" or "" when unavailable.
    pub item_type: String,
    pub item_id: i64,
}

impl Availability {
    pub fn to_json(&self) -> Value {
        json!({ "available": self.available, "itemType": self.item_type, "itemId": self.item_id })
    }
}

#[async_trait]
pub trait Player: Send + Sync {
    /// Short identifier, e.g. "kodi". Used as `nowPlaying.source` for
    /// library items the player plays on its own.
    fn name(&self) -> &'static str;

    /// Succeeds when the player is reachable and accepts commands.
    async fn ping(&self) -> Result<()>;

    /// Play a direct media URL or file path.
    async fn play_url(&self, url: &str) -> Result<()>;
    /// True when [`Player::play_stream`] can take the sound as a second URL.
    fn separate_audio(&self) -> bool {
        false
    }
    /// Play a network stream whose sound may be a separate URL.
    async fn play_stream(&self, url: &str, audio_url: Option<&str>, start: f64, _title: Option<&str>) -> Result<()> {
        let _ = audio_url;
        self.play_url(url).await?;
        if start > 0. { self.seek(start).await?; }
        Ok(())
    }
    /// Play a library item (`Movies` or `Episodes`).
    async fn play_library_item(&self, kind: LibraryKind, id: i64, resume: bool) -> Result<()>;

    // Playback control. These are no-ops when nothing is playing.
    async fn play_pause(&self) -> Result<()>;
    async fn seek(&self, seconds: f64) -> Result<()>;
    async fn stop(&self) -> Result<()>;
    async fn skip(&self, direction: SkipDirection) -> Result<()>;
    async fn set_volume(&self, volume: f64) -> Result<()>;

    // Remote input.
    async fn input(&self, action: InputAction) -> Result<()>;
    async fn send_text(&self, text: &str) -> Result<()>;

    async fn playback_state(&self) -> Result<PlaybackState>;

    // Library. Items are JSON objects in the shape the UI consumes: the
    // player's own fields plus `id`, `type`, `poster`, `fanart`, `watched`,
    // `progress`.
    async fn library_movies(&self) -> Result<Vec<Value>>;
    async fn library_tvshows(&self) -> Result<Vec<Value>>;
    async fn library_episodes(&self, tvshow_id: i64) -> Result<Vec<Value>>;
    async fn movie_details(&self, id: i64) -> Result<Value>;
    /// Show details including an `episodes` array.
    async fn tvshow_details(&self, id: i64) -> Result<Value>;
    async fn scan_library(&self) -> Result<()>;
    /// Mark a movie or episode watched/unwatched.
    async fn set_watched(&self, kind: LibraryKind, id: i64, watched: bool) -> Result<()>;

    /// Fetch artwork by a reference previously returned by this player.
    async fn fetch_image(&self, source: &str) -> Result<PlayerImage>;

    /// Is the media described by an import task (`{ media, scope,
    /// relativePaths }`) visible in the player's library?
    async fn availability(&self, task: &Value) -> Result<Availability>;

    /// Annotate a media-catalog payload (search/discover/details/season)
    /// with `inLibrary` flags. Used by the media proxy in the host binary.
    async fn enrich_catalog(&self, payload: &mut Value) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_urls_are_encoded_and_empty_stays_empty() {
        assert_eq!(image_url(""), "");
        assert_eq!(image_url("image://http%3a%2f%2fx/"), "/api/kodi/image?url=image%3A%2F%2Fhttp%253a%252f%252fx%2F");
    }

    #[test]
    fn input_actions_parse() {
        assert_eq!(InputAction::parse("osd"), Some(InputAction::Osd));
        assert_eq!(InputAction::parse("reboot"), None);
    }
}
