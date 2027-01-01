//! The whole backend in one process: remote gateway, YouTube session, media
//! requests, the tunnel-only downloader and the web UI.

pub mod access;
mod engine;
mod preferences;
pub mod network;
mod folders;
pub mod mcp;
pub use folders::FolderEdit;
use folders::LibrarySettings;
pub mod pairing;
pub mod screen;
pub mod vpn;
pub mod yt_dlp_updates;

use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::Router;
use gateway::{EpisodeMetadata, Gateway, GatewayConfig, LocalConfig, MetadataSource, Player, TitleMetadata, VideoOutput};
use media::{AvailabilityQuery, LibraryPlayer, Media, MediaConfig, VpnGate, app::MediaType};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::watch};
use tower_http::services::{ServeDir, ServeFile};
use vpn::VpnManager;
use ytsession::{YtSession, YtSessionConfig};

#[derive(Clone)]
pub struct Config {
    /// Settings, databases and the VPN credentials.
    pub data_dir: PathBuf,
    /// Holds `torrents/` and `library/`; both must share one filesystem.
    pub media_root: PathBuf,
    pub bind: IpAddr,
    pub port: u16,
    /// Built web UI (`dist/`); `None` serves the API only.
    pub ui_dir: Option<PathBuf>,
    /// The screen of the built-in player. `None` when running without the app window.
    pub output: Option<Arc<dyn VideoOutput>>,
}

// Keep persisted paths valid on upgrade. Media imports, in particular, can
// contain absolute paths, so never move or merge these directories implicitly.
fn default_dir(base: &Path, previous_name: &str) -> PathBuf {
    let current = base.join("Lichtsaal");
    let previous = base.join(previous_name);
    if !current.exists() && previous.is_dir() { previous } else { current }
}

fn configured_path(key: &str) -> Option<PathBuf> {
    ["LICHTSAAL", "KODIYT"].into_iter()
        .filter_map(|prefix| std::env::var_os(format!("{prefix}_{key}")))
        .find(|value| !value.is_empty())
        .map(PathBuf::from)
}

// Finder and absolute-path launches can start in the user's home directory.
// Prefer the bundle or Cargo workspace that owns the executable over the cwd.
fn remote_ui(exe: Option<&Path>, cwd: &Path) -> Option<PathBuf> {
    let bin = exe.and_then(Path::parent);
    let bundled = bin.filter(|dir| dir.ends_with("Contents/MacOS"))
        .and_then(Path::parent).map(|dir| dir.join("Resources/ui"));
    let portable = bin.map(|dir| dir.join("ui"));
    // Both target/<profile> and target/<triple>/<profile> are valid Cargo layouts.
    let workspace = bin
        .and_then(|dir| dir.ancestors().skip(1).take(2).find(|p| p.ends_with("target")))
        .and_then(Path::parent)
        .map(|dir| dir.join("dist"));
    [bundled, portable, workspace, Some(cwd.join("dist"))].into_iter().flatten().find(|dir| dir.join("index.html").is_file())
}

// The remote's page and `version.json` must always be asked for again, or a
// phone keeps the old remote after an app update. Built assets carry a content
// hash in their name, so they can be kept forever.
fn remote_files(ui: &Path) -> Router {
    async fn cache_policy(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
        let immutable = req.uri().path().starts_with("/assets/");
        let mut response = next.run(req).await;
        if response.status().is_success() || response.status() == axum::http::StatusCode::NOT_MODIFIED {
            let policy = if immutable { "public, max-age=31536000, immutable" } else { "no-cache" };
            response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static(policy));
        }
        response
    }
    Router::new()
        .fallback_service(ServeDir::new(ui).fallback(ServeFile::new(ui.join("index.html"))))
        .layer(axum::middleware::from_fn(cache_policy))
}

