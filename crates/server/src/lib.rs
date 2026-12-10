//! The whole backend in one process: remote gateway, YouTube session, media
//! requests, the tunnel-only downloader and the web UI.

mod engine;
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
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{Method, header},
    middleware::{self, Next},
    response::Response,
};
use gateway::{Gateway, GatewayConfig, Player};
use media::{AvailabilityQuery, LibraryPlayer, Media, MediaConfig, VpnGate};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::watch};
use tower_http::services::{ServeDir, ServeFile};
use vpn::VpnManager;
use ytsession::{YtSession, YtSessionConfig};

#[derive(Debug, Clone)]
pub struct Config {
    /// Settings, databases and the VPN credentials.
    pub data_dir: PathBuf,
    /// Holds `torrents/` and `library/`; both must share one filesystem.
    pub media_root: PathBuf,
    pub bind: IpAddr,
    pub port: u16,
    /// Built web UI (`dist/`); `None` serves the API only.
    pub ui_dir: Option<PathBuf>,
}

impl Config {
    /// Works with no configuration at all; every value has an environment override.
    pub fn from_env() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let path = |name: &str, default: PathBuf| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from).unwrap_or(default);
        let ui_dir = std::env::var_os("KODIYT_UI_DIR").map(PathBuf::from).or_else(|| {
            let beside_app = std::env::current_exe().ok()?.parent()?.join("../Resources/ui");
            [beside_app, PathBuf::from("dist")].into_iter().find(|dir| dir.join("index.html").is_file())
        });
        Ok(Self {
            data_dir: path("KODIYT_DATA_DIR", home.join("Library/Application Support/KodiYT-Remote")),
            media_root: path("KODIYT_MEDIA_ROOT", home.join("Movies/KodiYT")),
            bind: std::env::var("HOST").ok().and_then(|host| host.parse().ok()).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
            port: std::env::var("PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(8095),
            ui_dir,
        })
    }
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
            // Without a TMDB id the player can still match by file path.
            let id = item.tmdb_id.clone().or_else(|| item.imdb_id.clone()).unwrap_or_else(|| "unknown".into());
            let task = json!({
                "media": { "source": "tmdb", "type": item.media_type.as_str(), "id": id },
                "scope": item.scope,
                "relativePaths": item.relative_paths,
            });
            found.push(self.0.availability(&task).await?.available);
        }
        Ok(found)
    }
}

/// Adds `inLibrary` flags to catalog answers, as the old media proxy did.
async fn mark_library_items(State(gateway): State<Gateway>, request: Request, next: Next) -> Response {
    let catalog = request.method() == Method::GET && request.uri().path().starts_with("/api/media/v1/catalog/");
    let response = next.run(request).await;
    if !catalog || !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, 8 << 20).await else {
        return Response::from_parts(parts, Body::empty());
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let enriched = gateway.enrich_catalog_availability(payload).await;
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(enriched.to_string()))
}

pub struct Server {
    pub addr: SocketAddr,
    pub vpn: VpnManager,
    media: Media,
    gateway: Gateway,
    stop: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Server {
    pub async fn start(config: Config) -> Result<Self> {
        private_dir(&config.data_dir)?;
        std::fs::create_dir_all(&config.media_root).with_context(|| format!("create {}", config.media_root.display()))?;
        let (stop, stopped) = watch::channel(false);
        let until_stopped = move || {
            let mut stopped = stopped.clone();
            async move {
                let _ = stopped.wait_for(|stop| *stop).await;
            }
        };

        // The YouTube session service is only for this process: loopback, random port.
        let yt_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let yt_addr = yt_listener.local_addr()?;

        let gateway = Gateway::new(GatewayConfig {
            data_dir: config.data_dir.clone(),
            yt_sync_base_url: format!("http://{yt_addr}"),
            public_base_url: format!("http://127.0.0.1:{}", config.port),
        })
        .await?;
        // Created after the gateway so the session store finds the installation secret.
        let youtube = YtSession::new(YtSessionConfig::from_env(config.data_dir.clone())).await?;

        let vpn = VpnManager::start(config.data_dir.clone())?;
        let media = Media::start(
            MediaConfig::defaults(config.data_dir.clone(), config.media_root.clone()),
            Arc::new(Gate(vpn.clone())),
            Arc::new(engine::EngineFactory),
            Arc::new(Library(gateway.player())),
        )
        .await?;

        let media_routes = media.router().layer(middleware::from_fn_with_state(gateway.clone(), mark_library_items));
        let mut app = Router::new().merge(media_routes).merge(vpn.router()).merge(gateway.router());
        if let Some(ui) = &config.ui_dir {
            app = app.fallback_service(ServeDir::new(ui).fallback(ServeFile::new(ui.join("index.html"))));
        }

        let listener = TcpListener::bind((config.bind, config.port))
            .await
            .with_context(|| format!("port {} is already in use", config.port))?;
        let addr = listener.local_addr()?;
        let tasks = vec![
            tokio::spawn({
                let wait = until_stopped();
                async move {
                    let _ = axum::serve(yt_listener, youtube.router()).with_graceful_shutdown(wait).await;
                }
            }),
            tokio::spawn({
                let wait = until_stopped();
                async move {
                    let _ = axum::serve(listener, app).with_graceful_shutdown(wait).await;
                }
            }),
        ];
        Ok(Self { addr, vpn, media, gateway, stop, tasks })
    }

    pub async fn shutdown(self) {
        self.media.shutdown().await;
        self.gateway.shutdown();
        let _ = self.stop.send(true);
        for task in self.tasks {
            task.abort();
        }
    }
}
