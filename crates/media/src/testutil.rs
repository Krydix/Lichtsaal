//! Shared fixtures for unit tests. Nothing here touches the network.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;

use crate::{
    app::*,
    error::AppResult,
    events::Bus,
    store::Store,
};

/// A release searcher that returns one accepted candidate per search.
#[derive(Clone)]
pub(crate) struct FixtureSearcher {
    pub parsed: ParsedRelease,
    pub reasons: Vec<DecisionReason>,
    pub title_suffix: String,
    pub download_url: String,
    pub size: i64,
    /// Different releases per search.
    pub releases: usize,
    /// Reported by the only indexer, which then finds nothing.
    pub error: String,
}

impl Default for FixtureSearcher {
    fn default() -> Self {
        Self {
            parsed: ParsedRelease::default(),
            reasons: Vec::new(),
            title_suffix: String::new(),
            download_url: "magnet:?xt=urn:btih:fixture".to_string(),
            size: 0,
            releases: 1,
            error: String::new(),
        }
    }
}

#[async_trait]
impl ReleaseSearcher for FixtureSearcher {
    fn validate_indexer(&self, _: &IndexerConfiguration) -> AppResult<()> {
        Ok(())
    }
    async fn test_indexer(&self, _: &IndexerConfiguration) -> AppResult<()> {
        Ok(())
    }
    async fn search(&self, configurations: &[IndexerConfiguration], query: &ReleaseSearchQuery) -> AppResult<ReleaseSearchResult> {
        Ok(ReleaseSearchResult {
            indexers: vec![IndexerSearchStatus {
                indexer_id: configurations[0].id.clone(),
                indexer_name: configurations[0].name.clone(),
                result_count: 1,
                error: self.error.clone(),
            }],
            items: (0..if self.error.is_empty() { self.releases } else { 0 }).map(|index| ReleaseCandidate {
                info_hash: if self.releases > 1 { format!("{index:040x}") } else { String::new() },
                indexer_id: configurations[0].id.clone(),
                indexer_name: configurations[0].name.clone(),
                title: format!("{}{}", query.request.title, self.title_suffix),
                download_url: self.download_url.clone(),
                size: self.size,
                parsed: self.parsed.clone(),
                decision: ReleaseDecision { accepted: true, score: 100, reasons: self.reasons.clone() },
                ..ReleaseCandidate::default()
            }).collect(),
            ..ReleaseSearchResult::default()
        })
    }
}

pub(crate) async fn open_store(directory: &Path) -> Store {
    Store::open(directory.join("media.db")).await.expect("open store")
}

pub(crate) fn plain_service(store: &Store) -> Service {
    Service::new(store.clone(), None, None, Bus::new())
}

pub(crate) fn service_with_searcher(store: &Store, searcher: FixtureSearcher) -> Service {
    Service::new(store.clone(), None, Some(Arc::new(searcher)), Bus::new())
}

pub(crate) fn request_command(media_type: MediaType, id: &str, title: &str, scope: RequestScope) -> CreateRequestCommand {
    CreateRequestCommand {
        media: MediaRef::new(SOURCE_TMDB, media_type, id),
        title: title.to_string(),
        scope,
        quality_profile: "1080p".to_string(),
        requested_by: "user:test".to_string(),
        external_ids: ExternalIds::new(),
        auto_download: Some(false),
        idempotency_key: String::new(),
        correlation_id: String::new(),
    }
}

pub(crate) fn movie_command(id: &str, title: &str) -> CreateRequestCommand {
    request_command(MediaType::Movie, id, title, RequestScope::movie())
}

pub(crate) fn torznab_command(name: &str) -> SaveIndexerCommand {
    SaveIndexerCommand {
        name: name.to_string(),
        indexer_type: INDEXER_TYPE_TORZNAB.to_string(),
        base_url: "https://indexer.invalid/api".to_string(),
        api_key: String::new(),
        clear_api_key: false,
        enabled: true,
    }
}

/// A request driven through search and selection, with its download intent
/// created (request in `fetching_metadata`, download in `fetching_metadata`).
pub(crate) struct SelectedFixture {
    pub request: MediaRequest,
    #[allow(dead_code)]
    pub candidate: ReleaseCandidate,
    pub download: Download,
}

/// Creates a request, searches and selects the fixture release. The request
/// is left in `release_selected` with a pending acquisition job.
pub(crate) async fn select_release(service: &Service, command: CreateRequestCommand) -> ReleaseSelection {
    if service.list_indexers().await.unwrap().is_empty() {
        service.create_indexer(torznab_command("Fixture")).await.unwrap();
    }
    let request = service.create_request(command).await.unwrap();
    let search = service.search_request_releases(&request.id, "user:test", "").await.unwrap();
    service.select_release_candidate(&request.id, &search.items[0].id, "user:test", "").await.unwrap()
}

pub(crate) async fn selected_request(service: &Service, command: CreateRequestCommand) -> SelectedFixture {
    let selection = select_release(service, command).await;
    let request = selection.request.clone();
    let (download, candidate) = service.prepare_torrent_acquisition(&request.id, &selection.candidate.id).await.unwrap();
    let request = service.get_request(&request.id).await.unwrap();
    SelectedFixture { request, candidate, download }
}

