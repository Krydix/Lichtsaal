//! Verified library import. A completed download is checked, hard-linked
//! into a staging directory inside the library and then published under its
//! final name. The seeding payload is never moved, copied or modified, and
//! an existing library file is never overwritten.

mod files;
mod naming;
#[cfg(test)]
pub(crate) mod tests;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

pub use files::Linker;
use files::*;
use naming::library_relative_paths;

use crate::{
    app::{Download, DownloadFile, ImportFile, ImportState, MediaImport, MediaRequest, PreparedImport, ReleaseCandidate, RequestStatus, Service, TRANSFER_MODE_HARDLINK},
    error::{AppError, AppResult},
};

/// A disk that refuses is asked again this often, over about 20 minutes,
/// before the import fails.
const MAX_ATTEMPTS: u32 = 10;
const STAGING_DIRECTORY: &str = ".lichtsaal-import-staging";

#[derive(Clone)]
pub struct Processor {
    service: Service,
    library_root: PathBuf,
    movies_folder: String,
    series_folder: String,
    interval: Duration,
    link: Arc<Linker>,
    /// Imports that failed for a passing reason: attempts so far and when to look again.
    waiting: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
    /// Set on shutdown so an import in progress stops early.
    stopping: Arc<AtomicBool>,
}

impl Processor {
    /// `library_root` must be absolute; the folders are relative paths
    /// below it.
    pub fn new(service: Service, library_root: &Path, movies_folder: &str, series_folder: &str) -> AppResult<Self> {
        if library_root.as_os_str().is_empty() {
            return Err(AppError::invalid("library root is required"));
        }
        if !library_root.is_absolute() {
            return Err(AppError::invalid("library root must be an absolute path"));
        }
        Ok(Self {
            service,
            library_root: library_root.to_path_buf(),
            movies_folder: clean_library_folder(movies_folder).map_err(|error| AppError::invalid(format!("movies library folder: {error}")))?,
            series_folder: clean_library_folder(series_folder).map_err(|error| AppError::invalid(format!("series library folder: {error}")))?,
            interval: Duration::from_secs(1),
            link: Arc::new(|source: &Path, destination: &Path| std::fs::hard_link(source, destination)),
            waiting: Arc::default(),
            stopping: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval.max(Duration::from_millis(1));
        self
    }

    pub fn with_linker(mut self, link: Arc<Linker>) -> Self {
        self.link = link;
        self
    }

    /// Imports completed downloads until `cancel` fires.
    pub async fn run(self, cancel: CancellationToken) {
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = self.process_pending() => {}
            }
        }
        self.stopping.store(true, Ordering::SeqCst);
    }

    pub async fn process_pending(&self) {
        let downloads = match self.service.store().list_importable_downloads().await {
            Ok(downloads) => downloads,
            Err(AppError::Cancelled) => return,
            Err(error) => {
                tracing::error!(%error, "list importable downloads");
                return;
            }
        };
        for download in downloads {
            if self.waiting.lock().get(&download.id).is_some_and(|(_, at)| Instant::now() < *at) {
                continue;
            }
            match self.process(&download.id).await {
                Ok(()) | Err(AppError::Cancelled | AppError::Conflict(_)) => {}
                Err(error) => tracing::error!(download = %download.id, %error, "import completed torrent"),
            }
        }
    }

