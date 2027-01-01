//! Media request core: catalog browsing, release search, VPN-gated torrent
//! downloads, verified library import and library scans, behind one HTTP
//! router.
//!
//! The embedding binary supplies three things (see [`ports`] and
//! [`downloads::runtime`]): a [`VpnGate`] that is the only source of network
//! access for acquisition traffic, a [`RuntimeFactory`] for the BitTorrent
//! engine and a [`LibraryPlayer`]. While the gate hands out no network,
//! nothing download-related leaves this process: release searches are
//! refused, requests wait in `awaiting_vpn` and downloads are persisted as
//! `paused_vpn`.

pub mod app;
pub mod catalog;
pub mod downloads;
pub mod error;
pub mod events;
pub mod http;
pub mod importing;
pub mod jobs;
pub mod libraryscan;
pub mod ports;
pub mod releaseflow;
pub mod store;
#[cfg(test)]
pub(crate) mod testutil;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use tokio_util::sync::CancellationToken;

pub use downloads::runtime::{RuntimeFactory, RuntimeFile, RuntimeStats, RuntimeTorrent, TorrentRuntime};
pub use error::{AppError, AppResult};
pub use ports::{AvailabilityQuery, LibraryPlayer, ScreenPlayer, VpnGate};

use crate::{
    app::{JOB_TYPE_ACQUIRE_RELEASE, JOB_TYPE_AUTO_SELECT, Service},
    downloads::{AcquisitionHandler, AutoSelectHandler, DownloadsConfig, Supervisor, Watcher},
    jobs::JobHandler,
};

/// How often the gate is re-read even without a change notification.
const GATE_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct MediaConfig {
    /// Database (`media.db`) and its key file (`media.db.key`, mode 0600).
    pub data_dir: PathBuf,
    /// Torrent payload root; each torrent lives in `<torrent_dir>/<info hash>`.
    pub torrent_dir: PathBuf,
    /// Library root the player scans. Must be on the same filesystem as
    /// `torrent_dir`, because imports are hard links.
    pub library_dir: PathBuf,
    /// Folder below `library_dir` for movies (`"Movies"`).
    pub movies_folder: String,
    /// Folder below `library_dir` for shows (`"TV Shows"`).
    pub series_folder: String,
    /// Free space that must remain after a download (5 GiB); zero disables.
    pub min_free_bytes: u64,
    /// Seeding time after completion (24 h); zero seeds without limit.
    pub seed_duration: Duration,
    /// Fail a download that received no data for this long (20 min).
    pub stall_timeout: Duration,
    /// Name of the environment variable holding a TMDB API read access
    /// token. A token found there wins over the stored setting.
    pub tmdb_token_env: Option<String>,
    pub tmdb_language: String,
    pub indexer_search_timeout: Duration,
    pub indexer_fast_result_grace: Duration,
}

impl MediaConfig {
    /// The defaults of the original backend: torrents in
    /// `<media_root>/torrents`, the library in `<media_root>/library`.
    pub fn defaults(data_dir: PathBuf, media_root: PathBuf) -> Self {
        Self {
            data_dir,
            torrent_dir: media_root.join("torrents"),
            library_dir: media_root.join("library"),
            movies_folder: "Movies".to_string(),
            series_folder: "TV Shows".to_string(),
            min_free_bytes: 5 << 30,
            seed_duration: Duration::from_secs(24 * 60 * 60),
            stall_timeout: Duration::from_secs(20 * 60),
            tmdb_token_env: Some("TMDB_API_TOKEN".to_string()),
            tmdb_language: "en-US".to_string(),
            indexer_search_timeout: releaseflow::DEFAULT_SEARCH_TIMEOUT,
            indexer_fast_result_grace: releaseflow::DEFAULT_FAST_RESULT_GRACE,
        }
    }
}

