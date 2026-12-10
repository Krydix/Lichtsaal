//! Verified library import and library-scan workflow.

use chrono::Duration;

use super::{service::*, types::*};
use crate::{
    error::{AppError, AppResult},
    events::Event,
};

const SCANNER_ACTOR: &str = "system:kodi-scanner";

/// Everything the importer needs for one completed download.
#[derive(Debug, Clone)]
pub struct PreparedImport {
    pub media_import: MediaImport,
    pub download: Download,
    pub request: MediaRequest,
    pub candidate: ReleaseCandidate,
}

impl Service {
    pub async fn prepare_media_import(&self, download_id: &str, library_root: &str) -> AppResult<PreparedImport> {
        let download = self.inner.store.get_download(download_id.trim().to_string()).await?;
        if download.state != DownloadState::Completed {
            return Err(AppError::Conflict(format!("download in {:?} cannot be imported", download.state.as_str())));
        }
        let request = self.get_request(&download.request_id).await?;
        if !matches!(
            request.status,
            RequestStatus::Verifying | RequestStatus::Importing | RequestStatus::KodiScanning
        ) {
            return Err(AppError::Conflict(format!("request in {:?} cannot be imported", request.status.as_str())));
        }
        let candidate = self.inner.store.get_release_candidate(download.candidate_id.clone()).await?;
        let media_import = match self.inner.store.get_media_import_for_download(download.id.clone()).await {
            Ok(existing) => existing,
            Err(AppError::NotFound) => {
                let library_root = library_root.trim();
                if library_root.is_empty() {
                    return Err(AppError::invalid("library root is required"));
                }
                let now = self.now();
                self.inner
                    .store
                    .create_media_import(MediaImport {
                        id: new_id(),
                        request_id: request.id.clone(),
                        download_id: download.id.clone(),
                        state: ImportState::Verifying,
                        mode: TRANSFER_MODE_HARDLINK.to_string(),
                        error: String::new(),
                        files: Vec::new(),
                        created_at: now,
                        completed_at: None,
                        updated_at: now,
                        library_root: library_root.to_string(),
                    })
                    .await?
            }
            Err(error) => return Err(error),
        };
        Ok(PreparedImport { media_import, download, request, candidate })
    }

    pub async fn save_media_import(&self, mut media_import: MediaImport, files: Option<Vec<ImportFile>>) -> AppResult<()> {
        media_import.updated_at = self.now();
        self.inner.store.update_media_import(media_import, files).await
    }

    /// Persists an import state change and mirrors it onto the request.
    pub async fn mark_media_import_state(
        &self,
        mut media_import: MediaImport,
        files: Option<Vec<ImportFile>>,
        state: ImportState,
        reason: &str,
    ) -> AppResult<()> {
        let now = self.now();
        media_import.state = state;
        media_import.error = reason.trim().to_string();
        media_import.updated_at = now;
        if state == ImportState::Completed && media_import.completed_at.is_none() {
            media_import.completed_at = Some(now);
        }
        let (request_id, error) = (media_import.request_id.clone(), media_import.error.clone());
        self.inner.store.update_media_import(media_import, files).await?;
        let request = self.get_request(&request_id).await?;
        if request.status == RequestStatus::Cancelled {
            return Ok(());
        }
        let (next, event_type) = match state {
            ImportState::Importing => (RequestStatus::Importing, "request.importing"),
            ImportState::Completed => (RequestStatus::KodiScanning, "request.kodi_scanning"),
            ImportState::Failed => (RequestStatus::Failed, "request.failed"),
            _ => return Ok(()),
        };
        if request.status == next && request.error == error {
            return Ok(());
        }
        self.transition_request(request, next, event_type, "system:media-importer", "", &error).await?;
        Ok(())
    }

    pub async fn list_media_imports(&self, request_id: &str, limit: i64) -> AppResult<Vec<MediaImport>> {
        let request_id = request_id.trim();
        if !request_id.is_empty() {
            self.get_request(request_id).await?;
        }
        let limit = if (1..=500).contains(&limit) { limit } else { 100 };
        self.inner.store.list_media_imports(request_id.to_string(), limit).await
    }

    pub async fn get_media_import(&self, id: &str) -> AppResult<MediaImport> {
        self.inner.store.get_media_import(id.trim().to_string()).await
    }

    /// Queues the library scan for a completed import (idempotent).
    pub async fn ensure_kodi_scan(&self, media_import: &MediaImport) -> AppResult<KodiScan> {
        if media_import.state != ImportState::Completed {
            return Err(AppError::Conflict(format!("import in {:?} cannot be scanned", media_import.state.as_str())));
        }
        let request = self.get_request(&media_import.request_id).await?;
        if request.status != RequestStatus::KodiScanning && request.status != RequestStatus::Seeding {
            return Err(AppError::Conflict(format!("request in {:?} cannot be scanned", request.status.as_str())));
        }
        let now = self.now();
        let scan = KodiScan {
            id: new_id(),
            request_id: request.id.clone(),
            import_id: media_import.id.clone(),
            state: KodiScanState::Pending,
            attempts: 0,
            available_at: now,
            last_error: String::new(),
            kodi_item_type: String::new(),
            kodi_item_id: 0,
            created_at: now,
            scan_started_at: None,
            lease_expires_at: None,
            completed_at: None,
            updated_at: now,
            lease_owner: String::new(),
        };
        let event = Event::new(new_id(), "kodi.scan.queued", &request.id, "", SCANNER_ACTOR, now, &scan)?;
        let (stored, stored_event) = self.inner.store.create_kodi_scan(scan, event).await?;
        self.publish(stored_event);
        Ok(stored)
    }

