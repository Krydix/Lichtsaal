use std::{sync::Arc, time::Duration};

use axum::{Router, http::StatusCode, routing::get};

use super::{supervisor::initial_progress_at, *};
use crate::{
    app::*,
    error::AppError,
    jobs::{JobHandler, JobResult},
    store::Store,
    testutil::{fake_runtime::*, *},
};

struct Harness {
    _directory: tempfile::TempDir,
    store: Store,
    service: Service,
    gate: Arc<TestGate>,
    factory: Arc<FakeFactory>,
    clock: TestClock,
    supervisor: Supervisor,
}

async fn harness_with(gate: Arc<TestGate>, searcher: FixtureSearcher, template: TorrentState, configure: impl FnOnce(&mut DownloadsConfig)) -> Harness {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = service_with_searcher(&store, searcher);
    let factory = FakeFactory::new(template);
    let clock = TestClock::new();
    let mut config = DownloadsConfig::new(directory.path().join("torrents"));
    // The tests drive polling themselves.
    config.monitor_interval = Duration::from_secs(3600);
    config.restore_interval = Duration::from_secs(3600);
    config.min_free_bytes = 0;
    configure(&mut config);
    let supervisor = Supervisor::new(service.clone(), gate.clone(), factory.clone(), config).unwrap().with_clock(clock.clock());
    Harness { _directory: directory, store, service, gate, factory, clock, supervisor }
}

async fn harness(gate: Arc<TestGate>) -> Harness {
    harness_with(gate, FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 1_000, 250), |_| {}).await
}

impl Harness {
    async fn select(&self) -> ReleaseSelection {
        select_release(&self.service, movie_command("329865", "Arrival")).await
    }
    async fn download(&self, request_id: &str) -> Download {
        self.service.list_downloads(request_id, 10).await.unwrap().remove(0)
    }
    async fn status(&self, request_id: &str) -> RequestStatus {
        self.service.get_request(request_id).await.unwrap().status
    }
}

#[tokio::test]
async fn supervisor_fails_closed_pauses_on_gate_loss_and_resumes() {
    let h = harness(TestGate::closed()).await;
    let selection = h.select().await;
    let (request_id, candidate_id) = (selection.request.id.clone(), selection.candidate.id.clone());

    // Closed gate: nothing is created, prepared or persisted.
    h.supervisor.sync_gate().await;
    assert!(matches!(h.supervisor.queue(&request_id, &candidate_id).await, Err(AppError::VpnClosed(reason)) if reason == "VPN is not connected"));
    assert_eq!(h.factory.count(), 0);
    assert!(h.service.list_downloads(&request_id, 10).await.unwrap().is_empty());
    assert_eq!(h.status(&request_id).await, RequestStatus::ReleaseSelected);

    h.gate.set_open();
    let queued = h.supervisor.queue(&request_id, &candidate_id).await.unwrap();
    assert_eq!((queued.state, queued.completed_bytes, queued.total_bytes), (DownloadState::Downloading, 250, 1_000));
    assert_eq!((queued.peers, queued.seeders, queued.engine.as_str()), (2, 1, "torrent"));
    assert_eq!(queued.files.len(), 1);
    assert!(queued.files[0].selected);
    assert_eq!(h.factory.count(), 1);
    let first = h.factory.runtime();
    assert_eq!(first.magnets.lock().unwrap().as_slice(), ["magnet:?xt=urn:btih:fixture"]);
    assert_eq!(first.torrent().started.lock().unwrap().as_slice(), [vec![0]]);
    assert_eq!(first.data_dir, h.supervisor.inner.config.data_dir);
    assert_eq!(h.status(&request_id).await, RequestStatus::Downloading);
    // The payload directory is private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&first.data_dir).unwrap().permissions().mode() & 0o777, 0o700);
    }

    // Gate loss: the runtime is closed and the download is persisted paused.
    h.gate.set_closed("tunnel handshake timed out");
    h.supervisor.sync_gate().await;
    assert!(first.is_closed() && !h.supervisor.is_running());
    let paused = h.download(&request_id).await;
    assert_eq!((paused.state, paused.download_rate, paused.upload_rate, paused.peers), (DownloadState::PausedVpn, 0, 0, 0));
    assert_eq!(paused.error, PAUSED_VPN_REASON);
    let request = h.service.get_request(&request_id).await.unwrap();
    assert_eq!((request.status, request.error.as_str()), (RequestStatus::AwaitingVpn, PAUSED_VPN_REASON));
    // Polling a torn-down supervisor does nothing, and nothing new starts.
    h.supervisor.refresh_now().await;
    h.supervisor.sync_gate().await;
    assert!(matches!(h.supervisor.queue(&request_id, &candidate_id).await, Err(AppError::VpnClosed(_))));
    assert_eq!(h.factory.count(), 1);
    assert_eq!(h.download(&request_id).await.state, DownloadState::PausedVpn);

    // Reconnect: a new runtime resumes from the persisted metainfo.
    h.gate.set_open();
    h.supervisor.sync_gate().await;
    h.supervisor.refresh_now().await;
    assert_eq!(h.factory.count(), 2);
    let second = h.factory.runtime();
    assert!(second.magnets.lock().unwrap().is_empty());
    assert_eq!(second.metainfos.lock().unwrap().as_slice(), [b"metainfo".to_vec()]);
    assert_eq!(second.torrent().started.lock().unwrap().len(), 1);
    assert_eq!(h.download(&request_id).await.state, DownloadState::Downloading);
    assert_eq!(h.status(&request_id).await, RequestStatus::Downloading);
    h.supervisor.sync_gate().await;
    assert_eq!(h.factory.count(), 2, "an unchanged gate must not restart the runtime");

    // The tunnel is replaced while open: the old runtime must not survive.
    h.gate.set_open();
    assert!(matches!(h.supervisor.inner.gate.net(), Some(net) if !std::ptr::addr_eq(Arc::as_ptr(&net), Arc::as_ptr(&second.net))));
    h.supervisor.refresh_now().await; // stale run: must not write
    h.supervisor.sync_gate().await;
    assert!(second.is_closed());
    assert_eq!(h.factory.count(), 3);
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&request_id).await.state, DownloadState::Downloading);

    // Shutdown closes the runtime but keeps the state for the next start.
    h.supervisor.close().await;
    assert!(h.factory.runtime().is_closed());
    assert_eq!(h.download(&request_id).await.state, DownloadState::Downloading);
    h.supervisor.sync_gate().await;
    assert_eq!(h.factory.count(), 3, "a closed supervisor created a runtime");
}

