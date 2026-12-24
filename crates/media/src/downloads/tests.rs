use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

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

/// A new download is attached by its job and by the restore loop of the
/// runtime that the job just started. Both can be fetching the torrent file.
/// Whatever happens to the slower fetch must not undo the start.
#[tokio::test]
async fn a_slower_second_fetch_of_the_torrent_file_does_not_undo_the_start() {
    for second_fails in [false, true] {
        let hits = Arc::new(AtomicUsize::new(0));
        let answered = Arc::new(AtomicUsize::new(0));
        let route = {
            let (hits, answered) = (hits.clone(), answered.clone());
            get(move || async move {
                let second = hits.fetch_add(1, Ordering::SeqCst) == 1;
                tokio::time::sleep(Duration::from_millis(if second { 600 } else { 200 })).await;
                answered.fetch_add(1, Ordering::SeqCst);
                if second && second_fails { Err(StatusCode::FORBIDDEN) } else { Ok(super::metainfo::tests::torrent()) }
            })
        };
        let base = serve(Router::new().route("/download", route)).await;
        let searcher = FixtureSearcher { download_url: format!("{base}/download"), ..FixtureSearcher::default() };
        let h = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
        let selection = h.select().await;
        let queued = h.supervisor.queue(&selection.request.id, &selection.candidate.id).await.unwrap();
        assert_eq!(queued.state, DownloadState::Downloading);
        while answered.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let stored = h.download(&selection.request.id).await;
        assert_eq!((stored.state, stored.error.as_str()), (DownloadState::Downloading, ""));
        assert_eq!(h.factory.runtime().metainfos.lock().unwrap().len(), 1);
    }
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
    assert_eq!(h.store.download_metainfo(queued.id.clone()).await.unwrap(), super::metainfo::tests::torrent());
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

#[derive(Default)]
struct Screen {
    played: std::sync::Mutex<Vec<(String, String)>>,
    broken: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl crate::ports::ScreenPlayer for Screen {
    fn stream_url(&self, token: &str) -> String {
        format!("http://screen.test/stream/{token}")
    }
    async fn play(&self, source: &str, title: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.broken.load(std::sync::atomic::Ordering::SeqCst), "no window");
        self.played.lock().unwrap().push((source.to_string(), title.to_string()));
        Ok(())
    }
}

const GIB: i64 = 1 << 30;
const MIB: i64 = 1 << 20;

/// A 6 GiB film (about 0.9 MiB/s at the assumed running time) and a watcher driven by the test.
async fn watching(gate: Arc<TestGate>) -> (Harness, Watcher, Arc<Screen>, String) {
    let h = harness_with(gate, FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 6 * GIB, 0), |_| {}).await;
    h.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let request = h.service.create_request(movie_command("329865", "Arrival")).await.unwrap();
    let watcher = Watcher::new(h.service.clone(), h.supervisor.clone(), h.gate.clone()).with_clock(h.clock.clock(), Duration::from_secs(3600));
    let screen = Arc::new(Screen::default());
    watcher.set_screen(screen.clone());
    (h, watcher, screen, request.id)
}

impl Harness {
    /// What the acquisition job does once a release is selected.
    async fn start_selected(&self, request_id: &str) -> Arc<FakeTorrent> {
        let request = self.service.get_request(request_id).await.unwrap();
        assert_eq!(request.status, RequestStatus::ReleaseSelected);
        self.supervisor.queue(request_id, &request.selected_release_id).await.unwrap();
        self.factory.runtime().torrent()
    }
    /// Lets `seconds` pass in which the engine received `rate` bytes per second.
    async fn receive(&self, torrent: &FakeTorrent, seconds: u64, rate: i64, buffered: i64, tail_ready: bool) {
        self.clock.advance(Duration::from_secs(seconds));
        let mut state = torrent.state.lock().unwrap();
        state.stats.bytes_read += rate * seconds as i64;
        state.files[0].bytes_completed += rate * seconds as i64;
        let mut stream = torrent.stream.lock().unwrap();
        stream.buffered = buffered as u64;
        stream.tail_ready = tail_ready;
    }
}

