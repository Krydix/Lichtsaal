//! The Lichtsaal gateway: the `/api/*` surface the web UI talks to.
//!
//! It controls a [`Player`] (the built-in [`LocalPlayer`] or Kodi over JSON-RPC), browses YouTube through
//! `yt-dlp` and the YouTube session connector, keeps the shared playback
//! queue, and pushes live state over the `/api/events` WebSocket.

mod browser;
mod browser_import;
mod config;
mod connector;
mod discovery;
mod error;
mod events;
mod jsutil;
mod kodi;
mod languages;
mod local;
mod playback;
mod player;
mod queue;
mod routes;
mod silent;
mod sponsorblock;
mod stream_proxy;
mod state;
#[cfg(test)]
mod testutil;
mod tracking;
mod youtube;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

pub use kodi::KodiPlayer;
pub use local::discover::{Origin, Roots, Suggestion, discover};
pub use local::folders::{FolderKind, Folders};
pub use local::{EpisodeMetadata, LocalConfig, LocalPlayer, MetadataSource, OutputOption, OutputState, TitleMetadata, VideoOutput};
pub use player::{
    ActivePlayback, Availability, IMAGE_ROUTE, InputAction, LibraryKind, LibraryNowPlaying, PlaybackState, Player, PlayerImage,
    SkipDirection,
};
pub use state::KodiConfig;
use state::PlayerChoice;

use config::Settings;
use local::SwitchPlayer;
use playback::Core;
pub use playback::{NextEpisode, Segments};

/// Makes stream lookups run as an account that is already connected: writes
/// the lookup cookie file from the stored session unless one exists.
pub fn use_stored_account_for_lookups(data_dir: &std::path::Path, cookie_header: &str) {
    let path = data_dir.join(playback::COOKIES_FILE);
    if path.is_file() {
        return;
    }
    let cookies = browser_import::cookies_from_header(cookie_header);
    if cookies.is_empty() {
        return;
    }
    if let Err(error) = browser_import::write_cookie_file(&path, &cookies) {
        tracing::warn!("Unable to store the YouTube cookies for lookups: {error}");
    }
}

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// Where `state.json` lives.
    pub data_dir: PathBuf,
    /// YouTube session connector base URL.
    pub yt_sync_base_url: String,
    /// This server's own base URL, e.g. "http://127.0.0.1:8095".
    pub public_base_url: String,
    /// The built-in player (library folder + the host's video output).
    /// When set it is the default player and Kodi is opt-in; when None the
    /// gateway only drives Kodi.
    pub local: Option<LocalConfig>,
}

impl GatewayConfig {
    /// Build a config for a server listening on `port`. `YT_SYNC_BASE_URL`
    /// overrides the connector location (default `http://127.0.0.1:8091`).
    /// The remaining optional environment variables (`YT_DLP_BIN`,
    /// `FFMPEG_BIN`, `YT_DLP_TIMEOUT_MS`, `KODI_REQUEST_TIMEOUT_MS`,
    /// `SPONSORBLOCK_API_URL`, `LICHTSAAL_MEDIA_BASE_URL`,
    /// `YOUTUBE_BROWSER_DEBUG_PORT`, `YOUTUBE_BROWSER_PROFILE_DIR`,
    /// `YOUTUBE_BROWSER_EXECUTABLE`) are read by [`Gateway::new`].
    pub fn from_env(data_dir: PathBuf, port: u16) -> Self {
        let connector = std::env::var("YT_SYNC_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8091".into());
        Self {
            data_dir,
            yt_sync_base_url: config::trim_base(&connector),
            public_base_url: format!("http://127.0.0.1:{port}"),
            local: None,
        }
    }
}

/// Cheap to clone; all clones share one state.
#[derive(Clone)]
pub struct Gateway {
    core: Arc<Core>,
}

impl Gateway {
    /// Load (and re-save) the state file and start the background poller.
    pub async fn new(config: GatewayConfig) -> anyhow::Result<Self> {
        let settings = Settings::from_env(&config);
        Self::with_settings(config, settings).await
    }

    pub(crate) async fn with_settings(config: GatewayConfig, settings: Settings) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("Lichtsaal/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let mut app = state::load(&config.data_dir).await;
        if config.local.is_some() && app.player == Some(PlayerChoice::Kodi) && !app.kodi_configured {
            // Kodi was chosen but never set up, most likely by accident.
            app.player = Some(PlayerChoice::Builtin);
        }
        let kodi = Arc::new(KodiPlayer::new(http.clone(), app.kodi.clone(), settings.kodi_timeout));
        let switch = config.local.clone().map(|local| {
            let local = Arc::new(LocalPlayer::new(http.clone(), config.data_dir.clone(), local));
            Arc::new(SwitchPlayer::new(local, kodi.clone(), app.player.unwrap_or(PlayerChoice::Builtin)))
        });
        let player: Arc<dyn Player> = match &switch {
            Some(switch) => switch.clone(),
            None => kodi.clone(),
        };
        let core = Core::new(config, settings, app, http, kodi, player, switch);
        core.persist().await?;
        core.start_polling();
        Ok(Self { core })
    }