#[cfg(test)]
#[tokio::test]
async fn remote_page_is_revalidated_and_assets_are_kept() -> Result<()> {
    use tower::ServiceExt;
    let temp = tempfile::tempdir()?;
    let ui = temp.path();
    std::fs::create_dir_all(ui.join("assets"))?;
    std::fs::write(ui.join("index.html"), "Lichtsaal")?;
    std::fs::write(ui.join("version.json"), r#"{"build":"a"}"#)?;
    std::fs::write(ui.join("assets/index-abc.js"), "")?;
    let cache = |path: &'static str| {
        let files = remote_files(ui);
        async move {
            let request = axum::http::Request::get(path).body(axum::body::Body::empty())?;
            let response = files.oneshot(request).await?;
            anyhow::Ok(response.headers().get(axum::http::header::CACHE_CONTROL).map(|v| v.to_str().unwrap().to_owned()))
        }
    };
    assert_eq!(cache("/").await?.as_deref(), Some("no-cache"));
    assert_eq!(cache("/version.json").await?.as_deref(), Some("no-cache"));
    // Remote routes fall back to the page, which must be revalidated too.
    assert_eq!(cache("/library/movies").await?.as_deref(), Some("no-cache"));
    assert_eq!(cache("/assets/index-abc.js").await?.as_deref(), Some("public, max-age=31536000, immutable"));
    Ok(())
}

#[cfg(test)]
#[test]
fn remote_ui_follows_the_executable_when_launched_from_finder() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let cwd = root.join("home");
    let workspace = root.join("Lichtsaal/dist");
    let bundle = root.join("Lichtsaal/target/release/Lichtsaal.app/Contents");
    let bundled = bundle.join("Resources/ui");
    let exe = bundle.join("MacOS/Lichtsaal");
    let release = root.join("Lichtsaal/target/release/Lichtsaal");
    assert_eq!(remote_ui(Some(&release), &cwd), None);
    for dir in [&workspace, &bundled, &cwd.join("dist")] {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("index.html"), "Lichtsaal")?;
    }
    assert_eq!(remote_ui(Some(&exe), &cwd), Some(bundled));
    assert_eq!(remote_ui(Some(&release), &cwd), Some(workspace.clone()));
    assert_eq!(remote_ui(Some(&root.join("Lichtsaal/target/aarch64-apple-darwin/debug/Lichtsaal")), &cwd), Some(workspace));
    assert_eq!(remote_ui(None, &cwd), Some(cwd.join("dist")));
    let portable = root.join("Windows build/ui");
    std::fs::create_dir_all(&portable)?;
    std::fs::write(portable.join("index.html"), "Lichtsaal")?;
    assert_eq!(remote_ui(Some(&root.join("Windows build/Lichtsaal.exe")), &cwd), Some(portable));
    Ok(())
}

impl Config {
    /// Works with no configuration at all; every value has an environment override.
    pub fn from_env() -> Result<Self> {
        let data_dir = configured_path("DATA_DIR")
            .or_else(|| platform::data_base().map(|base| default_dir(&base, "KodiYT-Remote")))
            .context("Set LICHTSAAL_DATA_DIR to a writable data directory")?;
        let media_root = configured_path("MEDIA_ROOT")
            .or_else(|| platform::video_base().map(|base| default_dir(&base, "KodiYT")))
            .context("Set LICHTSAAL_MEDIA_ROOT to a media directory")?;
        let ui_dir = configured_path("UI_DIR").or_else(|| remote_ui(std::env::current_exe().ok().as_deref(), Path::new(".")));
        Ok(Self {
            data_dir,
            media_root,
            bind: std::env::var("HOST").ok().and_then(|host| host.parse().ok()).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
            port: std::env::var("PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(8095),
            ui_dir,
            output: None,
        })
    }
}

#[cfg(test)]
#[test]
fn fresh_installs_and_upgrades_select_the_expected_directories() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let current = base.join("Lichtsaal");
    let previous = base.join("previous");
    assert_eq!(default_dir(base, "previous"), current);
    std::fs::create_dir(&previous).unwrap();
    assert_eq!(default_dir(base, "previous"), previous);
    std::fs::create_dir(&current).unwrap();
    assert_eq!(default_dir(base, "previous"), current);
    assert!(previous.is_dir());
}

