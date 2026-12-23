use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool, atomic::Ordering},
};

use super::*;
use crate::{app::*, store::Store, testutil::*};

pub(crate) struct Fixture {
    pub directory: tempfile::TempDir,
    pub store: Store,
    pub service: Service,
    pub download: Download,
    pub source: PathBuf,
    pub library_root: PathBuf,
    pub content: Vec<u8>,
}

const WANTED_RELATIVE: &str = "Movies/Arrival (2016) {tmdb=329865}/Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv";

pub(crate) async fn movie_fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    // Canonical so that host-path assertions compare like with like.
    let root = std::fs::canonicalize(directory.path()).unwrap();
    let store = open_store(&root).await;
    let searcher = FixtureSearcher {
        parsed: ParsedRelease { title: "Arrival".into(), kind: RELEASE_KIND_MOVIE.into(), year: 2016, resolution: "1080p".into(), source: "web-dl".into(), ..Default::default() },
        ..FixtureSearcher::default()
    };
    let service = service_with_searcher(&store, searcher);
    let selected = selected_request(&service, movie_command("329865", "Arrival")).await;
    let mut download = selected.download;
    download.info_hash = "a".repeat(40);
    let payload_root = root.join("torrents").join(&download.info_hash);
    download.download_path = payload_root.to_string_lossy().into_owned();
    let relative = "Arrival.2016/Arrival.2016.1080p.WEB-DL.mkv";
    let source = payload_root.join(relative);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let content = b"local torrent payload fixture".to_vec();
    std::fs::write(&source, &content).unwrap();
    let files = vec![DownloadFile {
        id: "payload-file".into(),
        download_id: download.id.clone(),
        path: relative.into(),
        length: content.len() as i64,
        completed_bytes: content.len() as i64,
        selected: true,
    }];
    download.total_bytes = content.len() as i64;
    download.completed_bytes = content.len() as i64;
    service.mark_download_state(download.clone(), Some(files.clone()), DownloadState::Downloading, "").await.unwrap();
    let download = service.get_download(&download.id).await.unwrap();
    service.mark_download_state(download.clone(), Some(files), DownloadState::Completed, "").await.unwrap();
    let download = service.get_download(&download.id).await.unwrap();
    Fixture { library_root: root.join("library"), directory, store, service, download, source, content }
}

impl Fixture {
    pub fn processor(&self) -> Processor {
        Processor::new(self.service.clone(), &self.library_root, "Movies", "TV Shows").unwrap()
    }
    async fn imports(&self) -> Vec<MediaImport> {
        self.service.list_media_imports(&self.download.request_id, 10).await.unwrap()
    }
    pub async fn status(&self) -> RequestStatus {
        self.service.get_request(&self.download.request_id).await.unwrap().status
    }
    fn destination(&self) -> PathBuf {
        self.library_root.join(WANTED_RELATIVE)
    }
}

fn same_inode(left: &Path, right: &Path) -> bool {
    same_file::is_same_file(left, right).unwrap()
}

