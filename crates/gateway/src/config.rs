//! Runtime settings read from the same optional environment variables as
//! the Node server. Read once at construction; nothing below reads env.

use std::path::PathBuf;
use std::time::Duration;

use crate::GatewayConfig;

#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub yt_dlp_bin: String,
    pub ffmpeg_bin: String,
    pub resolve_timeout: Duration,
    pub kodi_timeout: Duration,
    pub sponsorblock_api_url: String,
    pub media_base_url: String,
    pub browser_debug_port: u16,
    pub browser_profile_dir: PathBuf,
    pub browser_executable: Option<String>,
    pub poll_interval: Duration,
}

fn env_text(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn env_number<T: std::str::FromStr>(name: &str, default: T) -> T {
    env_text(name).and_then(|value| value.trim().parse().ok()).unwrap_or(default)
}

pub(crate) fn trim_base(url: &str) -> String {
    url.strip_suffix('/').unwrap_or(url).to_string()
}

fn home_dir() -> PathBuf {
    env_text("HOME").or_else(|| env_text("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn default_browser_profile_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        home_dir().join("Library/Application Support/KodiYT-Remote/youtube-browser-profile")
    } else if cfg!(windows) {
        env_text("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home_dir)
            .join("KodiYT-Remote")
            .join("youtube-browser-profile")
    } else {
        home_dir().join(".local/share/KodiYT-Remote/youtube-browser-profile")
    }
}

impl Settings {
    pub fn from_env(config: &GatewayConfig) -> Self {
        Self {
            yt_dlp_bin: env_text("YT_DLP_BIN").unwrap_or_else(|| "yt-dlp".into()),
            ffmpeg_bin: env_text("FFMPEG_BIN").unwrap_or_else(|| "ffmpeg".into()),
            resolve_timeout: Duration::from_millis(env_number("YT_DLP_TIMEOUT_MS", 30_000)),
            kodi_timeout: Duration::from_millis(env_number("KODI_REQUEST_TIMEOUT_MS", 5_000)),
            sponsorblock_api_url: trim_base(
                &env_text("SPONSORBLOCK_API_URL").unwrap_or_else(|| "https://sponsor.ajay.app".into()),
            ),
            // The media backend now lives in the same binary, so its health
            // endpoint defaults to this server's own address.
            media_base_url: trim_base(
                &env_text("KODIYT_MEDIA_BASE_URL").unwrap_or_else(|| config.public_base_url.clone()),
            ),
            browser_debug_port: env_number("YOUTUBE_BROWSER_DEBUG_PORT", 9222),
            browser_profile_dir: env_text("YOUTUBE_BROWSER_PROFILE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(default_browser_profile_dir),
            browser_executable: env_text("YOUTUBE_BROWSER_EXECUTABLE").filter(|value| !value.is_empty()),
            poll_interval: Duration::from_secs(1),
        }
    }
}