struct Gate(VpnManager);

impl VpnGate for Gate {
    fn net(&self) -> Option<vpnnet::SharedNet> {
        self.0.net()
    }
    fn closed_reason(&self) -> String {
        self.0.closed_reason()
    }
    fn changed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.0.changed())
    }
}

/// Lets the media core ask whichever player is active about its library.
struct Library(Arc<dyn Player>);

#[async_trait]
impl LibraryPlayer for Library {
    async fn scan_library(&self) -> Result<()> {
        self.0.scan_library().await
    }

    async fn availability(&self, items: &[AvailabilityQuery]) -> Result<Vec<bool>> {
        let mut found = Vec::with_capacity(items.len());
        for item in items {
            // Without any id the player can still match by file path.
            let (source, id) = match (&item.tmdb_id, &item.imdb_id) {
                (Some(id), _) => ("tmdb", id.clone()),
                (None, Some(id)) => ("imdb", id.clone()),
                (None, None) => ("tmdb", "unknown".into()),
            };
            let task = json!({
                "media": { "source": source, "type": item.media_type.as_str(), "id": id },
                "scope": item.scope,
                "relativePaths": item.relative_paths,
            });
            found.push(self.0.availability(&task).await?.available);
        }
        Ok(found)
    }
}

/// Titles, artwork and episode names for the built-in library, from the catalog.
struct CatalogMetadata(media::app::Service);

// Never pick between remakes, ambiguous names or truncated search results.
fn exact_title<'a>(title: &str, year: i64, results: impl ExactSizeIterator<Item=(&'a str,i32)>) -> Option<usize> {
    if results.len() >= 20 { return None; }
    let title = title.trim().to_lowercase();
    let mut exact = results.enumerate().filter(|(_, (name,y))| i64::from(*y)==year && name.trim().to_lowercase()==title);
    let index = exact.next()?.0;
    exact.next().is_none().then_some(index)
}

#[test]
fn ambiguous_names_never_match() {
    let choose = |items: &[(&str,i32)]| exact_title("Film", 1999, items.iter().copied());
    assert_eq!(choose(&[("Film",1980),("FILM",1999)]),Some(1));
    assert_eq!(choose(&[("Film",1999),("Film",1999)]),None);
    assert_eq!(choose(&[("Film",2000)]),None);
    assert_eq!(choose(&[("Film",1999);20]),None);
}

#[async_trait]
impl MetadataSource for CatalogMetadata {
    async fn identify(&self, kind: &str, title: &str, year: i64) -> Option<TitleMetadata> {
        let media_type = if kind == "tv" { MediaType::Tv } else { MediaType::Movie };
        let results = self.0.search_catalog(title,media_type,20).await.ok()?;
        let target = &results.get(exact_title(title, year, results.iter().map(|r| (r.title.as_str(), r.year)))?)?.media;
        match target.source.as_str() {
            "tmdb" => self.lookup(kind,Some(&target.id),None).await,
            "imdb" => self.lookup(kind,None,Some(&target.id)).await,
            _ => None,
        }
    }

    async fn lookup(&self, kind: &str, tmdb_id: Option<&str>, imdb_id: Option<&str>) -> Option<TitleMetadata> {
        let media_type = if kind == "tv" { MediaType::Tv } else { MediaType::Movie };
        // The catalog routes by id shape, so either kind of id works.
        for id in [tmdb_id, imdb_id].into_iter().flatten() {
            if let Ok(details) = self.0.catalog_details(media_type, id).await {
                let known = |namespace: &str| details.external_ids.get(namespace).filter(|value| !value.is_empty()).cloned();
                return Some(TitleMetadata {
                    original_language: details.original_language,
                    title: details.title,
                    year: (details.year > 0).then_some(i64::from(details.year)),
                    overview: details.overview,
                    poster_url: details.poster_url,
                    backdrop_url: details.backdrop_url,
                    tmdb_id: known("tmdb").or_else(|| tmdb_id.map(str::to_string)),
                    imdb_id: known("imdb").or_else(|| imdb_id.map(str::to_string)),
                });
            }
        }
        None
    }