    pub fn desktop_defaults(&self, locale: &str) {
        let mut rt = self.core.runtime.lock();
        if !rt.app.extra.contains_key("maxHeight") {
            let _ = self.core.ytdlp.set_max_height(0);
        }
        let code = languages::language(locale);
        if !languages::codes().any(|c| c == code) { return; }
        // Keep this fallback independent of the subtitle setting, even when
        // an older installation already saved "Original" as its preference.
        rt.system_audio = code.clone();
        if !rt.app.extra.contains_key("languages") {
            let prefs = languages::Languages { subtitle_language:code.to_owned(), ..Default::default() };
            rt.app.extra.insert("languages".into(), serde_json::json!(prefs));
        }
    }

    pub fn display_height(&self, height: u32) {
        self.core.ytdlp.set_display_height(height);
    }

    /// All `/api/*` routes, including the `/api/events` WebSocket and a
    /// JSON 404 for unknown `/api/...` paths. Routes the host mounts with
    /// a more specific prefix (e.g. `/api/media/...`) take precedence.
    pub fn router(&self) -> axum::Router {
        routes::router(self.core.clone())
    }

    pub fn attach_session(&self, session: ytsession::YtSession) -> anyhow::Result<()> {
        self.core.connector.embedded.set(session).map_err(|_| anyhow::anyhow!("Session already attached"))
    }

    pub async fn flush(&self) -> anyhow::Result<()> {
        if let Some(switch) = &self.core.switch {
            switch.local().flush().await;
        }
        self.core.persist().await
    }

    /// Built-in screen only. An empty title means the stream is loading
    /// but the remote supplied only a video ID.
    pub fn loading_title(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.core.runtime.lock().loading_title.subscribe()
    }

    pub fn segments(&self) -> tokio::sync::watch::Receiver<Segments> {
        self.core.runtime.lock().segments.subscribe()
    }

    pub async fn respond_to_cue(&self, token: u64, intro_end: Option<f64>) -> anyhow::Result<()> {
        let command = match intro_end {
            Some(end) => serde_json::json!({"action":"seek","seconds":end,"startToken":token}),
            None => serde_json::json!({"action":"watchCredits","token":token}),
        };
        self.core.control(&command).await
    }

    pub async fn next_still(&self, token: u64) -> Option<Vec<u8>> {
        self.core.next_still(token).await
    }

    /// Live countdown for the native player window.
    pub fn upcoming(&self) -> tokio::sync::watch::Receiver<Option<NextEpisode>> {
        self.core.upcoming()
    }
    /// The next episode, known while the current one still plays.
    pub fn following(&self) -> tokio::sync::watch::Receiver<Option<NextEpisode>> {
        self.core.following()
    }
    pub async fn play_following(&self, token: u64) -> anyhow::Result<()> {
        self.core.play_following(token).await
    }
    pub async fn answer_next(&self, token: u64, play: bool) -> anyhow::Result<()> {
        self.core.answer_next(token, play).await
    }

    /// Play a file path or an http URL that is neither a library item nor
    /// a YouTube video, for example a film that is still downloading.
    pub async fn play_source(&self, source: &str, title: &str) -> anyhow::Result<()> {
        self.core.play_source(source, title).await
    }

    pub fn local_player(&self) -> Option<Arc<LocalPlayer>> {
        self.core.switch.as_ref().map(|s| s.local().clone())
    }

    /// The active player, for other crates (e.g. library scan after import).
    pub fn player(&self) -> Arc<dyn Player> {
        self.core.player.clone()
    }

    /// Give the built-in player its source of posters, plots and episode
    /// titles. A no-op when there is no built-in player.
    pub fn set_metadata_source(&self, source: Arc<dyn MetadataSource>) {
        if let Some(switch) = &self.core.switch {
            switch.local().set_metadata_source(source);
        }
    }

    /// Per-installation secret from the state file. The Node server handed
    /// this to the session connector as its default encryption key.
    pub fn installation_secret(&self) -> String {
        self.core.runtime.lock().app.installation_secret.clone()
    }

    /// Annotate a media-catalog JSON payload with `inLibrary` flags (the
    /// Node media proxy did this for catalog responses). Best-effort: on
    /// failure the payload is returned unchanged.
    pub async fn enrich_catalog_availability(&self, mut payload: Value) -> Value {
        let original = payload.clone();
        match self.core.player.enrich_catalog(&mut payload).await {
            Ok(()) => payload,
            Err(_) => original,
        }
    }

    /// Stop helper processes started by the gateway (the sign-in browser).
    pub fn shutdown(&self) {
        self.core.browser.shutdown();
    }
}

#[cfg(test)]
mod tests;
