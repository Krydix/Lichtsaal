//! Optional signed-in YouTube session ("YouTube session connector").
//!
//! Rust port of `connector/server.mjs`: stores a cookie session imported from an
//! isolated local Chrome/Chromium profile (encrypted at rest, file-compatible
//! with the Node connector), and uses it to fetch and normalize personalized
//! YouTube pages and to relay watch history.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! let config = ytsession::YtSessionConfig::from_env("/var/lib/lichtsaal".into());
//! let session = ytsession::YtSession::new(config).await?;
//! let app = axum::Router::new().nest("/ytsession", session.router());
//! # let _ = app; Ok(()) }
//! ```

mod browser;
mod config;
mod cookies;
mod innertube;
mod js;
mod normalize;
/// Shared parsers for anonymous public pages and authenticated sessions.
pub mod pages {
    pub use crate::normalize::{
        collect_renderers, extract_initial_data, extract_initial_player_response, extract_renderer_runs_text,
        find_rich_grid_contents, normalize_home_item, parse_duration_seconds,
    };
}
mod routes;
mod service;
mod session_store;
mod tracking;

use std::sync::Arc;

use config::Settings;
pub use config::{YtSessionConfig, default_browser_profile_dir, media_command, media_tool, set_yt_dlp_update, YtDlpUpdate, PYTHON_YT_DLP, SYSTEM_PYTHON};
use service::Service;

/// Handle to the session service. Cheap to clone.
#[derive(Clone)]
pub struct YtSession {
    service: Arc<Service>,
}

impl YtSession {
    /// Loads (and decrypts) any saved session. Reads the optional `YT_SYNC_*`, `YT_DLP_*`
    /// and `YOUTUBE_BROWSER_*` environment variables.
    pub async fn new(config: YtSessionConfig) -> anyhow::Result<Self> {
        Self::with_settings(Settings::from_env(&config)).await
    }

    async fn with_settings(settings: Settings) -> anyhow::Result<Self> {
        Ok(Self {
            service: Arc::new(Service::new(settings).await?),
        })
    }

    /// The connector's routes (`/health`, `/api/ytsync/...`), relative so they can be nested.
    pub fn router(&self) -> axum::Router {
        routes::router(self.service.clone())
    }

    /// The stored session's `Cookie` header, for in-process use only (stream lookups).
    pub fn cookie_header(&self) -> Option<String> {
        self.service.cookie_header()
    }

    /// Session summary as returned by `GET /api/ytsync/session` (cookie names only, no values).
    pub fn session_info(&self) -> serde_json::Value {
        self.service.session_info()
    }

    pub async fn home(&self, continuation: &str) -> anyhow::Result<serde_json::Value> {
        self.service.home(continuation).await
    }
    pub async fn watch_context(&self, id: &str) -> anyhow::Result<serde_json::Value> {
        self.service.watch_context(Some(id)).await
    }
    pub async fn comments(&self, body: &serde_json::Value) -> anyhow::Result<serde_json::Value> {
        self.service.comments_continuation(body).await
    }
    pub async fn record_watch(&self, body: &serde_json::Value) -> anyhow::Result<serde_json::Value> {
        self.service.watch(body).await
    }
    pub async fn import(&self, body: &serde_json::Value) -> anyhow::Result<serde_json::Value> {
        self.service.import_session(body).await
    }
    pub async fn disconnect(&self) -> anyhow::Result<()> {
        self.service.clear_session().await
    }

    /// Guided sign-in status: `{ supported, ready, browser, account }`.
    pub async fn browser_status(&self) -> serde_json::Value {
        self.service.browser_status().await
    }

    /// Opens the isolated sign-in browser (no-op when it is already running).
    pub async fn browser_start(&self) -> anyhow::Result<()> {
        self.service.browser_start().await
    }

    /// Imports the sign-in browser's cookies as the session and closes the browser.
    pub async fn browser_complete(&self) -> anyhow::Result<serde_json::Value> {
        self.service.browser_complete().await
    }

    /// Closes the sign-in browser without importing anything.
    pub async fn browser_cancel(&self) {
        self.service.browser_cancel().await;
    }
}

#[cfg(test)]
mod tests;