pub(crate) fn blank_request() -> MediaRequest {
    let now = chrono::Utc::now();
    MediaRequest {
        id: "request".into(),
        media: MediaRef::new(SOURCE_TMDB, MediaType::Movie, "1"),
        external_ids: ExternalIds::from([(SOURCE_TMDB.to_string(), "1".to_string())]),
        title: "Title".into(),
        scope: RequestScope::movie(),
        quality_profile: "1080p".into(),
        status: RequestStatus::Requested,
        requested_by: "user:test".into(),
        idempotency_key: String::new(),
        correlation_id: String::new(),
        selected_release_id: String::new(),
        error: String::new(),
        created_at: now,
        updated_at: now,
    }
}

/// A clock tests can move forward.
#[derive(Clone)]
pub(crate) struct TestClock(Arc<std::sync::Mutex<chrono::DateTime<chrono::Utc>>>);

impl TestClock {
    pub fn new() -> Self {
        Self(Arc::new(std::sync::Mutex::new(chrono::Utc::now())))
    }
    pub fn advance(&self, duration: std::time::Duration) {
        *self.0.lock().unwrap() += chrono::Duration::from_std(duration).unwrap();
    }
    pub fn clock(&self) -> Clock {
        let shared = self.0.clone();
        Arc::new(move || *shared.lock().unwrap())
    }
}

/// A VPN gate driven by the test. Its network can only reach 127.0.0.1.
pub(crate) struct TestGate {
    net: std::sync::Mutex<Option<vpnnet::SharedNet>>,
    reason: std::sync::Mutex<String>,
    notify: tokio::sync::Notify,
}

impl TestGate {
    pub fn closed() -> Arc<Self> {
        Arc::new(Self { net: Default::default(), reason: std::sync::Mutex::new("VPN is not connected".into()), notify: Default::default() })
    }
    pub fn open() -> Arc<Self> {
        let gate = Self::closed();
        gate.set_open();
        gate
    }
    /// Opens the gate with a fresh network handle (as after a reconnect).
    pub fn set_open(&self) {
        *self.net.lock().unwrap() = Some(Arc::new(vpnnet::loopback::LoopbackNet::new()));
        self.notify.notify_waiters();
    }
    pub fn set_closed(&self, reason: &str) {
        *self.net.lock().unwrap() = None;
        *self.reason.lock().unwrap() = reason.to_string();
        self.notify.notify_waiters();
    }
}

impl crate::ports::VpnGate for TestGate {
    fn net(&self) -> Option<vpnnet::SharedNet> {
        self.net.lock().unwrap().clone()
    }
    fn closed_reason(&self) -> String {
        if self.net.lock().unwrap().is_some() { String::new() } else { self.reason.lock().unwrap().clone() }
    }
    fn changed(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(self.notify.notified())
    }
}

