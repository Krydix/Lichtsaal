//! One polling step for one torrent: read the engine, apply policy, persist.

use chrono::{DateTime, Utc};

use super::{
    runtime::RuntimeFile,
    selection::{stable_file_id, wanted_files},
    supervisor::{Managed, SharedManaged, Supervisor},
};
use crate::{
    app::{Download, DownloadFile, DownloadState, RequestStatus},
    error::{AppError, AppResult},
};

/// A finished torrent only shares; its numbers are saved this often.
const SAVE_SEEDING_EVERY: chrono::Duration = chrono::Duration::seconds(10);

impl Supervisor {
    /// A release that does not work. Another one takes its place when nobody
    /// chose this one; otherwise the download fails with `reason`.
    async fn give_up(&self, run_id: u64, managed: &Managed, download: Download, files: Option<Vec<DownloadFile>>, reason: &str) -> AppResult<()> {
        let service = &self.inner.service;
        let replaced = service.start_next_release(&download.request_id, reason).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not switch to another release");
            false
        });
        let info_hash = managed.torrent.info_hash();
        if !replaced {
            service.mark_download_state(download, files, DownloadState::Failed, reason).await?;
        }
        self.release(run_id, managed).await;
        if replaced && !service.store().payload_in_use(info_hash.clone()).await.unwrap_or(true) {
            // Not awaited here: it looks at every managed torrent, and this one is locked.
            let supervisor = self.clone();
            tokio::spawn(async move { supervisor.remove_payload(&info_hash).await });
        }
        Ok(())
    }

    async fn release(&self, run_id: u64, managed: &Managed) {
        managed.torrent.drop_torrent().await;
        self.remove_managed(run_id, &managed.download.id);
    }

    pub(super) async fn update_managed(&self, run_id: u64, managed: &SharedManaged) -> AppResult<()> {
        let mut managed = managed.lock().await;
        if !self.is_current(run_id) {
            return Err(AppError::Cancelled);
        }
        let service = &self.inner.service;
        let mut latest = service.get_download(&managed.download.id).await?;
        managed.download = latest.clone();
        if !latest.state.is_resumable() {
            self.release(run_id, &managed).await;
            return Ok(());
        }
        let now = self.now();
        if !managed.torrent.ready() {
            if elapsed(managed.attached_at, now) >= self.inner.config.metadata_timeout {
                latest.download_rate = 0;
                latest.upload_rate = 0;
                self.give_up(run_id, &managed, latest, None, "torrent metadata was not found before the timeout").await?;
            }
            return Ok(());
        }
        let request = service.get_request(&latest.request_id).await?;
        if request.status == RequestStatus::Cancelled {
            self.release(run_id, &managed).await;
            return Ok(());
        }
        if self.seeding_expired(&latest) {
            self.stop_seeding(latest).await?;
            self.release(run_id, &managed).await;
            return Ok(());
        }
        // Asked before the files: once the check is over, the files are right.
        let mut checking = managed.torrent.checking();
        let mut runtime_files = managed.torrent.files();
        if !selection_matches_runtime(&managed.selected, &runtime_files) {
            match wanted_files(&latest.id, &request, &runtime_files) {
                Ok((selected, _)) => managed.selected = selected,
                Err(reason) => {
                    return self.give_up(run_id, &managed, latest, None, &reason).await;
                }
            }
        }
        // Download priorities belong to the runtime handle, not to persisted
        // state: they are applied once per attach, which includes every
        // restart of the application and every VPN reconnect.
        if !managed.selection_started {
            let indices: Vec<usize> = runtime_files.iter().filter(|file| managed.selected.contains(&file.path)).map(|file| file.index).collect();
            managed.torrent.start_download(&indices).await.map_err(|_| AppError::invalid("torrent engine could not start the selected files"))?;
            managed.selection_started = true;
            checking = managed.torrent.checking();
            runtime_files = managed.torrent.files();
        }
        let export_metainfo = !managed.metainfo_saved;
        if export_metainfo {
            latest.metainfo = managed.torrent.metainfo().map_err(|_| AppError::invalid("torrent engine could not export metainfo"))?;
        }
        latest.info_hash = managed.torrent.info_hash();
        latest.name = managed.torrent.name();
        latest.download_path = self.inner.config.data_dir.join(&latest.info_hash).to_string_lossy().into_owned();
        let (files, total, completed) = snapshot_files(&latest.id, &runtime_files, &managed.selected);
        // While data on disk is being checked the engine reports less than
        // there is. What was known before stays, and nothing counts as a stall.
        let files = (!checking || latest.files.is_empty()).then_some(files);
        let completed = if checking { latest.completed_bytes.min(total) } else { completed };
        if checking {
            managed.last_progress_at = now;
        }
        latest.total_bytes = total;
        latest.completed_bytes = completed;
        latest.progress = if total > 0 { completed as f64 / total as f64 } else { 0.0 };
        let stats = managed.torrent.stats();
        let seconds = (now - managed.last_sample).num_milliseconds() as f64 / 1000.0;
        if seconds > 0.0 {
            latest.download_rate = nonnegative_rate(stats.bytes_read - managed.last_stats.bytes_read, seconds);
            latest.upload_rate = nonnegative_rate(stats.bytes_written - managed.last_stats.bytes_written, seconds);
        }
        managed.last_stats = stats;
        managed.last_sample = now;
        latest.peers = stats.active_peers;
        latest.seeders = stats.connected_seeders;
        latest.error.clear();
        if latest.completed_bytes > managed.last_completed_bytes {
            managed.last_progress_at = now;
        }
        managed.last_completed_bytes = latest.completed_bytes;
        let complete = !checking && latest.total_bytes > 0 && latest.completed_bytes >= latest.total_bytes;
        let stall = self.inner.config.stall_timeout;
        if !complete && latest.total_bytes > 0 && !stall.is_zero() && elapsed(managed.last_progress_at, now) >= stall {
            latest.download_rate = 0;
            latest.upload_rate = 0;
            let reason = format!("torrent received no data for {}; its reported peers may be unavailable", human_duration(stall));
            return self.give_up(run_id, &managed, latest, files, &reason).await;
        }
        managed.download = latest.clone();
        // A teardown that began while this step was reading the engine must
        // not be followed by a write that claims the torrent is active.
        if !self.is_current(run_id) {
            return Err(AppError::Cancelled);
        }
        if latest.state == DownloadState::Completed && complete && !export_metainfo && now - managed.last_saved < SAVE_SEEDING_EVERY {
            return Ok(());
        }
        managed.last_saved = now;
        let saved = match latest.state {
            DownloadState::Completed => service.save_download_progress(latest, files).await,
            DownloadState::Downloading if complete => service.mark_download_state(latest, files, DownloadState::Completed, "").await,
            _ if complete => {
                // Payload that was already on disk is complete the first time
                // it is observed. The request still has to pass through
                // `downloading`, the only state that may lead to `verifying`.
                service.mark_download_state(latest.clone(), files.clone(), DownloadState::Downloading, "").await?;
                let started = service.get_download(&latest.id).await?;
                latest.started_at = started.started_at;
                latest.state = started.state;
                service.mark_download_state(latest, files, DownloadState::Completed, "").await
            }
            DownloadState::Downloading => service.save_download_progress(latest, files).await,
            _ => service.mark_download_state(latest, files, DownloadState::Downloading, "").await,
        };
        managed.metainfo_saved |= saved.is_ok();
        saved
    }
}