#[tokio::test]
async fn watching_picks_a_release_buffers_and_starts_the_player_when_ready() {
    let (h, watcher, screen, request_id) = watching(TestGate::closed()).await;
    assert!(watcher.status().is_none());
    assert!(matches!(watcher.play_now().await, Err(AppError::NotFound)));

    // Nothing is searched while the VPN is down; the session says what it waits for.
    let status = watcher.start(&request_id, true).await.unwrap();
    assert_eq!((status.phase, status.message.as_str(), status.title.as_str()), (WatchPhase::WaitingVpn, "VPN is not connected", "Arrival"));
    assert_eq!(h.status(&request_id).await, RequestStatus::Requested);

    // With the VPN up it finds and selects a release by itself.
    h.gate.set_open();
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.can_play_now), (WatchPhase::Preparing, false));
    let torrent = h.start_selected(&request_id).await;

    // Downloading: the torrent is put into playing order and the buffer is reported.
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.message.as_str(), status.buffer_progress), (WatchPhase::Buffering, "Getting ready to play.", 0.0));
    assert_eq!(torrent.stream.lock().unwrap().focus.last(), Some(&(0, 0)));
    assert_eq!((status.total_bytes, status.seeders, status.peers), (6 * GIB as u64, 1, 2));
    assert!(status.warning.is_empty() && !status.can_play_now);
    assert!(screen.played.lock().unwrap().is_empty());

    h.receive(&torrent, 4, 5 * MIB, 20 * MIB, false).await;
    let status = watcher.step_now().await;
    assert_eq!(status.phase, WatchPhase::Buffering);
    assert!(status.buffer_progress > 0.3 && status.buffer_progress < 0.6, "{status:?}");
    assert!(status.can_play_now && status.download_rate == 5 * MIB as u64);

    // Enough buffer, the index at the end and a download faster than the film: it plays.
    h.receive(&torrent, 21, 5 * MIB, 125 * MIB, true).await;
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.message.as_str(), status.can_play_now), (WatchPhase::Playing, "Playing.", false));
    assert_eq!(status.buffer_progress, 1.0);
    assert!(status.completes_in_seconds.is_some_and(|seconds| (1100..1300).contains(&seconds)) && status.completes_at.is_some());
    let token = watcher.token();
    assert_eq!(screen.played.lock().unwrap().as_slice(), [(format!("http://screen.test/stream/{token}"), "Arrival".to_string())]);
    let source = watcher.stream(&token).expect("the stream of the session");
    assert_eq!((source.file_index, source.length, source.path.as_str()), (0, 6 * GIB as u64, "Arrival.2016.mkv"));
    assert!(watcher.stream("another-token").is_none());

    // It is started once, and the player now decides where the download reads.
    let steered = torrent.stream.lock().unwrap().focus.len();
    watcher.step_now().await;
    assert_eq!(watcher.play_now().await.unwrap().phase, WatchPhase::Playing);
    assert_eq!((screen.played.lock().unwrap().len(), torrent.stream.lock().unwrap().focus.len()), (1, steered));
    // Asking again for the same film keeps the session.
    assert_eq!(watcher.start(&request_id, true).await.unwrap().phase, WatchPhase::Playing);
    assert_eq!(watcher.token(), token);

    // Ending the session leaves a playing film and its download alone.
    assert_eq!(watcher.stop().unwrap().phase, WatchPhase::Playing);
    // The player still asks for the stream when someone seeks.
    assert!(watcher.status().is_none() && watcher.stream(&token).is_some());
    assert!(!torrent.stream.lock().unwrap().stopped && !torrent.is_dropped());
}

