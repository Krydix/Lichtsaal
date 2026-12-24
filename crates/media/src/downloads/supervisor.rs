//! Owns the torrent runtime. A runtime exists only while the VPN gate hands
//! out a network; when the gate closes, or hands out a different network,
//! the runtime is closed before anything else happens.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;
use vpnnet::SharedNet;

use super::{
    PAUSED_VPN_REASON,
    metainfo::fetch_metainfo,
    runtime::{RuntimeFactory, RuntimeStats, RuntimeTorrent, TorrentRuntime},
};
use crate::{
    app::{Clock, Download, DownloadState, Service, system_clock},
    error::{AppError, AppResult},
    ports::VpnGate,
};

#[derive(Debug, Clone)]
pub struct DownloadsConfig {
    /// Payload root; each torrent lives in `<data_dir>/<info hash>`.
    pub data_dir: PathBuf,
    pub monitor_interval: Duration,
    pub restore_interval: Duration,
    /// How long a magnet may look for its metadata.
    pub metadata_timeout: Duration,
    /// Fail a download that received no payload for this long; zero disables.
    pub stall_timeout: Duration,
    /// Stop seeding this long after completion; zero seeds without limit.
    pub seed_duration: Duration,
    /// Free space that must remain after the payload; zero disables.
    pub min_free_bytes: u64,
}

impl DownloadsConfig {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            monitor_interval: Duration::from_secs(1),
            restore_interval: Duration::from_secs(30),
            metadata_timeout: Duration::from_secs(10 * 60),
            stall_timeout: Duration::from_secs(20 * 60),
            seed_duration: Duration::from_secs(24 * 60 * 60),
            min_free_bytes: 5 << 30,
        }
    }
}

pub(super) struct Managed {
    pub download: Download,
    pub torrent: Arc<dyn RuntimeTorrent>,
    pub selected: HashSet<String>,
    pub selection_started: bool,
    pub last_stats: RuntimeStats,
    pub last_sample: DateTime<Utc>,
    pub last_completed_bytes: i64,
    pub last_progress_at: DateTime<Utc>,
    pub attached_at: DateTime<Utc>,
    pub metainfo_saved: bool,
    pub last_saved: DateTime<Utc>,
}

pub(super) type SharedManaged = Arc<tokio::sync::Mutex<Managed>>;

struct Run {
    id: u64,
    net: SharedNet,
    runtime: Arc<dyn TorrentRuntime>,
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
    managed: HashMap<String, SharedManaged>,
}

#[derive(Default)]
struct State {
    closed: bool,
    next_run: u64,
    run: Option<Run>,
}

pub(super) struct Inner {
    pub service: Service,
    pub gate: Arc<dyn VpnGate>,
    factory: Arc<dyn RuntimeFactory>,
    pub config: DownloadsConfig,
    pub clock: Clock,
    /// Serializes runtime creation and teardown.
    lifecycle: tokio::sync::Mutex<()>,
    attach: tokio::sync::Mutex<()>,
    state: parking_lot::Mutex<State>,
    /// Downloads may be persisted as active without a runtime (after a
    /// crash, or when the gate closed during startup).
    needs_pause_sweep: AtomicBool,
    last_cleanup: parking_lot::Mutex<Option<std::time::Instant>>,
}

/// How long the partial data of a failed download is kept, so that trying
/// again can continue with it.
const KEEP_FAILED: chrono::Duration = chrono::Duration::days(7);
const CLEANUP_EVERY: Duration = Duration::from_secs(60);
/// Events and the search results of finished requests are kept this long.
const KEEP_HISTORY: chrono::Duration = chrono::Duration::days(30);

#[derive(Clone)]
pub struct Supervisor {
    pub(super) inner: Arc<Inner>,
}

fn same_net(left: &SharedNet, right: &SharedNet) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(left), Arc::as_ptr(right))
}