#[tokio::test]
async fn startup_with_closed_gate_pauses_downloads_left_active_by_a_crash() {
    let h = harness(TestGate::closed()).await;
    let fixture = selected_request(&h.service, movie_command("329865", "Arrival")).await;
    let files = vec![DownloadFile { id: "f".into(), download_id: fixture.download.id.clone(), path: "Arrival.2016.mkv".into(), length: 1_000, completed_bytes: 250, selected: true }];
    h.service.mark_download_state(fixture.download.clone(), Some(files), DownloadState::Downloading, "").await.unwrap();
    h.supervisor.sync_gate().await;
    assert_eq!(h.factory.count(), 0);
    assert_eq!(h.download(&fixture.request.id).await.state, DownloadState::PausedVpn);
    assert_eq!(h.status(&fixture.request.id).await, RequestStatus::AwaitingVpn);
}

#[tokio::test]
async fn persisted_file_selection_is_restarted_once_per_attach() {
    let h = harness(TestGate::open()).await;
    let fixture = selected_request(&h.service, movie_command("329865", "Arrival")).await;
    let mut download = fixture.download.clone();
    download.metainfo = b"stored metainfo".to_vec();
    download.completed_bytes = 250;
    let files = vec![DownloadFile { id: "f".into(), download_id: download.id.clone(), path: "Arrival.2016.mkv".into(), length: 1_000, completed_bytes: 250, selected: true }];
    h.service.mark_download_state(download, Some(files), DownloadState::Downloading, "").await.unwrap();

    h.supervisor.sync_gate().await;
    h.supervisor.refresh_now().await;
    let runtime = h.factory.runtime();
    assert_eq!(runtime.metainfos.lock().unwrap().as_slice(), [b"stored metainfo".to_vec()]);
    assert_eq!(runtime.torrent().started.lock().unwrap().as_slice(), [vec![0]]);
    h.supervisor.refresh_now().await;
    h.supervisor.refresh_now().await;
    assert_eq!(runtime.torrent().started.lock().unwrap().len(), 1, "file priorities were reapplied on every refresh");
    assert_eq!(runtime.torrents.lock().unwrap().len(), 1, "the torrent was attached twice");
    let stored = h.download(&fixture.request.id).await;
    assert_eq!(stored.files.len(), 1);
    assert_eq!(stored.files[0].id, "f", "the persisted file row was replaced");
}