    /// Imports one completed download. Safe to repeat: a finished import is
    /// only reconciled, and links that already exist are recognised.
    pub async fn process(&self, download_id: &str) -> AppResult<()> {
        let root = self.library_root.to_string_lossy().into_owned();
        let PreparedImport { mut media_import, download, mut request, candidate } = self.service.prepare_media_import(download_id, &root).await?;
        match media_import.state {
            ImportState::Completed => {
                let files = media_import.files.clone();
                return self.service.mark_media_import_state(media_import, Some(files), ImportState::Completed, "").await;
            }
            ImportState::Cancelled | ImportState::Failed => return Ok(()),
            ImportState::Verifying => {
                let files = match self.verify_and_plan(&media_import, &download, &request, &candidate).await {
                    Ok(files) => files,
                    Err(fault) => return self.fail(media_import, None, fault).await,
                };
                media_import.state = ImportState::Importing;
                media_import.error.clear();
                self.service.mark_media_import_state(media_import.clone(), Some(files.clone()), ImportState::Importing, "").await?;
                media_import.files = files;
                request.status = RequestStatus::Importing;
            }
            ImportState::Importing => {}
        }
        if request.status == RequestStatus::Verifying {
            let files = media_import.files.clone();
            self.service.mark_media_import_state(media_import.clone(), Some(files), ImportState::Importing, "").await?;
        }
        if media_import.files.is_empty() {
            return self.fail(media_import, None, "import plan has no files".into()).await;
        }
        if let Err(fault) = self.validate_plan(&media_import, &download).await {
            let files = media_import.files.clone();
            return self.fail(media_import, Some(files), fault).await;
        }
        match self.link_planned_files(&mut media_import).await {
            Ok(()) => {}
            Err(LinkError::Interrupted(error)) => return Err(error),
            Err(LinkError::Failed(fault)) => {
                let files = media_import.files.clone();
                return self.fail(media_import, Some(files), fault).await;
            }
        }
        let files = media_import.files.clone();
        self.waiting.lock().remove(&media_import.download_id);
        self.service.mark_media_import_state(media_import, Some(files), ImportState::Completed, "").await
    }

    async fn blocking<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T, Fault> {
        tokio::task::spawn_blocking(work).await.map_err(|_| Fault::temporary("import worker stopped unexpectedly"))
    }

    /// Checks that a plan read back from the store still describes the
    /// configured library and the selected, complete payload.
    async fn validate_plan(&self, media_import: &MediaImport, download: &Download) -> Result<(), Fault> {
        if Path::new(&media_import.library_root) != self.library_root {
            return Err("persisted import library root no longer matches the configured library root".into());
        }
        let (media_import, download, root) = (media_import.clone(), download.clone(), self.library_root.clone());
        self.blocking(move || {
            for file in &media_import.files {
                let label = &file.relative_path;
                if file.import_id != media_import.id || !file.verified || file.transfer_mode != TRANSFER_MODE_HARDLINK || !safe_relative_path(label) {
                    return Err(format!("persisted import plan for {label:?} is invalid").into());
                }
                let source = download.files.iter().find(|candidate| candidate.id == file.download_file_id);
                let Some(source) = source.filter(|source| source.selected && source.length == file.length) else {
                    return Err(format!("persisted import source for {label:?} no longer matches the selected download").into());
                };
                if source.completed_bytes != source.length {
                    return Err(Fault::temporary(format!("selected payload {:?} is incomplete", source.path)));
                }
                match safe_payload_path(Path::new(&download.download_path), &source.path) {
                    Ok(path) if path == Path::new(&file.source_path) => {}
                    Err(fault) if fault.temporary => return Err(fault),
                    _ => return Err(format!("persisted import source for {label:?} is invalid").into()),
                }
                if destination_path(&root, label) != Path::new(&file.destination_path) {
                    return Err(format!("persisted import destination for {label:?} is invalid").into());
                }
            }
            Ok(())
        })
        .await?
    }