#[tokio::test]
async fn watching_a_badly_shared_film_warns_and_waits_for_the_viewer() {
    let (h, watcher, screen, request_id) = watching(TestGate::open()).await;
    watcher.start(&request_id, true).await.unwrap();
    watcher.step_now().await;
    let torrent = h.start_selected(&request_id).await;
    watcher.step_now().await;

    // 0.3 MiB/s for a film that plays at 0.9 MiB/s, from a single seeder.
    h.receive(&torrent, 25, 3 * MIB / 10, 7 * MIB, true).await;
    let status = watcher.step_now().await;
    assert_eq!(status.phase, WatchPhase::Slow);
    assert!(status.low_seeders && status.can_play_now && status.download_rate < status.bitrate);
    let wait = status.starts_in_seconds.unwrap();
    assert!((16_000..18_000).contains(&wait), "{wait}");
    assert_eq!(status.message, "It is better to wait: the film can play in one go in about 4 hours 55 minutes.");
    assert_eq!(
        status.warning,
        "Only one person is sharing this film, so streaming now would keep pausing. It can play in one go in about 4 hours 55 minutes. The whole film arrives in about 5 hours 45 minutes."
    );
    assert_eq!(status.starts_at, Some(status.updated_at + chrono::Duration::seconds(wait as i64)));
    assert!(screen.played.lock().unwrap().is_empty(), "a film that would keep pausing must not start by itself");
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!((json["phase"].as_str(), json["lowSeeders"].as_bool(), json["canPlayNow"].as_bool()), (Some("slow"), Some(true), Some(true)));
    assert!(json["startsAt"].is_string() && json["completesInSeconds"].is_u64() && json["swarmSeeders"] == 0);

    // The swarm dries up: there is no honest estimate any more.
    h.receive(&torrent, 40, 0, 7 * MIB, true).await;
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.starts_in_seconds, status.starts_at), (WatchPhase::Stalled, None, None));
    assert!(status.warning.starts_with("Only one person is sharing this film, and nothing is arriving"));

    // The viewer may play anyway. A player that cannot start is reported, not retried forever.
    screen.broken.store(true, std::sync::atomic::Ordering::SeqCst);
    let failed = watcher.play_now().await.unwrap();
    assert_eq!((failed.phase, failed.message.as_str()), (WatchPhase::Failed, "The player could not start: no window"));
    screen.broken.store(false, std::sync::atomic::Ordering::SeqCst);
    let status = watcher.start(&request_id, false).await.unwrap();
    assert!(!status.auto_play);
    let status = watcher.step_now().await;
    assert!(status.can_play_now, "{status:?}");
    let playing = watcher.play_now().await.unwrap();
    assert_eq!(playing.phase, WatchPhase::Playing);
    assert_eq!(screen.played.lock().unwrap().len(), 1);

    // Another film replaces the session; a download that is not playing goes back to its normal order.
    let other = h.service.create_request(movie_command("603", "The Matrix")).await.unwrap();
    let season = h.service.create_request(request_command(MediaType::Tv, "1399", "Thrones", RequestScope::season(1))).await.unwrap();
    assert!(matches!(watcher.start(&season.id, true).await, Err(AppError::Invalid(_))));
    assert!(matches!(watcher.start("missing", true).await, Err(AppError::NotFound)));
    assert_eq!(watcher.status().unwrap().request_id, request_id, "a refused start must not end the running session");
    // (The session that failed to start the player was not playing, and did hand its download back.)
    assert!(std::mem::take(&mut torrent.stream.lock().unwrap().stopped));
    watcher.start(&other.id, false).await.unwrap();
    assert_eq!(watcher.step_now().await.request_id, other.id);
    assert!(!torrent.stream.lock().unwrap().stopped, "the first film is still playing from its torrent");

    // A failed or cancelled request ends the wait with its reason.
    h.service.cancel_request(&other.id, "user:test", "").await.unwrap();
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.message.as_str()), (WatchPhase::Failed, "The request was cancelled."));
}

