//! The whole backend in one process: remote gateway, YouTube session, media
//! requests, the tunnel-only downloader and the web UI.

mod engine;
pub mod pairing;
pub mod screen;
pub mod vpn;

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
    let bundled = bin.and_then(Path::parent).map(|dir| dir.join("Resources/ui"));
    // Both target/<profile> and target/<triple>/<profile> are valid Cargo layouts.
    let workspace = bin
        .and_then(|dir| dir.ancestors().skip(1).take(2).find(|p| p.ends_with("target")))
        .and_then(Path::parent)
        .map(|dir| dir.join("dist"));
    [bundled, workspace, Some(cwd.join("dist"))].into_iter().flatten().find(|dir| dir.join("index.html").is_file())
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
    Ok(())
}

impl Config {
    /// Works with no configuration at all; every value has an environment override.
    pub fn from_env() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let ui_dir = configured_path("UI_DIR").or_else(|| remote_ui(std::env::current_exe().ok().as_deref(), Path::new(".")));
        Ok(Self {
            data_dir: configured_path("DATA_DIR").unwrap_or_else(|| default_dir(&home.join("Library/Application Support"), "KodiYT-Remote")),
            media_root: configured_path("MEDIA_ROOT").unwrap_or_else(|| default_dir(&home.join("Movies"), "KodiYT")),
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

fn private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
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

#[async_trait]
impl MetadataSource for CatalogMetadata {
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

struct CatalogLibrary(Gateway);

#[async_trait]
impl media::CatalogLibrary for CatalogLibrary {
    async fn annotate(&self, payload: Value) -> Value {
        self.0.enrich_catalog_availability(payload).await
    }
}

pub struct Server {
    pub addr: SocketAddr,
    pub pairing: pairing::Pairing,
    pub vpn: VpnManager,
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

    pub async fn start(config: Config) -> Result<Self> {
        private_dir(&config.data_dir)?;
        std::fs::create_dir_all(&config.media_root).with_context(|| format!("create {}", config.media_root.display()))?;
        let listener = TcpListener::bind((config.bind, config.port))
            .await
            .with_context(|| format!("port {} is already in use", config.port))?;
        let addr = listener.local_addr()?;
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

        let media_config = MediaConfig::defaults(config.data_dir.clone(), config.media_root.clone());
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
        gateway.set_metadata_source(Arc::new(CatalogMetadata(media.service().clone())));

        let media_routes = media.router_with_library(Some(Arc::new(CatalogLibrary(gateway.clone()))));
        let pairing = pairing::Pairing::new(config.data_dir.join("devices.json"))?;
        let mut routes = Router::new().merge(media_routes).merge(vpn.router()).merge(gateway.router());
        if config.output.is_some() {
            routes = routes.merge(screen::router(pairing.clone()));
        }
        let mut app = pairing.protect(routes);
        if let Some(ui) = &config.ui_dir {
            app = app.fallback_service(ServeDir::new(ui).fallback(ServeFile::new(ui.join("index.html"))));
        }

        let mut tasks = vec![
            tokio::spawn({
                let wait = until_stopped();
                async move {
                    let _ = axum::serve(listener, app).with_graceful_shutdown(wait).await;
                }
            }),
        ];
        if config.output.is_some() {
            tasks.push(tokio::spawn(pairing.screen.clone().run()));
        }
        Ok(Self { addr, pairing, vpn, media, gateway, stop, tasks })
    }

    pub async fn shutdown(self) {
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