#[tokio::test]
async fn rates_completion_and_seeding_expiry() {
    let gate = TestGate::open();
    let h = harness_with(gate, FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 1_000, 0), |config| {
        config.seed_duration = Duration::from_secs(3600);
    })
    .await;
    let selection = h.select().await;
    let request_id = selection.request.id.clone();
    h.supervisor.queue(&request_id, &selection.candidate.id).await.unwrap();
    let torrent = h.factory.runtime().torrent();

    h.clock.advance(Duration::from_secs(2));
    {
        let mut state = torrent.state.lock().unwrap();
        state.stats.bytes_read = 1_000;
        state.stats.bytes_written = 400;
        state.files[0].bytes_completed = 500;
    }
    h.supervisor.refresh_now().await;
    let progress = h.download(&request_id).await;
    assert_eq!((progress.download_rate, progress.upload_rate, progress.completed_bytes), (500, 200, 500));
    assert!((progress.progress - 0.5).abs() < 1e-9);
    assert!(progress.started_at.is_some() && progress.completed_at.is_none());

    torrent.complete();
    h.clock.advance(Duration::from_secs(1));
    h.supervisor.refresh_now().await;
    let completed = h.download(&request_id).await;
    assert_eq!(completed.state, DownloadState::Completed);
    assert!(completed.completed_at.is_some());
    assert_eq!(h.status(&request_id).await, RequestStatus::Verifying);
    let public = serde_json::to_string(&completed).unwrap();
    assert!(!public.contains("torrents") && !public.contains("metainfo") && !public.contains("magnet"), "{public}");
    assert!(completed.download_path.ends_with("0123456789abcdef0123456789abcdef01234567"));

    // Still seeding within the window.
    h.clock.advance(Duration::from_secs(1800));
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&request_id).await.state, DownloadState::Completed);
    assert!(!torrent.is_dropped());

    h.clock.advance(Duration::from_secs(3 * 3600));
    h.supervisor.refresh_now().await;
    let stopped = h.download(&request_id).await;
    assert_eq!((stopped.state, stopped.peers, stopped.upload_rate), (DownloadState::SeedStopped, 0, 0));
    assert!(torrent.is_dropped());
    assert_eq!(h.status(&request_id).await, RequestStatus::Verifying, "seeding policy must not move the request");
}

#[tokio::test]
async fn zero_seed_duration_seeds_without_limit() {
    let h = harness_with(TestGate::open(), FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 1_000, 1_000), |config| {
        config.seed_duration = Duration::ZERO;
    })
    .await;
    let selection = h.select().await;
    h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap();
    // The payload was already complete when first observed.
    let completed = h.download(&selection.request.id).await;
    assert!(completed.state == DownloadState::Completed && completed.started_at.is_some() && completed.completed_at.is_some());
    assert_eq!(h.status(&selection.request.id).await, RequestStatus::Verifying);
    h.clock.advance(Duration::from_secs(400 * 24 * 3600));
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&selection.request.id).await.state, DownloadState::Completed);
    assert!(!h.factory.runtime().torrent().is_dropped());
}

#[tokio::test]
async fn torrent_without_progress_fails_after_the_stall_timeout() {
    let h = harness_with(TestGate::open(), FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    let selection = h.select().await;
    let request_id = selection.request.id.clone();
    h.supervisor.queue(&request_id, &selection.candidate.id).await.unwrap();
    h.clock.advance(Duration::from_secs(19 * 60));
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&request_id).await.state, DownloadState::Downloading);

    h.clock.advance(Duration::from_secs(60));
    h.supervisor.refresh_now().await;
    let failed = h.download(&request_id).await;
    assert_eq!(failed.state, DownloadState::Failed);
    assert_eq!(failed.error, "torrent received no data for 20m0s; its reported peers may be unavailable");
    assert!(h.factory.runtime().torrent().is_dropped());
    let request = h.service.get_request(&request_id).await.unwrap();
    assert_eq!((request.status, request.error), (RequestStatus::Failed, failed.error));
}

#[test]
fn initial_progress_time_preserves_zero_byte_start_across_restart() {
    let now = chrono::Utc::now();
    let stall = std::time::Duration::from_secs(20 * 60);
    let started = now - chrono::Duration::minutes(10);
    let mut download = blank_download();
    download.started_at = Some(started);
    assert_eq!(initial_progress_at(&download, now, stall), started);
    // Started long ago (VPN down, app closed): it still gets a quarter of the timeout.
    download.started_at = Some(now - chrono::Duration::hours(3));
    assert_eq!(initial_progress_at(&download, now, stall), now - chrono::Duration::minutes(15));
    download.completed_bytes = 1;
    assert_eq!(initial_progress_at(&download, now, stall), now);
    download.completed_bytes = 0;
    download.started_at = None;
    assert_eq!(initial_progress_at(&download, now, stall), now);
}

