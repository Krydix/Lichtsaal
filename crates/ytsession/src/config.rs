//! Configuration: the public [`YtSessionConfig`] plus the optional tuning
//! knobs the Node connector read from the environment.

use std::path::{Path, PathBuf};

/// How the session service is embedded.
#[derive(Debug, Clone)]
pub struct YtSessionConfig {
    /// Default location for the session file and the generated secret.
    pub data_dir: PathBuf,
    /// Value of `Access-Control-Allow-Origin` (`YT_SYNC_ALLOWED_ORIGIN`); `None` means `*`.
    pub allowed_origin: Option<String>,
}

impl YtSessionConfig {
    /// Reads `YT_SYNC_ALLOWED_ORIGIN`. Every other optional `YT_SYNC_*`, `YT_DLP_*` and
    /// `YOUTUBE_BROWSER_*` variable is read when [`crate::YtSession::new`] runs.
    pub fn from_env(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            allowed_origin: env_string("YT_SYNC_ALLOWED_ORIGIN"),
        }
    }
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn env_non_empty(name: &str) -> Option<String> {
    env_string(name).filter(|value| !value.is_empty())
}

fn env_number(name: &str, default: u64) -> u64 {
    match env_string(name) {
        Some(raw) => match raw.trim().parse::<f64>() {
            Ok(value) if value.is_finite() && value >= 0.0 => value as u64,
            _ => {
                tracing::warn!(
                    variable = name,
                    "Ignoring a non-numeric value; using the default."
                );
                default
            }
        },
        None => default,
    }
}

/// Everything the service needs at runtime, resolved once.
#[derive(Clone)]
pub(crate) struct Settings {
    pub session_file: PathBuf,
    pub data_dir: PathBuf,
    pub allowed_origin: String,
    pub encryption_key: Option<String>,
    pub accept_language: String,
    pub watch_event_limit: usize,
    pub tracking_cache_ttl_ms: i64,
    pub history_mark_retry_ms: i64,
    pub yt_dlp_timeout_ms: u64,
    pub yt_dlp_bin: String,
    pub max_cookie_header_length: usize,
    pub browser_executable: Option<String>,
    pub browser_profile_dir: PathBuf,
    pub browser_debug_port: u16,
}

impl Settings {
    /// Defaults only, no environment access (used by tests).
    pub fn defaults(config: &YtSessionConfig) -> Self {
        Self {
            session_file: config.data_dir.join("youtube-session.json"),
            data_dir: config.data_dir.clone(),
            allowed_origin: config
                .allowed_origin
                .clone()
                .unwrap_or_else(|| "*".to_owned()),
            encryption_key: None,
            accept_language: "en-US,en;q=0.9".to_owned(),
            watch_event_limit: 500,
            tracking_cache_ttl_ms: 1000 * 60 * 30,
            history_mark_retry_ms: 1000 * 60 * 5,
            yt_dlp_timeout_ms: 30_000,
            yt_dlp_bin: "yt-dlp".to_owned(),
            max_cookie_header_length: 7000,
            browser_executable: None,
            browser_profile_dir: default_browser_profile_dir(),
            browser_debug_port: 0,
        }
    }

    pub fn from_env(config: &YtSessionConfig) -> Self {
        let defaults = Self::defaults(config);
        Self {
            session_file: env_string("YT_SYNC_SESSION_FILE")
                .map(PathBuf::from)
                .unwrap_or(defaults.session_file),
            encryption_key: env_non_empty("YT_SYNC_ENCRYPTION_KEY"),
            accept_language: env_string("YT_SYNC_ACCEPT_LANGUAGE")
                .unwrap_or(defaults.accept_language),
            watch_event_limit: env_number("YT_SYNC_WATCH_EVENT_LIMIT", 500) as usize,
            tracking_cache_ttl_ms: env_number("YT_SYNC_TRACKING_CACHE_TTL_MS", 1000 * 60 * 30)
                as i64,
            history_mark_retry_ms: env_number("YT_SYNC_HISTORY_MARK_RETRY_MS", 1000 * 60 * 5)
                as i64,
            yt_dlp_timeout_ms: env_number("YT_DLP_TIMEOUT_MS", 30_000),
            yt_dlp_bin: media_tool("YT_DLP_BIN", "yt-dlp"),
            max_cookie_header_length: env_number("YT_SYNC_MAX_COOKIE_HEADER_LENGTH", 7000) as usize,
            browser_executable: env_non_empty("YOUTUBE_BROWSER_EXECUTABLE"),
            browser_profile_dir: env_string("YOUTUBE_BROWSER_PROFILE_DIR")
                .map(PathBuf::from)
                .unwrap_or(defaults.browser_profile_dir),
            browser_debug_port: u16::try_from(env_number("YOUTUBE_BROWSER_DEBUG_PORT", 0))
                .unwrap_or(0),
            ..defaults
        }
    }
}