    pub async fn claim_kodi_scan(&self, worker_id: &str, lease: std::time::Duration) -> AppResult<KodiScan> {
        let now = self.now();
        let lease = Duration::from_std(lease).unwrap_or_else(|_| Duration::seconds(30));
        self.inner.store.claim_kodi_scan(worker_id.trim().to_string(), now, now + lease).await
    }

    pub async fn kodi_scan_task(&self, scan: &KodiScan) -> AppResult<KodiScanTask> {
        let request = self.get_request(&scan.request_id).await?;
        let media_import = self.inner.store.get_media_import(scan.import_id.clone()).await?;
        let relative_paths: Vec<String> =
            media_import.files.iter().filter(|file| file.linked).map(|file| file.relative_path.clone()).collect();
        if relative_paths.is_empty() {
            return Err(AppError::invalid("completed import has no linked library paths"));
        }
        Ok(KodiScanTask {
            scan: scan.clone(),
            media: request.media,
            external_ids: request.external_ids,
            title: request.title,
            scope: request.scope,
            relative_paths,
        })
    }

    pub async fn reschedule_kodi_scan(
        &self,
        mut scan: KodiScan,
        worker_id: &str,
        reason: &str,
        delay: std::time::Duration,
    ) -> AppResult<()> {
        let now = self.now();
        scan.state = KodiScanState::Reconciling;
        scan.available_at = now + Duration::from_std(delay).unwrap_or_else(|_| Duration::seconds(10));
        scan.last_error = reason.trim().to_string();
        scan.updated_at = now;
        self.update_kodi_scan(scan, worker_id, "kodi.scan.waiting").await
    }

    pub async fn complete_kodi_scan(&self, mut scan: KodiScan, worker_id: &str, item_type: &str, item_id: i64) -> AppResult<()> {
        let now = self.now();
        scan.state = KodiScanState::Completed;
        scan.available_at = now;
        scan.last_error.clear();
        scan.kodi_item_type = item_type.trim().to_string();
        scan.kodi_item_id = item_id;
        scan.completed_at = Some(now);
        scan.updated_at = now;
        let request_id = scan.request_id.clone();
        self.update_kodi_scan(scan, worker_id, "kodi.scan.completed").await?;
        self.mark_request_available(&request_id).await
    }

    pub async fn fail_kodi_scan(&self, mut scan: KodiScan, worker_id: &str, reason: &str) -> AppResult<()> {
        let now = self.now();
        scan.state = KodiScanState::Failed;
        scan.available_at = now;
        scan.last_error = reason.trim().to_string();
        scan.updated_at = now;
        let (request_id, error) = (scan.request_id.clone(), scan.last_error.clone());
        self.update_kodi_scan(scan, worker_id, "kodi.scan.failed").await?;
        let request = self.get_request(&request_id).await?;
        if request.status.is_terminal() {
            return Ok(());
        }
        self.transition_request(request, RequestStatus::Failed, "request.failed", SCANNER_ACTOR, "", &error).await?;
        Ok(())
    }

    /// Finishes requests whose scan completed but whose final transition was
    /// interrupted (for example by a restart).
    pub async fn reconcile_completed_kodi_scans(&self) -> AppResult<()> {
        for scan in self.inner.store.list_kodi_scans_for_reconciliation().await? {
            match self.mark_request_available(&scan.request_id).await {
                Ok(()) | Err(AppError::Conflict(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub async fn list_kodi_scans(&self, request_id: &str, limit: i64) -> AppResult<Vec<KodiScan>> {
        let request_id = request_id.trim();
        if !request_id.is_empty() {
            self.get_request(request_id).await?;
        }
        let limit = if (1..=500).contains(&limit) { limit } else { 100 };
        self.inner.store.list_kodi_scans(request_id.to_string(), limit).await
    }

    async fn update_kodi_scan(&self, scan: KodiScan, worker_id: &str, event_type: &str) -> AppResult<()> {
        let event = Event::new(new_id(), event_type, &scan.request_id, "", worker_id, scan.updated_at, &scan)?;
        let stored = self.inner.store.update_kodi_scan(scan, worker_id.trim().to_string(), event).await?;
        self.publish(Some(stored));
        Ok(())
    }

    async fn mark_request_available(&self, request_id: &str) -> AppResult<()> {
        let request = self.get_request(request_id).await?;
        if request.status == RequestStatus::Available {
            return Ok(());
        }
        if request.status != RequestStatus::KodiScanning && request.status != RequestStatus::Seeding {
            return Err(AppError::Conflict(format!("request in {:?} cannot become available", request.status.as_str())));
        }
        self.transition_request(request, RequestStatus::Available, "request.available", SCANNER_ACTOR, "", "").await?;
        Ok(())
    }
}