    async fn season(&self, tmdb_id: Option<&str>, imdb_id: Option<&str>, season: i64) -> Vec<EpisodeMetadata> {
        let Ok(season) = i32::try_from(season) else { return Vec::new() };
        for id in [tmdb_id, imdb_id].into_iter().flatten() {
            if let Ok(details) = self.0.catalog_season(id, season).await {
                return details
                    .episodes
                    .into_iter()
                    .map(|episode| EpisodeMetadata {
                        episode: i64::from(episode.number),
                        title: episode.name,
                        overview: episode.overview,
                        still_url: episode.still_url,
                    })
                    .collect();
            }
        }
        Vec::new()
    }
}

/// Plays films that are still downloading on whichever player is active.
struct Screen {
    gateway: Gateway,
    /// How the player on this machine reaches this server.
    base_url: String,
}

#[async_trait]
impl media::ScreenPlayer for Screen {
    fn stream_url(&self, token: &str) -> String {
        format!("{}{}/{token}", self.base_url, media::http::STREAM_PREFIX)
    }

    async fn play(&self, source: &str, title: &str) -> Result<()> {
        self.gateway.play_source(source, title).await
    }
}

struct CatalogLibrary(Gateway);

#[async_trait]
impl media::CatalogLibrary for CatalogLibrary {
    async fn annotate(&self, payload: Value) -> Value {
        self.0.enrich_catalog_availability(payload).await
    }

    async fn checked_availability(&self, mut payload: Value) -> media::AppResult<Value> {
        self.0.player().enrich_catalog(&mut payload).await
            .map_err(|_| media::AppError::invalid("Library unavailable"))?;
        Ok(payload)
    }
}

/// Owned only by the native UI. Dispatch directly to the same handlers as the
/// remote without creating a device, exporting a credential or opening a socket.
#[derive(Clone)]
pub struct DesktopApi {
    library: Arc<LibrarySettings>,
    routes: Router,
    pairing: pairing::Pairing,
    access: access::Access,
    yt_dlp: Option<yt_dlp_updates::YtDlpUpdates>,
}

impl DesktopApi {
    /// `None` when yt-dlp comes from `YT_DLP_BIN` or an unsupported install.
    pub fn yt_dlp_updates(&self) -> Option<yt_dlp_updates::YtDlpUpdates> {
        self.yt_dlp.clone()
    }

    pub async fn forget_all(&self) -> Result<()> {
        self.pairing.forget_all().await
    }

    pub async fn request(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        dispatch(&self.routes, method, path, body).await
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.request("GET", path, Value::Null).await
    }
}

/// Calls a route in-process, as the remote would over HTTP.
pub(crate) async fn dispatch(routes: &Router, method: &str, path: &str, body: Value) -> Result<Value> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;
    anyhow::ensure!(path.starts_with("/api/"), "Invalid route");
    let body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(serde_json::to_vec(&body)?)
    };
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(body)?;
    let response = routes.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 32 * 1024 * 1024).await?;
    if bytes.is_empty() && status.is_success() {
        return Ok(Value::Null);
    }
    let data: Value = serde_json::from_slice(&bytes).context("Invalid response from the media service")?;
    if !status.is_success() {
        let message = data["error"]["message"]
            .as_str()
            .or(data["error"].as_str())
            .or(data["message"].as_str());
        anyhow::bail!("{}", message.unwrap_or(status.canonical_reason().unwrap_or("Request failed")));
    }
    Ok(data)
}