/// Endpoints of the catalog metadata providers. Only needed to point the
/// catalogs at mirrors or test fixtures.
#[derive(Debug, Clone, Default)]
pub struct CatalogEndpoints {
    /// Base URL of the TMDB API (default `https://api.themoviedb.org/3`).
    pub tmdb_base_url: Option<String>,
    /// Base URL of TMDB images (default `https://image.tmdb.org/t/p/w500`).
    pub tmdb_image_url: Option<String>,
    /// Base URL of Cinemeta (default `https://v3-cinemeta.strem.io`).
    pub cinemeta_base_url: Option<String>,
}

struct MediaInner {
    service: Service,
    supervisor: Supervisor,
    watcher: Watcher,
    tmdb: Arc<catalog::tmdb::Provider>,
    catalog: Arc<catalog::ActiveCatalog>,
    cancel: CancellationToken,
    tasks: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

/// The running media core. Cheap to clone.
#[derive(Clone)]
pub struct Media {
    inner: Arc<MediaInner>,
}

fn absolute(path: &Path) -> anyhow::Result<PathBuf> {
    std::path::absolute(path).with_context(|| "resolve a configured directory")
}

#[async_trait::async_trait]
pub trait CatalogLibrary: Send + Sync {
    async fn annotate(&self, payload: serde_json::Value) -> serde_json::Value;

    /// A failed library lookup must not trigger an automatic download.
    async fn checked_availability(&self, payload: serde_json::Value) -> AppResult<serde_json::Value> {
        Ok(self.annotate(payload).await)
    }
}

impl Media {
    /// Opens the store, seeds the built-in indexers and starts the
    /// background workers (job runner, download supervisor, importer,
    /// library scanner, gate watcher).
    pub async fn start(
        config: MediaConfig,
        gate: Arc<dyn VpnGate>,
        runtime_factory: Arc<dyn RuntimeFactory>,
        player: Arc<dyn LibraryPlayer>,
    ) -> anyhow::Result<Self> {
        Self::start_with_endpoints(config, CatalogEndpoints::default(), gate, runtime_factory, player).await
    }

    /// [`start`](Self::start) with non-default catalog endpoints.
    pub async fn start_with_endpoints(
        config: MediaConfig,
        endpoints: CatalogEndpoints,
        gate: Arc<dyn VpnGate>,
        runtime_factory: Arc<dyn RuntimeFactory>,
        player: Arc<dyn LibraryPlayer>,
    ) -> anyhow::Result<Self> {
        let data_dir = absolute(&config.data_dir)?;
        platform::private_dir(&data_dir).context("create data directory")?;
        let store = store::Store::open(data_dir.join("media.db")).await.context("open media database")?;
        let bus = events::Bus::new();

        let environment_token = config.tmdb_token_env.as_deref().and_then(|name| std::env::var(name).ok()).unwrap_or_default();
        let mut tmdb = catalog::tmdb::Provider::new(store.clone(), &environment_token, &config.tmdb_language);
        if let Some(base_url) = &endpoints.tmdb_base_url {
            tmdb = tmdb.with_base_url(base_url);
        }
        if let Some(image_url) = &endpoints.tmdb_image_url {
            tmdb = tmdb.with_image_url(image_url);
        }
        let tmdb = Arc::new(tmdb);
        let cinemeta = Arc::new(catalog::cinemeta::Client::new(endpoints.cinemeta_base_url.as_deref().unwrap_or_default()));
        let active_catalog = Arc::new(catalog::ActiveCatalog::new(tmdb.clone(), cinemeta));

        let flow = releaseflow::ReleaseFlow::new(gate.clone())
            .with_search_timeout(config.indexer_search_timeout)
            .with_fast_result_grace(config.indexer_fast_result_grace);
        let service = Service::new(store, Some(active_catalog.clone()), Some(Arc::new(flow)), bus.clone());
        service.seed_builtin_indexers().await.context("seed built-in indexers")?;
        service.resume_automatic_downloads().await.context("resume automatic downloads")?;

        let mut downloads = DownloadsConfig::new(absolute(&config.torrent_dir)?);
        downloads.min_free_bytes = config.min_free_bytes;
        downloads.seed_duration = config.seed_duration;
        downloads.stall_timeout = config.stall_timeout;
        let supervisor = Supervisor::new(service.clone(), gate.clone(), runtime_factory, downloads)?;
        let importer = importing::Processor::new(service.clone(), &absolute(&config.library_dir)?, &config.movies_folder, &config.series_folder)?;
        let scanner = libraryscan::Processor::new(service.clone(), player);
        let acquisition: Arc<dyn JobHandler> = Arc::new(AcquisitionHandler::new(service.clone(), gate.clone(), supervisor.clone()));
        let auto_select: Arc<dyn JobHandler> = Arc::new(AutoSelectHandler::new(service.clone(), gate.clone()));
        let handlers = HashMap::from([(JOB_TYPE_ACQUIRE_RELEASE.to_string(), acquisition), (JOB_TYPE_AUTO_SELECT.to_string(), auto_select)]);
        let runner = jobs::Runner::new(service.store().clone(), bus, handlers);
        let watcher = Watcher::new(service.clone(), supervisor.clone(), gate.clone());

        let cancel = CancellationToken::new();
        let tasks = vec![
            tokio::spawn(watch_gate(gate, supervisor.clone(), service.clone(), cancel.clone())),
            tokio::spawn(runner.run(cancel.clone())),
            tokio::spawn(importer.run(cancel.clone())),
            tokio::spawn(scanner.run(cancel.clone())),
        ];
        Ok(Self { inner: Arc::new(MediaInner { service, supervisor, watcher, tmdb, catalog: active_catalog, cancel, tasks: tokio::sync::Mutex::new(tasks) }) })
    }