/// The account connector and gateway must open the same sign-in profile.
/// Keep the existing location on upgrades, including custom data directories.
pub fn default_browser_profile_dir() -> PathBuf {
    let base = platform::data_base().unwrap_or_else(|| PathBuf::from("."));
    let current = base.join("Lichtsaal/youtube-browser-profile");
    let previous = base.join("KodiYT-Remote/youtube-browser-profile");
    if !current.exists() && previous.is_dir() { previous } else { current }
}

/// Keep the gateway and watch-history connector on the same bundled tools.
/// Cargo runs and the standalone server continue to search PATH.
pub fn media_tool(variable: &str, name: &str) -> String {
    resolve_tool(env_non_empty(variable), std::env::current_exe().ok().as_deref(), name)
}

fn resolve_tool(explicit: Option<String>, exe: Option<&Path>, name: &str) -> String {
    if let Some(path) = explicit {
        return path;
    }
    if let Some(bin) = exe.and_then(Path::parent)
        && bin.ends_with("Contents/MacOS")
        && let Some(contents) = bin.parent()
    {
        return contents.join("Helpers").join(name).to_string_lossy().into_owned();
    }
    if let Some(bin) = exe.and_then(Path::parent) {
        let tool = bin.join("helpers").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if tool.is_file() {
            return tool.to_string_lossy().into_owned();
        }
    }
    name.into()
}

#[test]
fn media_tools_follow_the_bundle_even_when_moved() {
    let exe = Some(Path::new("/My Apps/Screen.app/Contents/MacOS/Lichtsaal"));
    for tool in ["yt-dlp", "ffmpeg"] {
        assert_eq!(resolve_tool(None, exe, tool), Path::new("/My Apps/Screen.app/Contents").join("Helpers").join(tool).to_string_lossy());
        assert_eq!(resolve_tool(Some("/custom/tool".into()), exe, tool), "/custom/tool");
        assert_eq!(resolve_tool(None, Some(Path::new("target/release/Lichtsaal")), tool), tool);
        assert_eq!(resolve_tool(None, None, tool), tool);
    }
}

/// A verified yt-dlp update that takes the place of the bundled or system copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YtDlpUpdate {
    /// Pure-Python packages. The Mac launcher imports them ahead of its own copy.
    /// On Linux the system Python runs them instead of the distribution's yt-dlp.
    Packages(PathBuf),
    /// The standalone Windows executable.
    Executable(PathBuf),
}

static YT_DLP_UPDATE: std::sync::RwLock<Option<YtDlpUpdate>> = std::sync::RwLock::new(None);

/// Applies to every yt-dlp started afterwards. `None` returns to the shipped copy.
pub fn set_yt_dlp_update(update: Option<YtDlpUpdate>) {
    *YT_DLP_UPDATE.write().unwrap_or_else(|e| e.into_inner()) = update;
}

/// Runs yt-dlp from `LICHTSAAL_YT_DLP_PACKAGES` with the system Python on Linux.
pub const PYTHON_YT_DLP: &str =
    "import os,sys;sys.path.insert(0,os.environ.pop('LICHTSAAL_YT_DLP_PACKAGES'));import yt_dlp;yt_dlp.main()";
pub const SYSTEM_PYTHON: &str = "/usr/bin/python3";

/// The yt-dlp invocation for a program, with any verified update applied.
fn yt_dlp_command(path: &str, update: Option<&YtDlpUpdate>) -> std::process::Command {
    let program = Path::new(path);
    match update {
        Some(YtDlpUpdate::Executable(exe)) if program.ends_with("helpers/yt-dlp.exe") => {
            platform::background_command(&exe.to_string_lossy())
        }
        Some(YtDlpUpdate::Packages(packages))
            if cfg!(target_os = "linux") && (path == "yt-dlp" || program.ends_with("helpers/yt-dlp")) =>
        {
            let mut command = platform::background_command(SYSTEM_PYTHON);
            command.args(["-I", "-c", PYTHON_YT_DLP]).env("LICHTSAAL_YT_DLP_PACKAGES", packages);
            command
        }
        Some(YtDlpUpdate::Packages(packages)) if program.ends_with("Contents/Helpers/yt-dlp") => {
            let mut command = platform::background_command(path);
            command.env("LICHTSAAL_YT_DLP_PACKAGES", packages);
            command
        }
        _ => {
            let mut command = platform::background_command(path);
            // Never inherit a package override from whoever started the app.
            command.env_remove("LICHTSAAL_YT_DLP_PACKAGES");
            command
        }
    }
}