pub struct Server {
    pub media_root: PathBuf,
    pub desktop: Option<DesktopApi>,
    pub addr: SocketAddr,
    pub pairing: pairing::Pairing,
    pub vpn: VpnManager,
    pub access: access::Access,
    _instance: std::fs::File,
    media: Media,
    gateway: Gateway,
    stop: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Server {
    pub fn playback_gateway(&self) -> Gateway {
        self.gateway.clone()
    }
    pub fn artwork_player(&self) -> Arc<dyn Player> {
        self.gateway.player()
    }

    pub async fn start(mut config: Config) -> Result<Self> {
        platform::private_dir(&config.data_dir).context("Create private data directory")?;
        // A fallback port must never start a second writer on the same library.
        // Windows cannot lock an append-only handle.
        let instance = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false)
            .open(config.data_dir.join("instance.lock"))?;
        instance.try_lock().context("Lichtsaal is already running with this data folder. Quit it before opening another copy.")?;
        let listener = match TcpListener::bind((config.bind, config.port)).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && config.output.is_some()
                && config.port == 8095 && std::env::var_os("PORT").is_none() => TcpListener::bind((config.bind, 0)).await?,
            result => result.with_context(|| format!("could not listen on port {}", config.port))?,
        };
        let addr = listener.local_addr()?;
        // Only the native window can switch other devices off, together with TV mode.
        let access = access::Access::new(
            addr,
            config.output.is_none() || preferences::remote_access(&config.data_dir),
            config.output.is_some(),
        );
        let internal = match addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let (stop, stopped) = watch::channel(false);
        let until_stopped = move || {
            let mut stopped = stopped.clone();
            async move {
                let _ = stopped.wait_for(|stop| *stop).await;
            }
        };

        folders::resolve_storage(&mut config).await?;
        let mut media_config = MediaConfig::defaults(config.data_dir.clone(), config.media_root.clone());
        preferences::configure(&config.data_dir, &mut media_config);
        let gateway = Gateway::new(GatewayConfig {
            data_dir: config.data_dir.clone(),
            yt_sync_base_url: String::new(),
            public_base_url: format!("http://{}", SocketAddr::new(internal, addr.port())),
            local: Some(LocalConfig {
                library_dir: media_config.library_dir.clone(),
                movies_folder: media_config.movies_folder.clone(),
                series_folder: media_config.series_folder.clone(),
                output: config.output.clone(),
                metadata: None,
            }),
        })
        .await?;
        if config.output.is_some() { gateway.desktop_defaults(&preferences::language()); }
        // Created after the gateway so the session store finds the installation secret.
        let youtube = YtSession::new(YtSessionConfig::from_env(config.data_dir.clone())).await?;
        if let Some(header) = youtube.cookie_header() {
            gateway::use_stored_account_for_lookups(&config.data_dir, &header);
        }

        gateway.attach_session(youtube)?;
        let vpn = VpnManager::start(config.data_dir.clone())?;
        let media = Media::start(
            media_config,
            Arc::new(Gate(vpn.clone())),
            Arc::new(engine::EngineFactory),
            Arc::new(Library(gateway.player())),
        )
        .await?;
        media.watcher().set_screen(Arc::new(Screen { gateway: gateway.clone(), base_url: format!("http://{}", SocketAddr::new(internal, addr.port())) }));
        gateway.set_metadata_source(Arc::new(CatalogMetadata(media.service().clone())));

