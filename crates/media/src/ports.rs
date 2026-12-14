//! The outward contract of the media core: what the binary must provide.

use std::{future::Future, pin::Pin};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::app::{MediaType, RequestScope};

/// The single source of acquisition network access.
///
/// Indexer searches, `.torrent` fetches and the torrent runtime obtain their
/// network handle only through this trait. While it returns `None` nothing
/// download-related is attempted: requests wait in `awaiting_vpn` and
/// downloads are persisted as `paused_vpn`.
pub trait VpnGate: Send + Sync {
    /// Some(net) only while the tunnel is verified up. Never cache the handle across awaits longer than one operation.
    fn net(&self) -> Option<vpnnet::SharedNet>;
    /// Human-readable reason shown to the user while the gate is closed.
    fn closed_reason(&self) -> String;
    /// Resolves the next time the gate state changes (open->closed or closed->open).
    fn changed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// One imported request whose presence in the player's library is checked.
///
/// This is the Rust shape of the task the Go backend posted to the Node
/// gateway's `/api/kodi/availability` route (`media`, `title`, `scope`,
/// `relativePaths`), with the catalog reference split into the external ids
/// that are actually known for the request.
///
/// Matching rules the gateway applied, which an implementation should keep:
/// * movie: a library movie whose `uniqueid` matches `tmdb_id`/`imdb_id`, or
///   whose file path ends with one of `relative_paths` (also tried without
///   the first path segment, which is the library source folder);
/// * episode scope: the episode `scope.season`/`scope.episode` of the show
///   exists and every entry of `relative_paths` is visible as an episode file;
/// * season scope: at least one episode of `scope.season` exists and every
///   entry of `relative_paths` is visible as an episode file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailabilityQuery {
    pub media_type: MediaType,
    /// TMDB id (decimal digits) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<String>,
    /// IMDb id (`tt…`) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imdb_id: Option<String>,
    /// Catalog title of the movie or show.
    pub title: String,
    /// `movie`, `season` (with `season`) or `episode` (with `season` and `episode`).
    pub scope: RequestScope,
    /// Slash-separated paths relative to the library root, e.g.
    /// `Movies/Arrival (2016) {tmdb=329865}/Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv`.
    pub relative_paths: Vec<String>,
}

/// The media player whose library receives imported files (Kodi).
#[async_trait]
pub trait LibraryPlayer: Send + Sync {
    /// Asks the player to start a video library scan. Returns once the scan
    /// was requested; it does not wait for the scan to finish.
    async fn scan_library(&self) -> anyhow::Result<()>;
    /// Returns, for each queried item, whether the player's library now contains it.
    /// The result must have exactly one entry per query, in the same order.
    async fn availability(&self, items: &[AvailabilityQuery]) -> anyhow::Result<Vec<bool>>;
}

/// The screen that plays a film which is still downloading.
#[async_trait]
pub trait ScreenPlayer: Send + Sync {
    /// The address at which the player on this machine reaches the stream
    /// route [`crate::http::STREAM_PREFIX`]`/{token}` of the media router.
    fn stream_url(&self, token: &str) -> String;
    /// Starts playing `source`, an absolute file path or an http URL.
    async fn play(&self, source: &str, title: &str) -> anyhow::Result<()>;
}