#[tokio::test]
async fn watching_a_film_that_is_already_downloaded_plays_the_file() {
    let (h, watcher, screen, request_id) = watching(TestGate::open()).await;
    watcher.start(&request_id, false).await.unwrap();
    watcher.step_now().await;
    let torrent = h.start_selected(&request_id).await;
    let download = h.download(&request_id).await;
    let file = std::path::Path::new(&download.download_path).join("Arrival.2016.mkv");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"film").unwrap();
    torrent.complete();
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&request_id).await.state, DownloadState::Completed);

    // Even without auto play there is nothing to wait for or to warn about.
    let status = watcher.step_now().await;
    assert_eq!((status.phase, status.download_progress, status.warning.as_str()), (WatchPhase::Playing, 1.0, ""));
    assert_eq!(screen.played.lock().unwrap().as_slice(), [(file.to_string_lossy().into_owned(), "Arrival".to_string())]);
}

#[tokio::test]
async fn requested_films_download_without_anyone_choosing_a_release() {
    let h = harness(TestGate::closed()).await;
    h.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let mut command = movie_command("329865", "Arrival");
    command.auto_download = Some(true);
    let request = h.service.create_request(command).await.unwrap();
    let jobs = h.service.list_jobs(&request.id, 10).await.unwrap();
    assert_eq!((jobs.len(), jobs[0].job_type.as_str(), jobs[0].status), (1, JOB_TYPE_AUTO_SELECT, JobStatus::Pending));
    // Asking twice queues one search.
    assert_eq!(h.service.download_automatically(&request.id).await.unwrap().id, jobs[0].id);

    let handler = AutoSelectHandler::new(h.service.clone(), h.gate.clone());
    assert!(matches!(handler.handle(&jobs[0]).await, JobResult::Wait { reason, .. } if reason == "VPN is not connected"));
    assert_eq!(h.status(&request.id).await, RequestStatus::Requested);
    h.gate.set_open();
    assert!(matches!(handler.handle(&jobs[0]).await, JobResult::Succeeded));
    let selected = h.service.get_request(&request.id).await.unwrap();
    assert_eq!(selected.status, RequestStatus::ReleaseSelected);
    assert!(!selected.selected_release_id.is_empty());
    let acquire = h.service.list_jobs(&request.id, 10).await.unwrap().into_iter().find(|job| job.job_type == JOB_TYPE_ACQUIRE_RELEASE);
    assert!(acquire.is_some(), "selecting a release queues its download");
    // Running again after the choice was made changes nothing.
    assert!(matches!(handler.handle(&jobs[0]).await, JobResult::Succeeded));
    assert_eq!(h.service.get_request(&request.id).await.unwrap().selected_release_id, selected.selected_release_id);
}

#[tokio::test]
async fn the_release_picker_setting_decides_when_the_request_does_not() {
    let h = harness(TestGate::closed()).await;
    assert_eq!(h.service.download_settings().await.unwrap().release_picker, ReleasePicker::Auto);
    let mut command = movie_command("329865", "Arrival");
    command.auto_download = None;
    let automatic = h.service.create_request(command).await.unwrap();
    assert_eq!(h.service.list_jobs(&automatic.id, 10).await.unwrap()[0].job_type, JOB_TYPE_AUTO_SELECT);

    let manual = DownloadSettings { release_picker: ReleasePicker::Manual };
    assert_eq!(h.service.set_download_settings(manual.clone()).await.unwrap(), manual);
    let mut command = movie_command("27205", "Inception");
    command.auto_download = None;
    let chosen = h.service.create_request(command).await.unwrap();
    assert!(h.service.list_jobs(&chosen.id, 10).await.unwrap().is_empty());

    h.service.set_download_settings(DownloadSettings::default()).await.unwrap();
    assert_eq!(h.service.download_settings().await.unwrap().release_picker, ReleasePicker::Auto);
}