    async fn verify_and_plan(&self, media_import: &MediaImport, download: &Download, request: &MediaRequest, candidate: &ReleaseCandidate) -> Result<Vec<ImportFile>, Fault> {
        let mut selected: Vec<DownloadFile> = Vec::new();
        for file in download.files.iter().filter(|file| file.selected) {
            if file.length <= 0 || file.completed_bytes != file.length {
                // The engine may still be checking what is on disk.
                return Err(Fault::temporary(format!("selected payload {:?} is incomplete", file.path)));
            }
            selected.push(file.clone());
        }
        if selected.is_empty() {
            return Err("download has no selected payload files".into());
        }
        let relative_paths = library_relative_paths(request, candidate, &selected, &self.movies_folder, &self.series_folder)?;
        let (import_id, payload_root, library_root) = (media_import.id.clone(), PathBuf::from(&download.download_path), self.library_root.clone());
        self.blocking(move || {
            let mut result = Vec::with_capacity(selected.len());
            for file in &selected {
                let source = safe_payload_path(&payload_root, &file.path)?;
                check_payload(&source, file.length).map_err(|fault| fault.context(format!("verify {:?}", file.path)))?;
                let relative = relative_paths.get(&file.id).cloned().ok_or("import plan is incomplete")?;
                let mut identifier = Sha256::new();
                identifier.update(import_id.as_bytes());
                identifier.update([0u8]);
                identifier.update(file.id.as_bytes());
                result.push(ImportFile {
                    id: hex::encode(&identifier.finalize()[..16]),
                    import_id: import_id.clone(),
                    download_file_id: file.id.clone(),
                    destination_path: destination_path(&library_root, &relative).to_string_lossy().into_owned(),
                    relative_path: relative,
                    length: file.length,
                    sha256: String::new(),
                    verified: true,
                    linked: false,
                    transfer_mode: TRANSFER_MODE_HARDLINK.to_string(),
                    source_path: source.to_string_lossy().into_owned(),
                });
            }
            Ok(result)
        })
        .await?
    }

    async fn link_planned_files(&self, media_import: &mut MediaImport) -> Result<(), LinkError> {
        let stage_relative = format!("{STAGING_DIRECTORY}/{}", media_import.id);
        if !safe_relative_path(&stage_relative) {
            return Err(LinkError::Failed("import id is not a safe directory name".into()));
        }
        let library_root = self.library_root.clone();
        let stage_root = {
            let (root, relative) = (library_root.clone(), stage_relative.clone());
            self.blocking(move || ensure_directory(&root, &relative)).await.and_then(|result| result).map_err(LinkError::Failed)?
        };
        let result = self.stage_and_publish(media_import, &stage_root).await;
        let cleanup = stage_root.clone();
        let _ = self.blocking(move || std::fs::remove_dir_all(cleanup)).await;
        result
    }

    async fn stage_and_publish(&self, media_import: &mut MediaImport, stage_root: &Path) -> Result<(), LinkError> {
        // Stage: re-verify every payload and link it under its final
        // relative name inside the staging directory.
        for file in media_import.files.clone() {
            self.check_active(&media_import.request_id).await?;
            let (stage_root, link) = (stage_root.to_path_buf(), self.link.clone());
            self.blocking(move || {
                let label = &file.relative_path;
                let source = Path::new(&file.source_path);
                check_payload(source, file.length).map_err(|fault| fault.context(format!("revalidate {label:?}")))?;
                ensure_directory(&stage_root, parent_of(label))?;
                ensure_hardlink(source, &destination_path(&stage_root, label), label, link.as_ref()).map_err(|fault| fault.context(format!("stage {label:?}")))?;
                Ok(())
            })
            .await
            .and_then(|result| result)
            .map_err(LinkError::Failed)?;
        }

        // Publish: link every staged file to its destination. Nothing is
        // visible in the library before all payloads were staged.
        let mut created: Vec<PathBuf> = Vec::new();
        for index in 0..media_import.files.len() {
            if let Err(error) = self.check_active(&media_import.request_id).await {
                self.rollback(created).await;
                return Err(error);
            }
            let file = media_import.files[index].clone();
            let (stage_root, library_root, link) = (stage_root.to_path_buf(), self.library_root.clone(), self.link.clone());
            let published = self
                .blocking(move || {
                    let label = &file.relative_path;
                    ensure_directory(&library_root, parent_of(label))?;
                    let destination = destination_path(&library_root, label);
                    let was_created = ensure_hardlink(&destination_path(&stage_root, label), &destination, label, link.as_ref())
                        .map_err(|fault| fault.context(format!("import {label:?}")))?;
                    Ok((was_created, destination))
                })
                .await
                .and_then(|result| result);
            match published {
                Ok((true, destination)) => created.push(destination),
                Ok((false, _)) => {}
                Err(fault) => {
                    self.rollback(created).await;
                    return Err(LinkError::Failed(fault));
                }
            }
            media_import.files[index].linked = true;
            if let Err(error) = self.service.save_media_import(media_import.clone(), Some(media_import.files.clone())).await {
                self.rollback(created).await;
                return Err(match error {
                    AppError::Conflict(_) | AppError::Cancelled => LinkError::Interrupted(error),
                    other => LinkError::Failed(Fault::temporary(other.to_string())),
                });
            }
        }
        Ok(())
    }