pub(crate) mod fake_runtime {
    //! An in-memory torrent engine. It records what the supervisor asked for
    //! and never touches the network.
    use std::{
        path::PathBuf,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use async_trait::async_trait;

    use crate::downloads::{RuntimeFactory, RuntimeFile, RuntimeStats, RuntimeTorrent, TorrentRuntime};

    #[derive(Clone, Debug)]
    pub struct TorrentState {
        pub ready: bool,
        pub info_hash: String,
        pub name: String,
        pub files: Vec<RuntimeFile>,
        pub stats: RuntimeStats,
    }

    impl TorrentState {
        pub fn single(path: &str, length: i64, completed: i64) -> Self {
            Self {
                ready: true,
                info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
                name: "Arrival.2016".into(),
                files: vec![RuntimeFile { index: 0, path: path.into(), length, bytes_completed: completed }],
                stats: RuntimeStats { bytes_read: 0, bytes_written: 0, active_peers: 2, connected_seeders: 1 },
            }
        }
    }

    /// What the fake engine has of its first file, for streaming.
    #[derive(Default)]
    pub struct FakeStream {
        /// Bytes readable from the start.
        pub buffered: u64,
        /// Everything after the start is readable too.
        pub tail_ready: bool,
        pub focus: Vec<(usize, u64)>,
        pub stopped: bool,
    }

    /// The byte a fake file holds at `position`.
    pub fn fake_byte(position: u64) -> u8 {
        (position % 251) as u8
    }

    pub struct FakeTorrent {
        pub stream: Mutex<FakeStream>,
        pub state: Mutex<TorrentState>,
        pub started: Mutex<Vec<Vec<usize>>>,
        pub dropped: AtomicBool,
        pub checking: AtomicBool,
    }

    impl FakeTorrent {
        pub fn is_dropped(&self) -> bool {
            self.dropped.load(Ordering::SeqCst)
        }
        pub fn complete(&self) {
            for file in &mut self.state.lock().unwrap().files {
                file.bytes_completed = file.length;
            }
        }
    }

    #[async_trait]
    impl RuntimeTorrent for FakeTorrent {
        fn ready(&self) -> bool {
            self.state.lock().unwrap().ready
        }
        fn info_hash(&self) -> String {
            self.state.lock().unwrap().info_hash.clone()
        }
        fn name(&self) -> String {
            self.state.lock().unwrap().name.clone()
        }
        fn metainfo(&self) -> anyhow::Result<Vec<u8>> {
            Ok(b"metainfo".to_vec())
        }
        fn checking(&self) -> bool {
            self.checking.load(Ordering::SeqCst)
        }
        fn files(&self) -> Vec<RuntimeFile> {
            self.state.lock().unwrap().files.clone()
        }
        fn stats(&self) -> RuntimeStats {
            self.state.lock().unwrap().stats
        }
        async fn start_download(&self, file_indices: &[usize]) -> anyhow::Result<()> {
            self.started.lock().unwrap().push(file_indices.to_vec());
            Ok(())
        }
        fn stream_from(&self, file_index: usize, offset: u64) {
            self.stream.lock().unwrap().focus.push((file_index, offset));
        }
        fn stop_streaming(&self) {
            self.stream.lock().unwrap().stopped = true;
        }
        fn available_from(&self, file_index: usize, offset: u64) -> u64 {
            let length = self.state.lock().unwrap().files.get(file_index).map_or(0, |file| file.length.max(0) as u64);
            let stream = self.stream.lock().unwrap();
            if stream.tail_ready && offset >= stream.buffered { length.saturating_sub(offset) } else { stream.buffered.min(length).saturating_sub(offset) }
        }
        async fn read_file(&self, file_index: usize, offset: u64, max_len: usize) -> anyhow::Result<Vec<u8>> {
            let available = self.available_from(file_index, offset).min(max_len as u64);
            anyhow::ensure!(available > 0, "nothing downloaded at this position");
            Ok((offset..offset + available).map(fake_byte).collect())
        }
        async fn drop_torrent(&self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    pub struct FakeRuntime {
        pub checking: AtomicBool,
        pub net: vpnnet::SharedNet,
        pub data_dir: PathBuf,
        pub closed: AtomicBool,
        pub magnets: Mutex<Vec<String>>,
        pub metainfos: Mutex<Vec<Vec<u8>>>,
        pub torrents: Mutex<Vec<Arc<FakeTorrent>>>,
        template: TorrentState,
    }

    impl FakeRuntime {
        pub fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
        pub fn torrent(&self) -> Arc<FakeTorrent> {
            self.torrents.lock().unwrap().last().expect("a torrent was added").clone()
        }
        fn add(&self) -> anyhow::Result<Arc<dyn RuntimeTorrent>> {
            anyhow::ensure!(!self.is_closed(), "runtime is closed");
            let torrent = Arc::new(FakeTorrent { stream: Mutex::default(), state: Mutex::new(self.template.clone()), started: Mutex::default(), dropped: AtomicBool::new(false), checking: AtomicBool::new(self.checking.load(Ordering::SeqCst)) });
            self.torrents.lock().unwrap().push(torrent.clone());
            Ok(torrent)
        }
    }

    #[async_trait]
    impl TorrentRuntime for FakeRuntime {
        async fn add_magnet(&self, magnet: &str) -> anyhow::Result<Arc<dyn RuntimeTorrent>> {
            self.magnets.lock().unwrap().push(magnet.to_string());
            self.add()
        }
        async fn add_metainfo(&self, metainfo: &[u8]) -> anyhow::Result<Arc<dyn RuntimeTorrent>> {
            self.metainfos.lock().unwrap().push(metainfo.to_vec());
            self.add()
        }
        async fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    /// Creates [`FakeRuntime`]s whose torrents start from `template`.
    pub struct FakeFactory {
        pub template: Mutex<TorrentState>,
        pub created: Mutex<Vec<Arc<FakeRuntime>>>,
        /// New torrents start by checking what is on disk.
        pub checking: AtomicBool,
    }

    impl FakeFactory {
        pub fn new(template: TorrentState) -> Arc<Self> {
            Arc::new(Self { template: Mutex::new(template), created: Mutex::default(), checking: AtomicBool::new(false) })
        }
        pub fn count(&self) -> usize {
            self.created.lock().unwrap().len()
        }
        pub fn runtime(&self) -> Arc<FakeRuntime> {
            self.created.lock().unwrap().last().expect("a runtime was created").clone()
        }
    }

    #[async_trait]
    impl RuntimeFactory for FakeFactory {
        async fn create(&self, net: vpnnet::SharedNet, data_dir: PathBuf) -> anyhow::Result<Arc<dyn TorrentRuntime>> {
            let runtime = Arc::new(FakeRuntime {
                net,
                data_dir,
                closed: AtomicBool::new(false),
                checking: AtomicBool::new(self.checking.load(Ordering::SeqCst)),
                magnets: Mutex::default(),
                metainfos: Mutex::default(),
                torrents: Mutex::default(),
                template: self.template.lock().unwrap().clone(),
            });
            self.created.lock().unwrap().push(runtime.clone());
            Ok(runtime)
        }
    }
}