fn elapsed(since: DateTime<Utc>, now: DateTime<Utc>) -> std::time::Duration {
    (now - since).to_std().unwrap_or_default()
}

/// `20m0s`-style rendering, like Go's `time.Duration`.
fn human_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    match (seconds / 3600, seconds % 3600 / 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m{seconds}s"),
        (hours, minutes, seconds) => format!("{hours}h{minutes}m{seconds}s"),
    }
}

/// A persisted selection is reused only while every selected path still
/// exists in the torrent.
fn selection_matches_runtime(selected: &std::collections::HashSet<String>, files: &[RuntimeFile]) -> bool {
    !selected.is_empty() && selected.iter().all(|path| files.iter().any(|file| &file.path == path))
}

fn snapshot_files(download_id: &str, files: &[RuntimeFile], selected: &std::collections::HashSet<String>) -> (Vec<DownloadFile>, i64, i64) {
    let (mut total, mut completed) = (0i64, 0i64);
    let snapshot = files
        .iter()
        .map(|file| {
            let is_selected = selected.contains(&file.path);
            if is_selected {
                total += file.length;
                completed += file.bytes_completed.clamp(0, file.length.max(0));
            }
            DownloadFile {
                id: stable_file_id(download_id, &file.path),
                download_id: download_id.to_string(),
                path: file.path.clone(),
                length: file.length,
                completed_bytes: file.bytes_completed,
                selected: is_selected,
            }
        })
        .collect();
    (snapshot, total, completed)
}

fn nonnegative_rate(delta: i64, seconds: f64) -> i64 {
    if delta <= 0 || seconds <= 0.0 { 0 } else { (delta as f64 / seconds) as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(human_duration(std::time::Duration::from_secs(20 * 60)), "20m0s");
        assert_eq!(human_duration(std::time::Duration::from_secs(45)), "45s");
        assert_eq!(human_duration(std::time::Duration::from_secs(3_725)), "1h2m5s");
        assert_eq!(nonnegative_rate(1_000, 2.0), 500);
        assert_eq!(nonnegative_rate(-5, 2.0), 0);
        let files = [
            RuntimeFile { index: 0, path: "a.mkv".into(), length: 100, bytes_completed: 150 },
            RuntimeFile { index: 1, path: "b.txt".into(), length: 10, bytes_completed: 10 },
        ];
        let selected = std::collections::HashSet::from(["a.mkv".to_string()]);
        let (snapshot, total, completed) = snapshot_files("d", &files, &selected);
        assert_eq!((total, completed, snapshot.len()), (100, 100, 2));
        assert!(selection_matches_runtime(&selected, &files));
        assert!(!selection_matches_runtime(&std::collections::HashSet::new(), &files));
        assert!(!selection_matches_runtime(&std::collections::HashSet::from(["gone.mkv".to_string()]), &files));
    }
}