fn blank_download() -> Download {
    let now = chrono::Utc::now();
    Download {
        id: "download".into(),
        request_id: "request".into(),
        candidate_id: "candidate".into(),
        engine: DOWNLOAD_ENGINE.into(),
        state: DownloadState::Downloading,
        info_hash: String::new(),
        name: String::new(),
        total_bytes: 0,
        completed_bytes: 0,
        progress: 0.0,
        download_rate: 0,
        upload_rate: 0,
        peers: 0,
        seeders: 0,
        error: String::new(),
        files: Vec::new(),
        added_at: now,
        started_at: None,
        completed_at: None,
        updated_at: now,
        download_path: String::new(),
        metainfo: Vec::new(),
    }
}

#[tokio::test]
async fn magnet_without_metadata_fails_after_the_metadata_timeout() {
    let mut template = TorrentState::single("Arrival.2016.mkv", 1_000, 0);
    template.ready = false;
    let h = harness_with(TestGate::open(), FixtureSearcher::default(), template, |_| {}).await;
    let selection = h.select().await;
    let request_id = selection.request.id.clone();
    let queued = h.supervisor.queue(&request_id, &selection.candidate.id).await.unwrap();
    assert_eq!(queued.state, DownloadState::FetchingMetadata);
    assert_eq!(h.status(&request_id).await, RequestStatus::FetchingMetadata);
    let torrent = h.factory.runtime().torrent();
    assert!(torrent.started.lock().unwrap().is_empty());

    h.clock.advance(Duration::from_secs(9 * 60));
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&request_id).await.state, DownloadState::FetchingMetadata);
    h.clock.advance(Duration::from_secs(60));
    h.supervisor.refresh_now().await;
    let failed = h.download(&request_id).await;
    assert_eq!((failed.state, failed.error.as_str()), (DownloadState::Failed, "torrent metadata was not found before the timeout"));
    assert!(torrent.is_dropped());
    assert_eq!(h.status(&request_id).await, RequestStatus::Failed);
}

#[tokio::test]
async fn unsafe_or_unusable_payload_fails_the_download() {
    let h = harness_with(TestGate::open(), FixtureSearcher::default(), TorrentState::single("../../etc/escape.mkv", 1_000, 0), |_| {}).await;
    let selection = h.select().await;
    h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap();
    let failed = h.download(&selection.request.id).await;
    assert_eq!((failed.state, failed.error.as_str()), (DownloadState::Failed, "torrent contains an unsafe file path"));
    let torrent = h.factory.runtime().torrent();
    assert!(torrent.is_dropped() && torrent.started.lock().unwrap().is_empty());
    assert!(failed.files.is_empty());
}

#[tokio::test]
async fn cancelling_the_request_drops_the_torrent() {
    let h = harness(TestGate::open()).await;
    let selection = h.select().await;
    h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap();
    h.service.cancel_request(&selection.request.id, "user:test", "").await.unwrap();
    h.supervisor.refresh_now().await;
    assert!(h.factory.runtime().torrent().is_dropped());
    assert_eq!(h.download(&selection.request.id).await.state, DownloadState::Cancelled);
    h.supervisor.refresh_now().await;
    assert_eq!(h.factory.runtime().torrents.lock().unwrap().len(), 1, "a cancelled download was re-attached");
}

#[tokio::test]
async fn insufficient_disk_space_is_reported_before_a_runtime_exists() {
    let searcher = FixtureSearcher { size: 10 << 30, ..FixtureSearcher::default() };
    let h = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |config| {
        config.min_free_bytes = u64::MAX / 4;
    })
    .await;
    let selection = h.select().await;
    let error = h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap_err().to_string();
    assert!(error.starts_with("not enough free disk space: this release needs ") && error.contains("GB are free"), "{error}");
    assert!(!error.contains("torrents"), "{error}");
    assert_eq!(h.factory.count(), 0);
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{address}")
}

