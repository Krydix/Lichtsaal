//! Native folder preferences and private snapshots for disconnected media.
use super::*;
use anyhow::{Context, ensure};
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderKind {
    Movies,
    TvShows,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Source {
    kind: FolderKind,
    path: PathBuf,
}

impl Source {
    fn prefix(&self) -> String {
        let kind = match self.kind {
            FolderKind::Movies => "movies",
            FolderKind::TvShows => "tvshows",
        };
        format!("{kind}-{:x}", Sha256::digest(self.path.as_os_str().as_encoded_bytes()))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Folders {
    sources: Vec<Source>,
    pub managed: Option<PathBuf>,
    pub pending: Option<PathBuf>,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl Folders {
    pub fn load(data: &Path) -> Result<Self> {
        let read = platform::files::read_private(&data.join("library-folders.json"), |bytes| serde_json::from_slice(bytes));
        Ok(read?.unwrap_or_default())
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        platform::files::write_private(&data.join("library-folders.json"), &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn add(&mut self, kind: FolderKind, path: &Path, managed: &Path) -> Result<()> {
        let path = path.canonicalize().context("Can't open this folder")?;
        fs::read_dir(&path).context("Can't read this folder")?;
        ensure!(
            path.to_str().is_some() && path.parent().is_some(),
            "Choose a media folder."
        );
        let managed = managed.canonicalize().unwrap_or_else(|_| managed.to_owned());
        ensure!(
            !overlaps(&path, &managed) && self.pending.iter().all(|p| !overlaps(&path, p)),
            "Choose a folder separate from managed storage."
        );
        self.check_separate(&path)?;
        self.sources.push(Source { kind, path });
        Ok(())
    }

    pub fn check_separate(&self, path: &Path) -> Result<()> {
        ensure!(
            self.sources.iter().all(|s| !overlaps(path, &s.path)),
            "This folder overlaps an existing media source."
        );
        Ok(())
    }

    pub fn remove(&mut self, path: &Path) -> Result<()> {
        let index = self
            .sources
            .iter()
            .position(|s| s.path == path)
            .context("Folder already removed.")?;
        self.sources.remove(index);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Status {
    source: Source,
    online: bool,
    count: usize,
}

impl LocalPlayer {
    pub async fn folder_status(&self, include_paths: bool) -> Result<Value> {
        let library = self.inner.library().await?;
        let sources: Vec<_> = library
            .sources
            .iter()
            .map(|status| {
                let mut item = json!({"kind":status.source.kind, "online":status.online, "count":status.count});
                if include_paths {
                    item["path"] = json!(status.source.path);
                }
                item
            })
            .collect();
        Ok(json!({"sources":sources,"scanned":library.scanned, "managedOnline":library.managed_online}))
    }
}

impl Inner {
    pub(super) fn scan_folders(&self) -> Result<Library> {
        let folders = Folders::load(&self.data_dir).map_err(|_| anyhow!("Unable to read library settings."))?;
        let mut library = Library {
            scanned: now_seconds(),
            ..Library::default()
        };
        let managed = self.library_dir.parent().unwrap_or(&self.library_dir);
        library.managed_online =
            fs::read_dir(managed).is_ok() && (!self.library_dir.exists() || fs::read_dir(&self.library_dir).is_ok());
        let root = self
            .library_dir
            .canonicalize()
            .unwrap_or_else(|_| self.library_dir.clone());
        let managed_id = format!(
            "managed-{:x}",
            Sha256::digest(self.library_dir.as_os_str().as_encoded_bytes())
        );
        let mut own = self.snapshot(&managed_id, &self.library_dir, &mut library.managed_online, || {
            let mut items = Library::default();
            let movies = self.library_dir.join(&self.movies_folder);
            let series = self.library_dir.join(&self.series_folder);
            if matches!(entry_kind(&movies, &root), Some(EntryKind::Folder)) {
                items.movies = scan_movies(&movies, &self.library_dir, &root);
            }
            if matches!(entry_kind(&series, &root), Some(EntryKind::Folder)) {
                items.shows = scan_shows(&series, &self.library_dir, &root);
            }
            items
        });
        library.movies.append(&mut own.movies);
        library.shows.append(&mut own.shows);
        for source in folders.sources {
            let path = &source.path;
            let prefix = source.prefix();
            let mut online = path.canonicalize().is_ok_and(|p| p == *path) && fs::read_dir(path).is_ok();
            let mut part = self.snapshot(&prefix, path, &mut online, || {
                let mut part = Library::default();
                match source.kind {
                    FolderKind::Movies => part.movies = scan_movies(path, path, path),
                    FolderKind::TvShows => part.shows = scan_shows(path, path, path),
                }
                part
            });
            // Keep historical managed keys intact. Two drives may have identical relative names.
            for movie in &mut part.movies {
                movie.key = format!("{prefix}/{}", movie.key);
            }
            for show in &mut part.shows {
                show.key = format!("{prefix}/{}", show.key);
                for episode in &mut show.episodes {
                    episode.key = format!("{prefix}/{}", episode.key);
                }
            }
            let count = part.movies.len() + part.shows.len();
            library.sources.push(Status { source, online, count });
            library.movies.append(&mut part.movies);
            library.shows.append(&mut part.shows);
        }
        let matches: BTreeMap<String, String> = load_kept(&self.data_dir.join("library-matches.json"));
        let prefs: Value = load_json(&self.data_dir.join("preferences.json"));
        for (key, name) in library
            .movies
            .iter_mut()
            .map(|m| (&m.key, &mut m.name))
            .chain(library.shows.iter_mut().map(|s| (&s.key, &mut s.name)))
        {
            name.auto = prefs["autoMatch"] == true;
            if let Some((tmdb, id)) = matches.get(key).and_then(|tag| parse_tag(tag)) {
                name.tmdb = tmdb.then(|| id.clone());
                name.imdb = (!tmdb).then_some(id);
                name.year = None;
            }
        }
        Ok(assign_library_ids(library))
    }

    fn snapshot(&self, id: &str, root: &Path, online: &mut bool, scan: impl FnOnce() -> Library) -> Library {
        let path = self.data_dir.join("library-index").join(format!("{id}.json"));
        let mut cached: Library = load_json(&path);
        // Linux leaves the empty mount point behind when a drive is gone, and
        // its titles are only away. The same goes for a drive that came back empty.
        let gone = || (!cached.movies.is_empty() || !cached.shows.is_empty()) && fs::read_dir(root).map_or(true, |mut entries| entries.next().is_none());
        if !*online || gone() {
            for movie in &mut cached.movies {
                movie.offline = true;
            }
            for show in &mut cached.shows {
                show.offline = true;
            }
            *online = false;
            return cached;
        }
        let items = scan();
        if let Ok(bytes) = serde_json::to_vec(&items)
            && fs::read(&path).ok().as_ref() != Some(&bytes)
            && let Err(e) = platform::files::write_private(&path, &bytes)
        {
            tracing::warn!(%e, "Could not cache the library for offline browsing");
        }
        items
    }
}

impl Library {
    // Re-check at playback, since a file or a directory may have been replaced
    // by a symlink after the scan. Never play directly from an offline index.
    pub(super) fn playable_path(&self, key: &str, file: &Path, managed: &Path) -> Result<PathBuf> {
        let error = || anyhow!("Media unavailable. Reconnect the drive and scan the library.");
        let root = if let Some(source) = self.sources.iter().find(|s| key.starts_with(&s.source.prefix())) {
            ensure!(
                source.online,
                "Media folder offline. Reconnect the drive and scan the library."
            );
            source.source.path.clone()
        } else {
            ensure!(self.managed_online, "Managed storage is offline.");
            managed.canonicalize().map_err(|_| error())?
        };
        let path = file.canonicalize().map_err(|_| error())?;
        if !path.starts_with(root) || !path.is_file() {
            return Err(error());
        }
        Ok(path)
    }
}

impl LocalPlayer {
    /// Called only from the native settings handle. Keep ID overrides separate
    /// from snapshots so clearing a correction restores the original tags.
    pub async fn fix_match(&self, movie: bool, id: i64, tag: Option<String>) -> Result<()> {
        let library = self.inner.library().await?;
        let key = if movie {
            library.movie(id).map(|m| m.key.clone())
        } else {
            library.show(id).map(|s| s.key.clone())
        }
        .ok_or_else(|| anyhow!("Unknown library title."))?;
        let path = self.inner.data_dir.join("library-matches.json");
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut matches: BTreeMap<String, String> = load_kept(&path);
            if let Some(value) = tag {
                ensure!(parse_tag(&value).is_some(), "Invalid catalog identifier.");
                matches.insert(key, value);
            } else {
                matches.remove(&key);
            }
            platform::files::write_private(&path, &serde_json::to_vec(&matches)?)?;
            Ok(())
        })
        .await??;
        self.scan_library().await
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProgressBackup {
    lichtsaal_progress: u8,
    items: BTreeMap<String, WatchEntry>,
}

impl LocalPlayer {
    pub async fn progress_backup(&self, path: PathBuf, restore: bool) -> Result<usize> {
        use std::io::Read;
        const LIMIT: u64 = 32 * 1024 * 1024;
        if !restore {
            self.flush().await;
            let backup = ProgressBackup {
                lichtsaal_progress: 1,
                items: self.inner.watch.lock().items.clone(),
            };
            return tokio::task::spawn_blocking(move || {
                let data = serde_json::to_vec_pretty(&backup)?;
                ensure!(data.len() as u64 <= LIMIT, "Progress backup exceeds 32 MiB.");
                platform::files::write_private(&path, &data)?;
                Ok(backup.items.len())
            })
            .await?;
        }
        let backup = tokio::task::spawn_blocking(move || -> Result<ProgressBackup> {
            ensure!(path.is_file(), "Choose a progress file.");
            let mut data = vec![];
            fs::File::open(path)?.take(LIMIT + 1).read_to_end(&mut data)?;
            ensure!(data.len() as u64 <= LIMIT, "Progress backup exceeds 32 MiB.");
            let backup: ProgressBackup = serde_json::from_slice(&data).context("Invalid progress backup.")?;
            ensure!(backup.lichtsaal_progress == 1, "Unsupported backup version.");
            ensure!(
                backup.items.values().all(|v| v.duration >= 0.0 && v.position >= 0.0),
                "Invalid progress entry."
            );
            Ok(backup)
        })
        .await??;
        let _order = self.inner.watch_save.lock().await;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let mut watch = inner.watch.lock();
            let mut next = WatchFile {
                items: watch.items.clone(),
            };
            let mut count = 0;
            for (key, entry) in backup.items {
                if next.items.get(&key).is_none_or(|old| old.updated_at < entry.updated_at) {
                    next.items.insert(key, entry);
                    count += 1;
                }
            }
            platform::files::write_private(
                &inner.data_dir.join("library-watch.json"),
                &serde_json::to_vec_pretty(&next)?,
            )?;
            *watch = next;
            Ok(count)
        })
        .await?
    }
}