/// Configure only our bundles. Explicit integrations keep their own
/// arguments and the Mac launcher already isolates yt-dlp from user config.
pub fn media_command(path: &str) -> tokio::process::Command {
    let update = YT_DLP_UPDATE.read().unwrap_or_else(|e| e.into_inner()).clone();
    let mut command = tokio::process::Command::from(yt_dlp_command(path, update.as_ref()));
    let program = Path::new(path);
    // An updated executable still uses the bundled FFmpeg and Deno.
    if (program.ends_with("helpers/yt-dlp.exe") || program.ends_with("helpers/yt-dlp")) && let Some(dir) = program.parent() {
        command.args(["--ignore-config", "--no-plugin-dirs", "--ffmpeg-location"])
            .arg(dir)
            .arg("--js-runtimes")
            .arg(format!("deno:{}", dir.join("deno").with_extension(program.extension().unwrap_or_default()).display()));
    }
    command
}

#[test]
fn portable_tools_and_runtime_follow_the_executable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Lichtsaal tools");
    let helpers = root.join("helpers");
    std::fs::create_dir_all(&helpers).unwrap();
    let tool = helpers.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&tool, b"").unwrap();
    let exe = root.join("Lichtsaal.exe");
    assert_eq!(Path::new(&resolve_tool(None, Some(&exe), "ffmpeg")), tool);
    assert_eq!(resolve_tool(Some("override".into()), Some(&exe), "ffmpeg"), "override");
    let yt = helpers.join("yt-dlp.exe");
    let command = media_command(yt.to_str().unwrap());
    assert!(command.as_std().get_args().any(|arg| arg.to_string_lossy() == format!("deno:{}", helpers.join("deno.exe").display())));
    let command = media_command(helpers.join("yt-dlp").to_str().unwrap());
    assert!(command.as_std().get_args().any(|arg| arg.to_string_lossy() == format!("deno:{}", helpers.join("deno").display())));
}

#[test]
fn verified_yt_dlp_updates_replace_only_the_shipped_copy() {
    let env = |command: &std::process::Command| {
        command.get_envs().find(|(key, _)| *key == "LICHTSAAL_YT_DLP_PACKAGES").map(|(_, value)| value.map(|v| v.to_owned()))
    };
    let mac = "/Applications/Lichtsaal.app/Contents/Helpers/yt-dlp";
    let packages = YtDlpUpdate::Packages("/data/yt-dlp/2026.12.12".into());
    let command = yt_dlp_command(mac, Some(&packages));
    assert_eq!(command.get_program(), mac);
    assert_eq!(env(&command), Some(Some("/data/yt-dlp/2026.12.12".into())));
    assert_eq!(env(&yt_dlp_command(mac, None)), Some(None));
    // Explicit tools are never replaced.
    let custom = yt_dlp_command("/opt/yt-dlp", Some(&packages));
    assert_eq!(custom.get_program(), "/opt/yt-dlp");
    assert_eq!(env(&custom), Some(None));

    let linux = yt_dlp_command("yt-dlp", Some(&packages));
    if cfg!(target_os = "linux") {
        assert_eq!(linux.get_program(), SYSTEM_PYTHON);
        assert_eq!(linux.get_args().nth(2).unwrap(), PYTHON_YT_DLP);
        let image = yt_dlp_command("/tmp/.mount_Lichts/usr/lib/lichtsaal/helpers/yt-dlp", Some(&packages));
        assert_eq!(image.get_program(), SYSTEM_PYTHON);
    } else {
        assert_eq!(linux.get_program(), "yt-dlp");
    }

    let exe = YtDlpUpdate::Executable("/data/yt-dlp/2026.12.12/yt-dlp.exe".into());
    let windows = yt_dlp_command("C:/Lichtsaal/helpers/yt-dlp.exe", Some(&exe));
    assert_eq!(windows.get_program(), "/data/yt-dlp/2026.12.12/yt-dlp.exe");
    assert_eq!(yt_dlp_command(mac, Some(&exe)).get_program(), mac);
}