#[tokio::test]
async fn torrent_file_sources_are_fetched_through_the_gate_network() {
    let base = serve(
        Router::new()
            .route("/download", get(|| async { super::metainfo::tests::torrent() }))
            .route("/denied", get(|| async { StatusCode::FORBIDDEN })),
    )
    .await;
    let searcher = FixtureSearcher { download_url: format!("{base}/download?passkey=secret"), ..FixtureSearcher::default() };
    let h = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    let selection = h.select().await;
    let queued = h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap();
    assert_eq!(queued.state, DownloadState::Downloading);
    let runtime = h.factory.runtime();
    assert!(runtime.magnets.lock().unwrap().is_empty());
    assert_eq!(runtime.metainfos.lock().unwrap().as_slice(), [super::metainfo::tests::torrent()]);
    assert_eq!(queued.metainfo, super::metainfo::tests::torrent());
    let encoded = serde_json::to_string(&queued).unwrap();
    assert!(!encoded.contains("secret") && !encoded.contains("127.0.0.1"), "{encoded}");

    // A failing source is reported without its URL or passkey.
    let searcher = FixtureSearcher { download_url: format!("{base}/denied?passkey=secret"), ..FixtureSearcher::default() };
    let failing = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    let selection = failing.select().await;
    let error = failing.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap_err().to_string();
    assert_eq!(error, "torrent metadata could not be attached: torrent source returned HTTP 403");
    let stored = failing.download(&selection.request.id).await;
    assert_eq!((stored.state, stored.error.as_str()), (DownloadState::FetchingMetadata, error.as_str()));
    assert!(failing.factory.runtime().torrents.lock().unwrap().is_empty());
}

#[tokio::test]
async fn acquisition_job_waits_for_vpn_then_starts_and_fails_requests_after_last_attempt() {
    let h = harness(TestGate::closed()).await;
    let selection = h.select().await;
    let request_id = selection.request.id.clone();
    let handler = AcquisitionHandler::new(h.service.clone(), h.gate.clone(), h.supervisor.clone());
    let job = selection.job.clone();

    h.gate.set_closed("WireGuard handshake is stale");
    let waiting = handler.handle(&job).await;
    assert_eq!(waiting, JobResult::wait("WireGuard handshake is stale", Duration::from_secs(900)));
    let request = h.service.get_request(&request_id).await.unwrap();
    assert_eq!((request.status, request.error.as_str()), (RequestStatus::AwaitingVpn, "WireGuard handshake is stale"));
    assert_eq!(h.factory.count(), 0);
    assert!(h.service.list_downloads(&request_id, 10).await.unwrap().is_empty());
    // Waiting again with the same reason is idempotent.
    assert!(matches!(handler.handle(&job).await, JobResult::Wait { .. }));

    h.gate.set_open();
    assert_eq!(handler.handle(&job).await, JobResult::Succeeded);
    assert_eq!(h.status(&request_id).await, RequestStatus::Downloading);
    // Running the job again (lease recovery) does not start a second torrent.
    assert_eq!(handler.handle(&job).await, JobResult::Succeeded);
    assert_eq!(h.factory.runtime().torrents.lock().unwrap().len(), 1);

    let mut broken = job.clone();
    broken.payload = Some(serde_json::value::RawValue::from_string("{\"requestId\":7}".into()).unwrap());
    assert!(matches!(handler.handle(&broken).await, JobResult::Failed(message) if message.starts_with("decode acquisition job")));

    // A failure on the last attempt fails the request visibly.
    let searcher = FixtureSearcher { download_url: "ftp://indexer.invalid/file?passkey=secret".into(), ..FixtureSearcher::default() };
    let failing = harness_with(TestGate::open(), searcher, TorrentState::single("a.mkv", 1, 0), |_| {}).await;
    let selection = failing.select().await;
    let handler = AcquisitionHandler::new(failing.service.clone(), failing.gate.clone(), failing.supervisor.clone());
    let mut job = selection.job.clone();
    job.attempts = 1;
    assert!(matches!(handler.handle(&job).await, JobResult::Failed(_)));
    assert_eq!(failing.status(&selection.request.id).await, RequestStatus::FetchingMetadata);
    job.attempts = job.max_attempts;
    let JobResult::Failed(message) = handler.handle(&job).await else { panic!("expected failure") };
    assert!(message.contains("must be a magnet or HTTP(S) URL") && !message.contains("secret"), "{message}");
    let request = failing.service.get_request(&selection.request.id).await.unwrap();
    assert_eq!(request.status, RequestStatus::Failed);
    assert!(!request.error.contains("secret"));
    assert_eq!(failing.download(&selection.request.id).await.state, DownloadState::Failed);
    let _ = &failing.store;
    let _ = &h.store;
}