    async fn rollback(&self, created: Vec<PathBuf>) {
        let _ = self.blocking(move || remove_created_links(&created)).await;
    }

    /// The request must still be importing; a cancelled request must not
    /// gain library files.
    async fn check_active(&self, request_id: &str) -> Result<(), LinkError> {
        if self.stopping.load(Ordering::SeqCst) {
            return Err(LinkError::Interrupted(AppError::Cancelled));
        }
        let request = self.service.get_request(request_id).await.map_err(LinkError::Interrupted)?;
        match request.status {
            RequestStatus::Importing => Ok(()),
            RequestStatus::Cancelled => Err(LinkError::Interrupted(AppError::conflict("request was cancelled"))),
            _ => Err(LinkError::Interrupted(AppError::conflict("request left importing state"))),
        }
    }

    /// Records the failure on the import and its request, then returns it. A
    /// passing failure is only noted: the import runs again a little later,
    /// from the start.
    async fn fail(&self, mut media_import: MediaImport, files: Option<Vec<ImportFile>>, fault: Fault) -> AppResult<()> {
        let Fault { reason, temporary } = fault;
        if temporary {
            let attempts = self.waiting.lock().get(&media_import.download_id).map_or(1, |(attempts, _)| attempts + 1);
            if attempts < MAX_ATTEMPTS {
                let delay = Duration::from_secs((2u64 << attempts).min(5 * 60));
                self.waiting.lock().insert(media_import.download_id.clone(), (attempts, Instant::now() + delay));
                tracing::warn!(import = %media_import.id, %reason, attempts, "import failed for now");
                media_import.state = ImportState::Verifying;
                media_import.error = reason.clone();
                self.service.save_media_import(media_import, files).await?;
                return Err(AppError::Invalid(reason));
            }
        }
        self.waiting.lock().remove(&media_import.download_id);
        match self.service.mark_media_import_state(media_import, files, ImportState::Failed, &reason).await {
            Ok(()) => Err(AppError::Invalid(reason)),
            Err(error @ AppError::Conflict(_)) => Err(error),
            Err(error) => Err(AppError::Invalid(format!("{reason}; {error}"))),
        }
    }
}

enum LinkError {
    /// The import was cancelled or superseded; nothing is recorded.
    Interrupted(AppError),
    /// The import cannot succeed; recorded on the import and the request.
    Failed(Fault),
}

fn destination_path(root: &Path, relative: &str) -> PathBuf {
    relative.split('/').fold(root.to_path_buf(), |path, segment| path.join(segment))
}

fn parent_of(relative: &str) -> &str {
    relative.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// A library folder such as `Movies` or `Media/TV Shows`: relative, without
/// `..`, below the media root.
pub(crate) fn clean_library_folder(value: &str) -> Result<String, &'static str> {
    let normalized = value.trim().replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|segment| !segment.is_empty() && *segment != ".").collect();
    if normalized.starts_with('/') || segments.is_empty() || !segments.iter().all(|part| platform::safe_component(part)) {
        return Err("must be a safe relative path below the media root");
    }
    Ok(segments.join("/"))
}