        let library = Arc::new(CatalogLibrary(gateway.clone()));
        media.start_release_monitor(library.clone()).await;
        let media_routes = media.router_with_library(Some(library));
        let mut pairing = pairing::Pairing::new(config.data_dir.join("devices.json"))?;
        pairing.native_settings = config.output.is_some();
        let mut routes = Router::new().merge(media_routes).merge(vpn.router()).merge(gateway.router());
        // Assistants on this computer connect with no setup: `Lichtsaal mcp`
        // reads where to find this process, and the token that proves it may.
        let token = pairing.local_agent(&config.data_dir.join("agent-token"))?;
        mcp::announce(&config.data_dir, SocketAddr::new(internal, addr.port()), &token)?;
        let assistant = mcp::router(mcp::Mcp::new(routes.clone(), config.output.as_ref().map(|_| pairing.screen.clone())).await, access.clone());
        let yt_dlp = config.output.as_ref().and_then(|_| yt_dlp_updates::YtDlpUpdates::new(&config.data_dir));
        // Never mount the desktop handle on a listener. All incoming requests
        // still pass through pairing.protect below.
        let desktop = config.output.as_ref().map(|_| DesktopApi {
            library: Arc::new(LibrarySettings {
                data: config.data_dir.clone(),
                managed: config.media_root.clone(),
                local: gateway.local_player().expect("configured local player"),
                store: media.service().store().clone(),
                edit: tokio::sync::Mutex::new(()),
            }),
            routes: routes.clone(),
            pairing: pairing.clone(),
            access: access.clone(),
            yt_dlp: yt_dlp.clone(),
        });
        routes = routes.merge(assistant);
        if config.output.is_some() {
            routes = routes.merge(screen::router(pairing.clone()));
        }
        let mut app = pairing.protect(routes);
        if let Some(ui) = &config.ui_dir {
            app = app.fallback_service(remote_files(ui));
        }

