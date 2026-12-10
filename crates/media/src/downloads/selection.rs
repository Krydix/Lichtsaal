//! Chooses which files of a torrent belong to a request.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;
use sha2::{Digest, Sha256};

use super::runtime::RuntimeFile;
use crate::app::{DownloadFile, MediaRequest, ScopeKind};

const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "avi", "m4v", "ts", "mov", "wmv"];

static UNWANTED_VIDEO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[._ /-])(sample|trailer|featurette|extras?)([._ /-]|$)").expect("static regex is valid"));

fn is_video(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, extension)| VIDEO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// The selected paths and a snapshot of every file. Fails when a path is
/// unsafe or nothing in the torrent is a media file for the request's scope.
pub(crate) fn wanted_files(download_id: &str, request: &MediaRequest, files: &[RuntimeFile]) -> Result<(HashSet<String>, Vec<DownloadFile>), String> {
    if files.iter().any(|file| !safe_torrent_path(&file.path)) {
        // The path itself is untrusted input; it is not echoed.
        return Err("torrent contains an unsafe file path".to_string());
    }
    let candidates: Vec<&RuntimeFile> = files.iter().filter(|file| is_video(&file.path) && !UNWANTED_VIDEO_NAME.is_match(&file.path)).collect();
    let mut selected = HashSet::new();
    match request.scope.kind {
        ScopeKind::Movie => {
            if let Some(file) = largest_file(&candidates) {
                selected.insert(file.path.clone());
            }
        }
        ScopeKind::Episode => {
            if let (Some(season), Some(episode)) = (request.scope.season, request.scope.episode) {
                let pattern = Regex::new(&format!(r"(?i)s{season:02}e{episode:02}(?:\D|$)")).map_err(|error| error.to_string())?;
                selected.extend(candidates.iter().filter(|file| pattern.is_match(&file.path)).map(|file| file.path.clone()));
            }
            if selected.is_empty()
                && let Some(file) = largest_file(&candidates)
            {
                selected.insert(file.path.clone());
            }
        }
        ScopeKind::Season | ScopeKind::Show => selected.extend(candidates.iter().map(|file| file.path.clone())),
    }
    if selected.is_empty() {
        return Err("torrent does not contain a selectable media file".to_string());
    }
    let snapshot = files
        .iter()
        .map(|file| DownloadFile {
            id: stable_file_id(download_id, &file.path),
            download_id: download_id.to_string(),
            path: file.path.clone(),
            length: file.length,
            completed_bytes: file.bytes_completed,
            selected: selected.contains(&file.path),
        })
        .collect();
    Ok((selected, snapshot))
}

/// The largest file; ties go to the lexicographically smallest path.
fn largest_file<'a>(files: &[&'a RuntimeFile]) -> Option<&'a RuntimeFile> {
    files.iter().copied().reduce(|best, file| {
        if file.length > best.length || (file.length == best.length && file.path < best.path) { file } else { best }
    })
}

/// A relative, already-clean, slash-separated path that stays inside its
/// root.
pub(crate) fn safe_torrent_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\0')
        && !value.contains('\\')
        && !value.starts_with('/')
        && value.split('/').all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// A file id that survives restarts: hex of the first 16 bytes of
/// `sha256(download id, NUL, path)`.
pub(crate) fn stable_file_id(download_id: &str, path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(download_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(path.as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::RequestScope;

    pub(crate) fn file(index: usize, path: &str, length: i64) -> RuntimeFile {
        RuntimeFile { index, path: path.into(), length, bytes_completed: 0 }
    }

    fn request(scope: RequestScope) -> MediaRequest {
        MediaRequest { scope, ..crate::testutil::blank_request() }
    }

    #[test]
    fn selects_expected_video_for_scope() {
        let files = [
            file(0, "Arrival.2016/sample.mkv", 200),
            file(1, "Arrival.2016/Arrival.2016.1080p.mkv", 2_000),
            file(2, "Arrival.2016/Arrival.2016.720p.mp4", 1_000),
            file(3, "Arrival.2016/readme.txt", 10),
            file(4, "Arrival.2016/Extras/Making.Of.mkv", 5_000),
        ];
        let (selected, snapshots) = wanted_files("download", &request(RequestScope::movie()), &files).unwrap();
        assert_eq!(selected, HashSet::from(["Arrival.2016/Arrival.2016.1080p.mkv".to_string()]));
        assert_eq!(snapshots.len(), files.len());
        assert!(snapshots[1].selected && !snapshots[3].selected && !snapshots[4].selected);
        assert_eq!(snapshots[1].id, stable_file_id("download", "Arrival.2016/Arrival.2016.1080p.mkv"));
        assert_eq!(snapshots[1].id.len(), 32);
        assert_ne!(snapshots[1].id, stable_file_id("other", "Arrival.2016/Arrival.2016.1080p.mkv"));
    }

    #[test]
    fn selects_matching_episode_or_whole_season() {
        let files = [file(0, "Show.S01E01.mkv", 900), file(1, "Show.S01E02.MKV", 800), file(2, "Show.S01E03.mkv", 1_000), file(3, "Show.S01E020.mkv", 2_000)];
        let (selected, _) = wanted_files("download", &request(RequestScope::episode(1, 2)), &files).unwrap();
        assert_eq!(selected, HashSet::from(["Show.S01E02.MKV".to_string()]));
        // No file names the episode: fall back to the largest video.
        let (fallback, _) = wanted_files("download", &request(RequestScope::episode(4, 4)), &files).unwrap();
        assert_eq!(fallback, HashSet::from(["Show.S01E020.mkv".to_string()]));
        let (season, _) = wanted_files("download", &request(RequestScope::season(1)), &files).unwrap();
        assert_eq!(season.len(), 4);
        let tie = [file(0, "b.mkv", 5), file(1, "a.mkv", 5)];
        let (first, _) = wanted_files("download", &request(RequestScope::movie()), &tie).unwrap();
        assert_eq!(first, HashSet::from(["a.mkv".to_string()]));
    }

    #[test]
    fn rejects_unsafe_or_non_video_payloads() {
        let movie = request(RequestScope::movie());
        for unsafe_path in ["../escape.mkv", "/abs.mkv", "a/../b.mkv", "a//b.mkv", "a\\b.mkv", "./a.mkv", "a/./b.mkv", "", "a\0.mkv", "a/"] {
            let error = wanted_files("download", &movie, &[file(0, unsafe_path, 100)]).unwrap_err();
            assert!(error.contains("unsafe") && !error.contains("escape"), "{unsafe_path}: {error}");
        }
        assert!(wanted_files("download", &movie, &[file(0, "installer.exe", 100)]).is_err());
        assert!(wanted_files("download", &movie, &[file(0, "mkv", 100)]).is_err());
        assert!(wanted_files("download", &movie, &[file(0, "Movie.Sample.mkv", 100)]).is_err());
        assert!(wanted_files("download", &movie, &[]).is_err());
    }
}
