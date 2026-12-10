//! Torrent acquisition workflow: download intents and progress snapshots.

use super::{service::*, types::*};
use crate::error::{AppError, AppResult};

impl Service {
    /// Moves a selected request to `fetching_metadata` and returns its
    /// download intent (creating it on first call) with the selected source.
    /// Only called after the caller confirmed the VPN gate is open.
    pub async fn prepare_torrent_acquisition(
        &self,
        request_id: &str,
        candidate_id: &str,
    ) -> AppResult<(Download, ReleaseCandidate)> {
        let mut request = self.get_request(request_id).await?;
        let candidate = self.inner.store.get_release_candidate(candidate_id.trim().to_string()).await?;
        if candidate.request_id != request.id || candidate.id != request.selected_release_id {
            return Err(AppError::NotFound);
        }
        if !candidate.decision.accepted || candidate.download_url.trim().is_empty() {
            return Err(AppError::conflict("selected release is not downloadable"));
        }
        if request.status == RequestStatus::ReleaseSelected {
            request = self.mark_request_awaiting_vpn(&request.id, "VPN gate confirmed; preparing torrent metadata").await?;
        }
        match request.status {
            RequestStatus::AwaitingVpn => {
                request = self
                    .transition_request(
                        request,
                        RequestStatus::FetchingMetadata,
                        "request.fetching_metadata",
                        "system:torrent-engine",
                        "",
                        "",
                    )
                    .await?;
            }
            RequestStatus::FetchingMetadata | RequestStatus::Downloading | RequestStatus::Verifying => {}
            other => {
                return Err(AppError::Conflict(format!("request in {:?} cannot start a torrent", other.as_str())));
            }
        }
        match self.inner.store.get_download_for_request(request.id.clone()).await {
            Ok(download) => return Ok((download, candidate)),
            Err(AppError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let now = self.now();
        let download = Download {
            id: new_id(),
            request_id: request.id.clone(),
            candidate_id: candidate.id.clone(),
            engine: DOWNLOAD_ENGINE.to_string(),
            state: DownloadState::FetchingMetadata,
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
        };
        let download = self.inner.store.create_download(download).await?;
        Ok((download, candidate))
    }

    /// The server-side source (magnet or `.torrent` URL) of a candidate.
    pub async fn torrent_source(&self, candidate_id: &str) -> AppResult<ReleaseCandidate> {
        self.inner.store.get_release_candidate(candidate_id.trim().to_string()).await
    }

    pub async fn save_download_progress(&self, mut download: Download, files: Option<Vec<DownloadFile>>) -> AppResult<()> {
        download.updated_at = self.now();
        self.inner.store.update_download(download, files).await
    }

    /// Persists a download state change and mirrors it onto the request.
    pub async fn mark_download_state(
        &self,
        mut download: Download,
        files: Option<Vec<DownloadFile>>,
        state: DownloadState,
        reason: &str,
    ) -> AppResult<()> {
        let now = self.now();
        let reason = reason.trim();
        download.state = state;
        download.error = reason.to_string();
        download.updated_at = now;
        if state == DownloadState::Downloading && download.started_at.is_none() {
            download.started_at = Some(now);
        }
        if state == DownloadState::Completed && download.completed_at.is_none() {
            download.completed_at = Some(now);
        }
        let request_id = download.request_id.clone();
        self.inner.store.update_download(download, files).await?;
        let request = self.get_request(&request_id).await?;
        if request.status == RequestStatus::Cancelled {
            return Ok(());
        }
        let (next, event_type) = match state {
            DownloadState::Downloading => (RequestStatus::Downloading, "request.downloading"),
            DownloadState::Completed => (RequestStatus::Verifying, "request.verifying"),
            DownloadState::PausedVpn => (RequestStatus::AwaitingVpn, "request.awaiting_vpn"),
            DownloadState::Failed => (RequestStatus::Failed, "request.failed"),
            _ => return Ok(()),
        };
        if request.status == next && request.error == reason {
            return Ok(());
        }
        self.transition_request(request, next, event_type, "system:torrent-engine", "", reason).await?;
        Ok(())
    }

    pub async fn fail_torrent_acquisition(&self, request_id: &str, reason: &str) -> AppResult<()> {
        match self.inner.store.get_download_for_request(request_id.trim().to_string()).await {
            Ok(download) => {
                let files = download.files.clone();
                self.mark_download_state(download, Some(files), DownloadState::Failed, reason).await
            }
            Err(AppError::NotFound) => {
                let request = self.get_request(request_id).await?;
                self.transition_request(
                    request,
                    RequestStatus::Failed,
                    "request.failed",
                    "system:torrent-engine",
                    "",
                    reason.trim(),
                )
                .await?;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub async fn list_downloads(&self, request_id: &str, limit: i64) -> AppResult<Vec<Download>> {
        let request_id = request_id.trim();
        if !request_id.is_empty() {
            self.get_request(request_id).await?;
        }
        let limit = if (1..=500).contains(&limit) { limit } else { 100 };
        self.inner.store.list_downloads(request_id.to_string(), limit).await
    }

    pub async fn get_download(&self, id: &str) -> AppResult<Download> {
        self.inner.store.get_download(id.trim().to_string()).await
    }
}