        let gate = access.listener(listener);
        let mut tasks = vec![
            tokio::spawn({
                let wait = until_stopped();
                async move {
                    let _ = axum::serve(gate, app).with_graceful_shutdown(wait).await;
                }
            }),
        ];
        if config.output.is_some() {
            tasks.push(tokio::spawn(pairing.screen.clone().run()));
        }
        if let Some(updates) = yt_dlp {
            tasks.push(tokio::spawn(updates.run()));
        }
        Ok(Self {
            _instance: instance,
            access,
            media_root: config.media_root,
            desktop,
            addr,
            pairing,
            vpn,
            media,
            gateway,
            stop,
            tasks,
        })
    }

    pub async fn shutdown(self) {
        self.access.shutdown();
        let _ = self.stop.send(true);
        if let Err(error) = self.gateway.flush().await {
            tracing::warn!(%error, "Could not save final playback state");
        }
        self.media.shutdown().await;
        self.gateway.shutdown();
        for task in self.tasks {
            task.abort();
        }
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use gateway::OutputState;
    use tower::ServiceExt;

    #[derive(Default)]
    pub(crate) struct Screen(parking_lot::Mutex<OutputState>);
    impl VideoOutput for Screen {
        fn play(&self, _: &str, _: Option<&str>, start: f64) -> Result<()> {
            let mut state = self.0.lock();
            state.active = true;
            state.position = start;
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            self.0.lock().active = false;
            Ok(())
        }
        fn set_paused(&self, paused: bool) -> Result<()> {
            self.0.lock().paused = paused;
            Ok(())
        }
        fn seek_to(&self, seconds: f64) -> Result<()> {
            self.0.lock().position = seconds;
            Ok(())
        }
        fn set_volume(&self, percent: f64) -> Result<()> {
            self.0.lock().volume = percent;
            Ok(())
        }
        fn state(&self) -> OutputState {
            self.0.lock().clone()
        }
    }

    #[tokio::test]
    async fn desktop_plays_and_administers_without_pairing_while_the_remote_stays_protected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let library = root.join("library");
        let folder = library.join("Movies/Example (2021)");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("Example (2021).mkv"), b"")?;
        let screen = Arc::new(Screen::default());
        let gateway = Gateway::new(GatewayConfig {
            data_dir: root.into(),
            yt_sync_base_url: String::new(),
            public_base_url: "http://127.0.0.1:8095".into(),
            local: Some(LocalConfig {
                library_dir: library,
                movies_folder: "Movies".into(),
                series_folder: "TV Shows".into(),
                output: Some(screen.clone()),
                metadata: None,
            }),
        })
        .await?;
        let pairing = pairing::Pairing::new(root.join("devices.json"))?;
        let api = DesktopApi {
            library: Arc::new(LibrarySettings {
                data: root.into(),
                managed: root.into(),
                local: gateway.local_player().unwrap(),
                store: media::store::Store::open(root.join("media.db")).await?,
                edit: tokio::sync::Mutex::new(()),
            }),
            routes: gateway.router(),
            pairing: pairing.clone(),
            access: access::Access::new(SocketAddr::from(([127, 0, 0, 1], 0)), true, false),
            yt_dlp: None,
        };
        let remote = pairing.protect(api.routes.clone());
        let quality = "/api/settings/quality";
        let change = json!({"maxHeight":1440});
        api.request("PUT", quality, change.clone()).await?;
        assert_eq!(api.get("/api/player/options").await?["maxHeight"], 1440);
        assert!(api.request("PUT", quality, json!({"maxHeight":13})).await.is_err());
        let movies = api.get("/api/kodi/library/movies").await?;
        let item = &movies["items"][0];
        assert_eq!(item["title"], "Example");
        api.request("POST", "/api/kodi/play", json!({"id":item["id"],"type":item["type"]}))
            .await?;
        assert!(screen.state().active);
        api.request("POST", "/api/kodi/input", json!({"action":"stop"})).await?;
        assert!(!screen.state().active);
        assert!(!root.join("devices.json").exists());
        let modify = |cookie: &str| {
            remote.clone().oneshot(
                Request::put(quality)
                    .header(header::COOKIE, cookie)
                    .body(Body::from(change.to_string()))
                    .unwrap(),
            )
        };
        assert_eq!(modify("").await?.status(), StatusCode::UNAUTHORIZED);
        let login = Request::post("/api/pair")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"code":pairing.remote}).to_string()))?;
        let response = remote.clone().oneshot(login).await?;
        let cookie = response.headers()[header::SET_COOKIE].to_str()?;
        assert_eq!(modify(cookie).await?.status(), StatusCode::FORBIDDEN);
        let source = tempfile::tempdir()?;
        let source_path = source.path().canonicalize()?;
        std::fs::write(source_path.join("Second Movie.mp4"), b"video")?;
        api.edit_folder(FolderEdit::Add(gateway::FolderKind::Movies, source_path.clone())).await?;
        assert_eq!(api.library_settings().await?["sources"][0]["path"], json!(source_path));
        let admin = remote
            .clone()
            .oneshot(
                Request::post("/api/pair")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"code":pairing.admin}).to_string()))?,
            )
            .await?;
        let admin_cookie = admin.headers()[header::SET_COOKIE].to_str()?;
        for (method, path) in [("POST", "/api/kodi/scan"), ("GET", "/api/settings/library")] {
            for (token, expected) in [
                (cookie, StatusCode::FORBIDDEN),
                (admin_cookie, if method == "POST" { StatusCode::ACCEPTED } else { StatusCode::OK }),
            ] {
                let request =
                    Request::builder().method(method).uri(path).header(header::COOKIE, token).body(Body::empty())?;
                let response = remote.clone().oneshot(request).await?;
                assert_eq!(response.status(), expected);
                let bytes = axum::body::to_bytes(response.into_body(), 4096).await?;
                assert!(!String::from_utf8_lossy(&bytes).contains(source_path.to_str().unwrap()));
            }
        }
        let request = Request::put("/api/settings/library")
            .header(header::COOKIE, admin_cookie)
            .body(Body::from(json!({"path":root}).to_string()))?;
        assert_eq!(remote.clone().oneshot(request).await?.status(), StatusCode::NOT_FOUND);
        api.edit_folder(FolderEdit::Remove(source_path.clone())).await?;
        assert!(source_path.join("Second Movie.mp4").exists());
        api.forget_all().await?;
        assert_eq!(modify(cookie).await?.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(api.get("/api/player/options").await?["maxHeight"], 1440);
        gateway.shutdown();
        Ok(())
    }
}