#[tokio::test]
async fn verifies_and_hardlinks_without_changing_seed_payload() {
    let fixture = movie_fixture().await;
    let pending = fixture.store.list_importable_downloads().await.unwrap();
    assert_eq!(pending.iter().map(|download| download.id.as_str()).collect::<Vec<_>>(), [fixture.download.id.as_str()]);
    let processor = fixture.processor();
    processor.process(&fixture.download.id).await.unwrap();

    let imports = fixture.imports().await;
    assert_eq!(imports.len(), 1);
    let media_import = imports[0].clone();
    assert_eq!((media_import.state, media_import.files.len(), media_import.mode.as_str()), (ImportState::Completed, 1, "hardlink"));
    let file = &media_import.files[0];
    assert!(file.verified && file.linked);
    assert_eq!((file.relative_path.as_str(), file.transfer_mode.as_str()), (WANTED_RELATIVE, "hardlink"));
    assert!(same_inode(&fixture.source, &fixture.destination()), "library file does not share the seed payload inode");
    assert_eq!(std::fs::read(&fixture.source).unwrap(), fixture.content);
    assert_eq!(fixture.status().await, RequestStatus::KodiScanning);
    assert!(!fixture.library_root.join(STAGING_DIRECTORY).join(&media_import.id).exists(), "staging directory was left behind");

    let public = serde_json::to_string(&media_import).unwrap();
    assert!(!public.contains(fixture.source.to_str().unwrap()) && !public.contains(fixture.library_root.to_str().unwrap()), "{public}");
    assert!(!public.contains("sourcePath") && !public.contains("destinationPath") && !public.contains("libraryRoot"), "{public}");

    // Restart reconciliation is a no-op.
    processor.process(&fixture.download.id).await.unwrap();
    let mut seeding = fixture.download.clone();
    seeding.upload_rate = 1024;
    let files = seeding.files.clone();
    fixture.service.save_download_progress(seeding, Some(files)).await.expect("seeding progress conflicted with import references");
    let reloaded = fixture.service.get_media_import(&media_import.id).await.unwrap();
    assert_eq!((reloaded.state, reloaded.files.len()), (ImportState::Completed, 1));
    assert!(fixture.store.list_importable_downloads().await.unwrap().is_empty(), "completed import remained pending");
    assert!(same_inode(&fixture.source, &fixture.destination()));
    processor.process_pending().await;
    assert_eq!(fixture.imports().await.len(), 1);
}

#[tokio::test]
async fn a_passing_disk_error_is_retried_and_a_lasting_one_fails_the_request() {
    let fixture = movie_fixture().await;
    // First run: the publishing link fails with a transient error.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    let flaky = fixture.processor().with_linker(Arc::new(move |source: &Path, destination: &Path| {
        if counter.fetch_add(1, Ordering::SeqCst) == 1 { Err(std::io::Error::other("disk hiccup")) } else { std::fs::hard_link(source, destination) }
    }));
    let error = flaky.process(&fixture.download.id).await.unwrap_err().to_string();
    assert!(error.starts_with("import \"Movies/") && !error.contains(fixture.library_root.to_str().unwrap()), "{error}");
    assert!(!fixture.destination().exists());
    let waiting = fixture.imports().await.remove(0);
    assert_eq!((waiting.state, waiting.error.is_empty()), (ImportState::Verifying, false));
    assert!(!fixture.status().await.is_terminal());
    // Not again at once, but the next attempt succeeds.
    flaky.process_pending().await;
    assert!(!fixture.destination().exists());
    flaky.process(&fixture.download.id).await.unwrap();
    assert!(fixture.destination().exists());
    assert_eq!(fixture.status().await, RequestStatus::KodiScanning);

    let fixture = movie_fixture().await;
    let broken = fixture.processor().with_linker(Arc::new(|_: &Path, _: &Path| Err(std::io::Error::other("disk failure"))));
    for _ in 0..MAX_ATTEMPTS {
        assert!(!fixture.status().await.is_terminal());
        broken.process(&fixture.download.id).await.unwrap_err();
    }
    assert_eq!((fixture.imports().await[0].state, fixture.status().await), (ImportState::Failed, RequestStatus::Failed));
    // Someone asks for another attempt.
    fixture.service.retry_request(&fixture.download.request_id, "user:test").await.unwrap();
    fixture.processor().process(&fixture.download.id).await.unwrap();
    assert!(fixture.destination().exists());
}

#[tokio::test]
async fn fails_explicitly_across_filesystems() {
    let fixture = movie_fixture().await;
    let processor = fixture
        .processor()
        .with_linker(Arc::new(|_: &Path, _: &Path| Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))));
    let error = processor.process(&fixture.download.id).await.unwrap_err().to_string();
    assert!(error.contains("different filesystems"), "{error}");
    let imports = fixture.imports().await;
    assert_eq!((imports.len(), imports[0].state), (1, ImportState::Failed));
    assert!(imports[0].error.contains("different filesystems"));
    let request = fixture.service.get_request(&fixture.download.request_id).await.unwrap();
    assert_eq!(request.status, RequestStatus::Failed);
    assert!(!request.error.contains(fixture.directory.path().to_str().unwrap()), "{}", request.error);
    assert!(!fixture.destination().exists());
}