#[tokio::test]
async fn waiting_requests_join_the_automatic_pipeline_and_fail_visibly() {
    let h = harness(TestGate::closed()).await;
    let mut command = movie_command("329865", "Arrival");
    command.auto_download = Some(false);
    let request = h.service.create_request(command).await.unwrap();
    assert!(h.service.list_jobs(&request.id, 10).await.unwrap().is_empty());

    // Someone who picks releases themselves keeps their waiting requests.
    h.service.set_download_settings(DownloadSettings { release_picker: ReleasePicker::Manual }).await.unwrap();
    assert_eq!(h.service.resume_automatic_downloads().await.unwrap(), 0);
    h.service.set_download_settings(DownloadSettings::default()).await.unwrap();
    assert_eq!(h.service.resume_automatic_downloads().await.unwrap(), 1);
    h.service.resume_automatic_downloads().await.unwrap();
    let jobs = h.service.list_jobs(&request.id, 10).await.unwrap();
    assert_eq!((jobs.len(), jobs[0].job_type.as_str()), (1, JOB_TYPE_AUTO_SELECT));

    // No source can be searched. The last attempt fails the request with the reason instead of leaving it waiting.
    h.gate.set_open();
    let handler = AutoSelectHandler::new(h.service.clone(), h.gate.clone());
    assert!(matches!(handler.handle(&jobs[0]).await, JobResult::Failed(_)));
    assert_eq!(h.status(&request.id).await, RequestStatus::Requested);
    let mut last = jobs[0].clone();
    last.attempts = last.max_attempts;
    assert!(matches!(handler.handle(&last).await, JobResult::Failed(_)));
    let failed = h.service.get_request(&request.id).await.unwrap();
    assert!(failed.status == RequestStatus::Failed && !failed.error.is_empty(), "{failed:?}");
}

#[tokio::test]
async fn sources_that_do_not_answer_are_asked_again() {
    let searcher = FixtureSearcher { error: "timed out".into(), ..Default::default() };
    let h = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    h.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let request = h.service.create_request(CreateRequestCommand { auto_download: Some(true), ..movie_command("329865", "Arrival") }).await.unwrap();
    let mut job = h.service.list_jobs(&request.id, 10).await.unwrap().remove(0);
    let handler = AutoSelectHandler::new(h.service.clone(), h.gate.clone());
    let JobResult::Wait { reason, delay } = handler.handle(&job).await else { panic!("the search is not over") };
    assert!(reason.contains("could not be reached") && delay == Duration::from_secs(10), "{reason} {delay:?}");
    assert_eq!(h.status(&request.id).await, RequestStatus::Searching);
    // Not forever.
    job.created_at -= chrono::Duration::hours(25);
    assert_eq!(handler.handle(&job).await, JobResult::Succeeded);
    let failed = h.service.get_request(&request.id).await.unwrap();
    assert_eq!((failed.status, failed.error.as_str()), (RequestStatus::Failed, "The download sources could not be reached"));
}