impl Supervisor {
    pub fn new(service: Service, gate: Arc<dyn VpnGate>, factory: Arc<dyn RuntimeFactory>, config: DownloadsConfig) -> AppResult<Self> {
        if config.data_dir.as_os_str().is_empty() {
            return Err(AppError::invalid("torrent data directory is required"));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                service,
                gate,
                factory,
                config,
                clock: system_clock(),
                lifecycle: tokio::sync::Mutex::new(()),
                attach: tokio::sync::Mutex::new(()),
                state: parking_lot::Mutex::new(State::default()),
                needs_pause_sweep: AtomicBool::new(true),
                last_cleanup: parking_lot::Mutex::new(None),
            }),
        })
    }

    pub(super) fn now(&self) -> DateTime<Utc> {
        (self.inner.clock)()
    }

    pub(super) fn closed_error(&self) -> AppError {
        let reason = self.inner.gate.closed_reason();
        AppError::VpnClosed(if reason.trim().is_empty() { "VPN gate is closed".to_string() } else { reason })
    }

    /// Reconciles the runtime with the gate. Idempotent; call it after every
    /// gate change (and periodically as a safety net).
    ///
    /// * gate closed: the runtime is closed and active downloads are
    ///   persisted as `paused_vpn`;
    /// * gate open with the network the runtime was created for: nothing;
    /// * gate open with another network (a reconnect): the old runtime is
    ///   closed first, then a new one is created and downloads resume.
    pub async fn sync_gate(&self) {
        let due = {
            let mut last = self.inner.last_cleanup.lock();
            let due = last.is_none_or(|last| last.elapsed() >= CLEANUP_EVERY);
            if due {
                *last = Some(std::time::Instant::now());
            }
            due
        };
        if due {
            let supervisor = self.clone();
            tokio::spawn(async move { supervisor.clean_up().await });
        }
        if self.inner.gate.net().is_some() {
            match self.ensure_running().await {
                Ok(()) | Err(AppError::VpnClosed(_) | AppError::Cancelled) => {}
                Err(error) => tracing::error!(%error, "start torrent runtime"),
            }
            return;
        }
        let running = self.inner.state.lock().run.is_some();
        if running || self.inner.needs_pause_sweep.swap(false, Ordering::SeqCst) {
            self.stop(true).await;
        }
    }

    /// Deletes payloads nothing needs any more and forgets old history.
    pub(super) async fn clean_up(&self) {
        let store = self.inner.service.store();
        match store.list_unused_payloads(self.now() - KEEP_FAILED).await {
            Ok(hashes) => {
                for hash in hashes {
                    self.remove_payload(&hash).await;
                }
            }
            Err(error) => tracing::error!(%error, "list unused torrent data"),
        }
        if let Err(error) = store.prune_history(self.now() - KEEP_HISTORY).await {
            tracing::error!(%error, "prune old events");
        }
    }

    /// Deletes one payload directory. The library keeps its own hard links.
    /// A torrent that is still attached keeps its data until it is dropped.
    pub(super) async fn remove_payload(&self, info_hash: &str) {
        if info_hash.len() != 40 || !info_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return;
        }
        let managed: Vec<SharedManaged> = self.inner.state.lock().run.iter().flat_map(|run| run.managed.values().cloned()).collect();
        for managed in managed {
            if managed.lock().await.torrent.info_hash() == info_hash {
                return;
            }
        }
        let directory = self.inner.config.data_dir.join(info_hash);
        let removed = tokio::task::spawn_blocking(move || {
            let mut record = directory.clone().into_os_string();
            record.push(".resume");
            let _ = std::fs::remove_file(record);
            match directory.symlink_metadata() {
                Ok(metadata) if platform::plain_directory(&metadata) => std::fs::remove_dir_all(&directory),
                _ => Ok(()),
            }
        })
        .await;
        if let Ok(Err(error)) = removed {
            tracing::warn!(%info_hash, error = %error.kind(), "could not delete unused torrent data yet");
        }
    }

    /// True while a runtime exists.
    pub fn is_running(&self) -> bool {
        self.inner.state.lock().run.is_some()
    }

    /// Starts the torrent of a selected release. Fails with
    /// [`AppError::VpnClosed`] before anything is created or persisted when
    /// the gate is closed.
    pub async fn queue(&self, request_id: &str, candidate_id: &str) -> AppResult<Download> {
        if self.inner.gate.net().is_none() {
            return Err(self.closed_error());
        }
        // Checked before anything is stored: a stored download is picked up again by the
        // restore loop, which would start it without this check.
        if let Ok(candidate) = self.inner.service.torrent_source(candidate_id).await {
            self.check_disk_space(candidate.size)?;
        }
        let (download, _) = self.inner.service.prepare_torrent_acquisition(request_id, candidate_id).await?;
        self.inner.needs_pause_sweep.store(true, Ordering::SeqCst);
        self.ensure_running().await?;
        if let Err(error) = self.attach(download.clone()).await {
            if !matches!(error, AppError::VpnClosed(_) | AppError::Cancelled) {
                self.save_attach_error(&download.id, &error).await;
            }
            return Err(error);
        }
        self.inner.service.get_download(&download.id).await
    }

    /// The engine's handle of a download that is running right now.
    pub async fn torrent(&self, download_id: &str) -> Option<Arc<dyn RuntimeTorrent>> {
        let managed = self.inner.state.lock().run.as_ref()?.managed.get(download_id)?.clone();
        let torrent = managed.lock().await.torrent.clone();
        Some(torrent)
    }

    fn check_disk_space(&self, payload_bytes: i64) -> AppResult<()> {
        if self.inner.config.min_free_bytes == 0 || payload_bytes <= 0 {
            return Ok(());
        }
        ensure_private_directory(&self.inner.config.data_dir)?;
        let available = fs4::available_space(&self.inner.config.data_dir)
            .map_err(|error| AppError::invalid(format!("inspect torrent filesystem capacity: {error}")))?;
        let required = (payload_bytes as u64).saturating_add(self.inner.config.min_free_bytes);
        if available < required {
            let gigabytes = |bytes: u64| format!("{:.1} GB", bytes as f64 / 1_073_741_824.0);
            return Err(AppError::invalid(format!(
                "not enough free disk space: this release needs {} including the reserve, but only {} are free",
                gigabytes(required),
                gigabytes(available)
            )));
        }
        Ok(())
    }

    /// Stops the runtime for good (application shutdown). Download states
    /// are left as they are so they resume on the next start.
    pub async fn close(&self) {
        self.inner.state.lock().closed = true;
        self.stop(false).await;
    }

    async fn ensure_running(&self) -> AppResult<()> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let Some(net) = self.inner.gate.net() else { return Err(self.closed_error()) };
        let stale = {
            let state = self.inner.state.lock();
            if state.closed {
                return Err(AppError::Cancelled);
            }
            match &state.run {
                Some(run) if same_net(&run.net, &net) => return Ok(()),
                Some(_) => true,
                None => false,
            }
        };
        if stale {
            // The tunnel was replaced: the old runtime's network is dead.
            self.stop_locked(true).await;
        }
        ensure_private_directory(&self.inner.config.data_dir)?;
        let runtime = self
            .inner
            .factory
            .create(net.clone(), self.inner.config.data_dir.clone())
            .await
            .map_err(|error| AppError::invalid(format!("create torrent runtime: {error:#}")))?;
        // The gate may have closed while the runtime was starting.
        if !self.inner.gate.net().is_some_and(|current| same_net(&current, &net)) {
            runtime.close().await;
            return Err(self.closed_error());
        }
        let cancel = CancellationToken::new();
        let run_id = {
            let mut state = self.inner.state.lock();
            if state.closed {
                None
            } else {
                state.next_run += 1;
                let id = state.next_run;
                state.run = Some(Run { id, net, runtime: runtime.clone(), cancel: cancel.clone(), task: None, managed: HashMap::new() });
                Some(id)
            }
        };
        let Some(run_id) = run_id else {
            runtime.close().await;
            return Err(AppError::Cancelled);
        };
        self.inner.needs_pause_sweep.store(true, Ordering::SeqCst);
        let supervisor = self.clone();
        let task = tokio::spawn(async move { supervisor.run(run_id, cancel).await });
        if let Some(run) = self.inner.state.lock().run.as_mut().filter(|run| run.id == run_id) {
            run.task = Some(task);
        }
        Ok(())
    }

    async fn run(&self, run_id: u64, cancel: CancellationToken) {
        let mut monitor = tokio::time::interval(self.inner.config.monitor_interval.max(Duration::from_millis(1)));
        let mut restore = tokio::time::interval(self.inner.config.restore_interval.max(Duration::from_millis(1)));
        monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        restore.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Both intervals fire immediately; the first restore re-attaches
        // persisted downloads. Attaching can wait for a slow server, so it
        // must not hold up the progress of the others.
        monitor.tick().await;
        let attaching = async {
            loop {
                restore.tick().await;
                self.restore(run_id).await;
            }
        };
        let polling = async {
            loop {
                monitor.tick().await;
                self.refresh(run_id).await;
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => {}
            _ = async { tokio::join!(attaching, polling) } => {}
        }
    }

    /// Re-attaches every persisted download that should be running.
    pub(super) async fn restore(&self, run_id: u64) {
        let downloads = match self.inner.service.store().list_resumable_downloads().await {
            Ok(downloads) => downloads,
            Err(AppError::Cancelled) => return,
            Err(error) => {
                tracing::error!(%error, "restore torrent downloads");
                return;
            }
        };
        for download in downloads {
            if !self.is_current(run_id) {
                return;
            }
            if self.seeding_expired(&download) {
                self.stop_seeding(download).await.unwrap_or_else(|error| {
                    if !error.is_conflict() {
                        tracing::error!(%error, "stop expired torrent seeding");
                    }
                });
                continue;
            }
            let id = download.id.clone();
            match self.attach(download).await {
                Ok(()) | Err(AppError::VpnClosed(_) | AppError::Cancelled) => {}
                Err(error) => {
                    tracing::warn!(download = %id, %error, "attach torrent download");
                    self.save_attach_error(&id, &error).await;
                }
            }
        }
    }

    pub(super) async fn stop_seeding(&self, mut download: Download) -> AppResult<()> {
        download.download_rate = 0;
        download.upload_rate = 0;
        download.peers = 0;
        download.seeders = 0;
        let files = download.files.clone();
        self.inner.service.mark_download_state(download, Some(files), DownloadState::SeedStopped, "").await
    }

    fn is_managed(&self, download_id: &str) -> bool {
        self.inner.state.lock().run.as_ref().is_some_and(|run| run.managed.contains_key(download_id))
    }

    /// Notes on a download why it could not be attached, unless another
    /// attempt attached it meanwhile.
    async fn save_attach_error(&self, download_id: &str, error: &AppError) {
        let _attach = self.inner.attach.lock().await;
        if self.is_managed(download_id) {
            return;
        }
        if let Ok(mut stored) = self.inner.service.get_download(download_id).await {
            stored.error = error.to_string();
            let _ = self.inner.service.save_download_progress(stored, None).await;
        }
    }

    /// Adds a download to the current runtime. A no-op when it is already
    /// managed.
    pub(super) async fn attach(&self, mut download: Download) -> AppResult<()> {
        let source = self.inner.service.torrent_source(&download.candidate_id).await?;
        let source_url = source.download_url.trim();
        let magnet = source_url.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("magnet:"));
        download.metainfo = self.inner.service.store().download_metainfo(download.id.clone()).await?;
        let mut fetched = false;
        let known = self.inner.state.lock().run.as_ref().is_none_or(|run| run.managed.contains_key(&download.id));
        // Errors below are reduced to fixed messages: engine errors and
        // sources may contain provider URLs.
        if download.metainfo.is_empty() && !magnet && !known {
            // Before the lock, so that a dead link delays only its own download.
            let Some(net) = self.inner.gate.net() else { return Err(self.closed_error()) };
            match fetch_metainfo(net, source_url).await {
                Ok((metainfo, info_hash)) => {
                    download.metainfo = metainfo;
                    download.info_hash = info_hash;
                    fetched = true;
                }
                // Another attempt got the file and started the download.
                Err(_) if self.is_managed(&download.id) => return Ok(()),
                Err(reason) => return Err(attach_error(&reason)),
            }
        }
        let _attach = self.inner.attach.lock().await;
        let (run_id, runtime) = {
            let state = self.inner.state.lock();
            let Some(run) = &state.run else { return Err(self.closed_error()) };
            if run.managed.contains_key(&download.id) {
                return Ok(());
            }
            (run.id, run.runtime.clone())
        };
        if !self.is_current(run_id) {
            return Err(self.closed_error());
        }
        // The caller may have read this download a moment ago. If it failed, finished or was
        // cancelled since, starting it again would bring a dead download back to life.
        // It may also be gone, when another release took its place.
        match self.inner.service.get_download(&download.id).await {
            Ok(stored) if stored.state != download.state => return Ok(()),
            Err(AppError::NotFound) => return Ok(()),
            _ => {}
        }
        if fetched {
            // Only now: during the fetch another attempt may have started this
            // download, and this older copy would have undone that.
            self.inner.service.save_download_progress(download.clone(), None).await?;
        }
        if download.info_hash.is_empty() {
            download.info_hash = source.info_hash.trim().to_lowercase();
        }
        let handle = if !download.metainfo.is_empty() {
            runtime.add_metainfo(&download.metainfo).await.map_err(|_| attach_error("the stored metainfo was rejected"))?
        } else {
            runtime.add_magnet(source_url).await.map_err(|_| attach_error("the magnet link was rejected"))?
        };
        let now = self.now();
        let managed = Arc::new(tokio::sync::Mutex::new(Managed {
            selected: download.files.iter().filter(|file| file.selected).map(|file| file.path.clone()).collect(),
            selection_started: false,
            last_stats: handle.stats(),
            last_sample: now,
            last_completed_bytes: download.completed_bytes,
            last_progress_at: initial_progress_at(&download, now, self.inner.config.stall_timeout),
            attached_at: now,
            metainfo_saved: !download.metainfo.is_empty(),
            last_saved: now,
            torrent: handle.clone(),
            download: Download { metainfo: Vec::new(), ..download.clone() },
        }));
        let registered = {
            let mut state = self.inner.state.lock();
            match state.run.as_mut().filter(|run| run.id == run_id) {
                Some(run) => {
                    run.managed.insert(download.id.clone(), managed.clone());
                    true
                }
                None => false,
            }
        };
        if !registered || !self.is_current(run_id) {
            handle.drop_torrent().await;
            self.remove_managed(run_id, &download.id);
            return Err(self.closed_error());
        }
        self.update_managed(run_id, &managed).await
    }

    /// Polls every managed torrent once.
    pub(super) async fn refresh(&self, run_id: u64) {
        let managed: Vec<(String, SharedManaged)> = {
            let state = self.inner.state.lock();
            match state.run.as_ref().filter(|run| run.id == run_id) {
                Some(run) => run.managed.iter().map(|(id, managed)| (id.clone(), managed.clone())).collect(),
                None => return,
            }
        };
        for (id, managed) in managed {
            match self.update_managed(run_id, &managed).await {
                Ok(()) | Err(AppError::Cancelled | AppError::NotFound) => {}
                Err(error) => tracing::error!(download = %id, %error, "update torrent download"),
            }
        }
    }

    pub(super) fn seeding_expired(&self, download: &Download) -> bool {
        let seed = self.inner.config.seed_duration;
        match (download.state, download.completed_at) {
            (DownloadState::Completed, Some(completed)) if !seed.is_zero() => {
                chrono::Duration::from_std(seed).is_ok_and(|seed| self.now() >= completed + seed)
            }
            _ => false,
        }
    }

    async fn stop(&self, persist_paused: bool) {
        let _lifecycle = self.inner.lifecycle.lock().await;
        self.stop_locked(persist_paused).await;
    }

    async fn stop_locked(&self, persist_paused: bool) {
        let run = self.inner.state.lock().run.take();
        if let Some(run) = run {
            run.cancel.cancel();
            // Networking stops first; bookkeeping follows.
            run.runtime.close().await;
            if let Some(task) = run.task {
                let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
            }
            // Wait for updates in flight so none can overwrite the paused
            // state written below. Later updates see a stale run and stop.
            for managed in run.managed.values() {
                let _ = tokio::time::timeout(Duration::from_secs(5), managed.lock()).await;
            }
        }
        if persist_paused {
            self.pause_active_downloads().await;
        }
    }

    /// Persists every download that claims to be transferring as
    /// `paused_vpn`; nothing is transferring without a runtime.
    async fn pause_active_downloads(&self) {
        let downloads = match self.inner.service.store().list_resumable_downloads().await {
            Ok(downloads) => downloads,
            Err(error) => {
                tracing::error!(%error, "list downloads to pause");
                self.inner.needs_pause_sweep.store(true, Ordering::SeqCst);
                return;
            }
        };
        for mut download in downloads {
            if !matches!(download.state, DownloadState::FetchingMetadata | DownloadState::Downloading) {
                continue;
            }
            download.download_rate = 0;
            download.upload_rate = 0;
            download.peers = 0;
            download.seeders = 0;
            let id = download.id.clone();
            let files = download.files.clone();
            match self.inner.service.mark_download_state(download, Some(files), DownloadState::PausedVpn, PAUSED_VPN_REASON).await {
                Ok(()) => {}
                Err(error) if error.is_conflict() => {}
                Err(error) => tracing::error!(download = %id, %error, "pause torrent after VPN gate closed"),
            }
        }
    }

    /// True while `run_id` is the live run and the gate still hands out the
    /// network that run was created for.
    pub(super) fn is_current(&self, run_id: u64) -> bool {
        let net = {
            let state = self.inner.state.lock();
            match state.run.as_ref().filter(|run| run.id == run_id) {
                Some(run) => run.net.clone(),
                None => return false,
            }
        };
        self.inner.gate.net().is_some_and(|current| same_net(&current, &net))
    }

    pub(super) fn remove_managed(&self, run_id: u64, download_id: &str) {
        if let Some(run) = self.inner.state.lock().run.as_mut().filter(|run| run.id == run_id) {
            run.managed.remove(download_id);
        }
    }

    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        Arc::get_mut(&mut self.inner).expect("supervisor is not shared yet").clock = clock;
        self
    }

    /// Polls every managed torrent of the current run once.
    #[cfg(test)]
    pub(crate) async fn refresh_now(&self) {
        let run_id = self.inner.state.lock().run.as_ref().map(|run| run.id);
        if let Some(run_id) = run_id {
            self.restore(run_id).await;
            self.refresh(run_id).await;
        }
    }
}