    /// `/healthz` and `/api/media/v1/...`.
    pub fn router(&self) -> axum::Router {
        self.router_with_library(None)
    }
    pub fn router_with_library(&self, library: Option<Arc<dyn CatalogLibrary>>) -> axum::Router {
        http::router(http::HttpState {
            library,
            service: self.inner.service.clone(),
            watch: Some(self.inner.watcher.clone()),
            tmdb: Some(self.inner.tmdb.clone()),
            catalog: Some(self.inner.catalog.clone()),
            shutdown: self.inner.cancel.clone(),
        })
    }

    /// "Play this film" sessions, for in-process callers such as the screen
    /// and the voice assistant. The same controls are on the HTTP router.
    pub fn watcher(&self) -> &Watcher {
        &self.inner.watcher
    }

    /// Start after the host library is available so the first pass can skip owned episodes.
    pub async fn start_release_monitor(&self, library: Arc<dyn CatalogLibrary>) {
        let task = self.inner.service.clone().run_monitors(library, self.inner.cancel.clone());
        self.inner.tasks.lock().await.push(tokio::spawn(task));
    }

    /// The application service, for in-process callers.
    pub fn service(&self) -> &Service {
        &self.inner.service
    }

    /// Stops the workers and the torrent runtime and checkpoints the
    /// database. Download states are kept so they resume on the next start.
    pub async fn shutdown(&self) {
        self.inner.cancel.cancel();
        self.inner.watcher.stop();
        self.inner.supervisor.close().await;
        let tasks = std::mem::take(&mut *self.inner.tasks.lock().await);
        for task in tasks {
            if let Ok(Err(error)) = tokio::time::timeout(Duration::from_secs(10), task).await
                && error.is_panic()
            {
                tracing::error!("a media worker panicked during shutdown");
            }
        }
        self.inner.service.store().close().await;
    }
}

/// Keeps the download supervisor in step with the gate and wakes the
/// acquisition jobs that were waiting for the VPN when it opens.
async fn watch_gate(gate: Arc<dyn VpnGate>, supervisor: Supervisor, service: Service, cancel: CancellationToken) {
    loop {
        let open = gate.net().is_some();
        supervisor.sync_gate().await;
        // Woken on every pass while the gate is open, not only when it is seen opening: a
        // short drop can come and go between two looks, and a job that parked itself during
        // it would otherwise sit out its whole waiting time.
        if open && let Err(error) = service.wake_acquisition_jobs().await {
            tracing::error!(%error, "wake VPN-gated acquisition jobs");
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = gate.changed() => {}
            _ = tokio::time::sleep(GATE_POLL_INTERVAL) => {}
        }
    }
}