#[tokio::test]
async fn checking_data_on_disk_loses_neither_progress_nor_the_import() {
    let h = harness_with(TestGate::open(), FixtureSearcher::default(), TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    let selection = h.select().await;
    let id = selection.request.id.clone();
    h.supervisor.queue(&id, &selection.candidate.id).await.unwrap();
    h.factory.runtime().torrent().state.lock().unwrap().files[0].bytes_completed = 600;
    h.supervisor.refresh_now().await;

    // The VPN reconnects; the new engine reads the disk for longer than a stall may take.
    h.factory.checking.store(true, std::sync::atomic::Ordering::SeqCst);
    h.gate.set_open();
    h.supervisor.sync_gate().await;
    h.supervisor.refresh_now().await;
    h.clock.advance(Duration::from_secs(3 * 3600));
    h.supervisor.refresh_now().await;
    let waiting = h.download(&id).await;
    assert_eq!((waiting.state, waiting.completed_bytes, waiting.files[0].completed_bytes), (DownloadState::Downloading, 600, 600));

    let torrent = h.factory.runtime().torrent();
    torrent.complete();
    torrent.checking.store(false, std::sync::atomic::Ordering::SeqCst);
    h.supervisor.refresh_now().await;
    assert_eq!(h.download(&id).await.state, DownloadState::Completed);

    // Again while the finished film waits for its import.
    h.gate.set_open();
    h.supervisor.sync_gate().await;
    h.supervisor.refresh_now().await;
    let finished = h.download(&id).await;
    assert_eq!((finished.state, finished.files[0].completed_bytes), (DownloadState::Completed, 1_000));
}

#[tokio::test]
async fn a_dead_release_is_replaced_by_the_next_unless_someone_chose_it() {
    let searcher = FixtureSearcher { releases: 5, ..Default::default() };
    let h = harness_with(TestGate::open(), searcher, TorrentState::single("Arrival.2016.mkv", 1_000, 0), |_| {}).await;
    h.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let request = h.service.create_request(movie_command("329865", "Arrival")).await.unwrap();
    let mut taken = vec![h.service.acquire_best_release(&request.id, "system:test", false).await.unwrap().selected_release_id];
    let payload = h.supervisor.inner.config.data_dir.join("0123456789abcdef0123456789abcdef01234567");
    for attempt in 1..=3 {
        h.supervisor.queue(&request.id, taken.last().unwrap()).await.unwrap();
        std::fs::create_dir_all(&payload).unwrap();
        h.clock.advance(Duration::from_secs(21 * 60));
        h.supervisor.refresh_now().await;
        let now = h.service.get_request(&request.id).await.unwrap();
        assert!(h.factory.runtime().torrent().is_dropped());
        if attempt == 3 {
            assert_eq!(now.status, RequestStatus::Failed);
            assert!(now.error.contains("received no data"), "{}", now.error);
            break;
        }
        assert_eq!(now.status, RequestStatus::ReleaseSelected);
        assert!(!taken.contains(&now.selected_release_id));
        taken.push(now.selected_release_id);
        assert!(h.service.list_downloads(&request.id, 10).await.unwrap().is_empty());
        for _ in 0..100 {
            if !payload.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!payload.exists(), "the data of a replaced release stays behind");
    }
    // Trying again starts over with a new search.
    let again = h.service.retry_request(&request.id, "user:test").await.unwrap();
    assert_eq!((again.status, again.selected_release_id.as_str()), (RequestStatus::Requested, ""));
    assert_eq!(h.service.list_jobs(&request.id, 10).await.unwrap()[0].job_type, JOB_TYPE_AUTO_SELECT);

    let chosen = h.service.create_request(movie_command("2", "Chosen")).await.unwrap();
    let search = h.service.search_request_releases(&chosen.id, "user:test", "").await.unwrap();
    h.service.select_release_candidate(&chosen.id, &search.items[0].id, "user:test", "").await.unwrap();
    h.supervisor.queue(&chosen.id, &search.items[0].id).await.unwrap();
    h.clock.advance(Duration::from_secs(21 * 60));
    h.supervisor.refresh_now().await;
    assert_eq!(h.status(&chosen.id).await, RequestStatus::Failed);
}

#[tokio::test]
async fn data_is_deleted_only_when_no_request_needs_it() {
    let h = harness(TestGate::open()).await;
    let selection = h.select().await;
    let id = selection.request.id.clone();
    let download = h.supervisor.queue(&id, &selection.candidate.id).await.unwrap();
    let payload = h.supervisor.inner.config.data_dir.join(&download.info_hash);
    let stranger = h.supervisor.inner.config.data_dir.join("f".repeat(40));
    std::fs::create_dir_all(&stranger).unwrap();
    std::fs::create_dir_all(&payload).unwrap();
    std::fs::write(payload.join("Arrival.2016.mkv"), b"partial").unwrap();
    let mut record = payload.clone().into_os_string();
    record.push(".resume");
    std::fs::write(&record, b"record").unwrap();
    h.supervisor.clean_up().await;
    assert!(payload.exists(), "a running download lost its data");

    h.service.cancel_request(&id, "user:test", "").await.unwrap();
    h.supervisor.clean_up().await;
    assert!(payload.exists(), "deleted under a torrent that is still attached");
    h.supervisor.refresh_now().await;
    h.supervisor.clean_up().await;
    assert!(!payload.exists() && !std::path::Path::new(&record).exists());
    assert!(stranger.exists(), "only data of known downloads is deleted");
}