fn attach_error(reason: &str) -> AppError {
    AppError::invalid(format!("torrent metadata could not be attached: {reason}"))
}

/// A zero-byte download has never made payload progress. Its original start
/// time is kept across runtime restarts so that restarting cannot postpone
/// the no-progress timeout forever. Time spent with the VPN down or the app
/// closed is not held against it, though: after a restart it always gets a
/// quarter of the timeout to show signs of life.
pub(super) fn initial_progress_at(download: &Download, now: DateTime<Utc>, stall_timeout: Duration) -> DateTime<Utc> {
    let latest_start = chrono::Duration::from_std(stall_timeout - stall_timeout / 4).map_or(now, |allowance| now - allowance);
    match download.started_at {
        Some(started) if download.completed_bytes == 0 && started < now => started.max(latest_start),
        _ => now,
    }
}

pub(super) fn ensure_private_directory(path: &Path) -> AppResult<()> {
    // A missing parent can be a disconnected managed drive. Never recreate it.
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.symlink_metadata().is_ok_and(|m| platform::plain_directory(&m)) => {}
        Err(e) => return Err(AppError::invalid(format!("create torrent data directory: {}", e.kind()))),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| AppError::invalid(format!("protect torrent data directory: {}", error.kind())))?;
    }
    Ok(())
}


#[cfg(test)]
#[test]
fn disconnected_storage_is_not_recreated_and_symlinks_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("unmounted");
    assert!(ensure_private_directory(&missing.join("torrents")).is_err());
    assert!(!missing.exists());
    #[cfg(unix)]
    {
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(dir.path(), &linked).unwrap();
        assert!(ensure_private_directory(&linked).is_err());
    }
}