#[tokio::test]
async fn never_overwrites_a_library_collision() {
    let fixture = movie_fixture().await;
    std::fs::create_dir_all(fixture.destination().parent().unwrap()).unwrap();
    std::fs::write(fixture.destination(), b"existing library file").unwrap();
    let error = fixture.processor().process(&fixture.download.id).await.unwrap_err().to_string();
    assert!(error.contains("library collision"), "{error}");
    assert!(!error.contains(fixture.library_root.to_str().unwrap()), "{error}");
    assert_eq!(std::fs::read(fixture.destination()).unwrap(), b"existing library file");
    assert_eq!(std::fs::read(&fixture.source).unwrap(), fixture.content);
    assert_eq!(fixture.imports().await[0].state, ImportState::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancels_before_publishing_the_staged_file() {
    let fixture = movie_fixture().await;
    let (service, request_id) = (fixture.service.clone(), fixture.download.request_id.clone());
    let runtime = tokio::runtime::Handle::current();
    let cancelled = Arc::new(AtomicBool::new(false));
    let processor = fixture.processor().with_linker(Arc::new(move |source: &Path, destination: &Path| {
        let result = std::fs::hard_link(source, destination);
        // The request is cancelled right after the payload was staged.
        if !cancelled.swap(true, Ordering::SeqCst) {
            runtime.block_on(service.cancel_request(&request_id, "user:test", "")).unwrap();
        }
        result
    }));
    let error = processor.process(&fixture.download.id).await.unwrap_err();
    assert!(error.is_conflict(), "{error}");
    assert_eq!(fixture.status().await, RequestStatus::Cancelled);
    let imports = fixture.imports().await;
    assert_eq!((imports.len(), imports[0].state), (1, ImportState::Cancelled));
    assert!(!fixture.destination().exists(), "cancelled import published a library file");
    assert!(!fixture.library_root.join(STAGING_DIRECTORY).join(&imports[0].id).exists());
    assert_eq!(std::fs::read(&fixture.source).unwrap(), fixture.content);
}

#[tokio::test]
async fn validates_configured_library_folders() {
    let fixture = movie_fixture().await;
    let unsafe_folder = Processor::new(fixture.service.clone(), &fixture.library_root, "../movies", "series").err().unwrap().to_string();
    assert!(unsafe_folder.contains("safe relative path"), "{unsafe_folder}");
    assert!(Processor::new(fixture.service.clone(), &fixture.library_root, "movies", "/series").is_err());
    assert!(Processor::new(fixture.service.clone(), Path::new("relative/library"), "movies", "series").is_err());
    assert_eq!(clean_library_folder(" Media\\\\TV Shows/ ").unwrap(), "Media/TV Shows");
    for bad in ["", ".", "..", "a/../b", "/abs"] {
        assert!(clean_library_folder(bad).is_err(), "{bad}");
    }
    let processor = Processor::new(fixture.service.clone(), &fixture.library_root, "movies", "series").unwrap();
    processor.process(&fixture.download.id).await.unwrap();
    let imports = fixture.imports().await;
    assert!(imports[0].files[0].relative_path.starts_with("movies/"), "{:?}", imports[0].files);
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_a_symlink_payload() {
    let fixture = movie_fixture().await;
    let target = fixture.source.parent().unwrap().join("real.mkv");
    std::fs::rename(&fixture.source, &target).unwrap();
    std::os::unix::fs::symlink(&target, &fixture.source).unwrap();
    let error = fixture.processor().process(&fixture.download.id).await.unwrap_err().to_string();
    assert!(error.contains("not a regular file"), "{error}");
    assert_eq!(fixture.imports().await[0].state, ImportState::Failed);
    assert!(!fixture.library_root.exists() || !fixture.destination().exists());
}

#[tokio::test]
async fn payload_changed_after_download_is_rejected() {
    let fixture = movie_fixture().await;
    std::fs::write(&fixture.source, b"short").unwrap();
    let error = fixture.processor().process(&fixture.download.id).await.unwrap_err().to_string();
    assert!(error.contains("payload size changed"), "{error}");
    assert_eq!(fixture.status().await, RequestStatus::Failed);
}
