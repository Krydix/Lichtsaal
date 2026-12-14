//! Folder changes are a capability of the native window, never an HTTP route.
use super::*;
use anyhow::ensure;
use gateway::{FolderKind, Folders};
use media::store::Store;
use std::fs;

#[derive(Clone)]
pub enum FolderEdit {
    Add(FolderKind, PathBuf),
    /// Suggested folders picked together. One that overlaps an earlier
    /// pick or an existing source is skipped instead of failing the rest.
    AddMany(Vec<(FolderKind, PathBuf)>),
    Remove(PathBuf),
    Storage(PathBuf),
    CancelStorage,
}

pub(super) struct LibrarySettings {
    pub data: PathBuf,
    pub managed: PathBuf,
    pub local: Arc<gateway::LocalPlayer>,
    pub store: Store,
    pub edit: tokio::sync::Mutex<()>,
}

async fn idle(store: &Store) -> Result<bool> {
    Ok(!store.list_active_requests().await?.iter().any(|request| {
        matches!(
            request.status,
            media::app::RequestStatus::Importing
                | media::app::RequestStatus::Verifying
                | media::app::RequestStatus::KodiScanning
                | media::app::RequestStatus::Seeding
        )
    }) && store.list_resumable_downloads().await?.is_empty())
}

// A managed folder may be empty or a previous Lichtsaal storage directory.
// Keep unrelated files and existing directory permissions out of the downloader.
fn validate_storage(path: &Path) -> Result<()> {
    ensure!(
        path.parent().is_some() && path.canonicalize()? == path,
        "Choose an available folder."
    );
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".DS_Store" {
            continue;
        }
        ensure!(
            matches!(name.to_str(), Some("library" | "torrents")) && platform::plain_directory(&fs::symlink_metadata(entry.path())?),
            "Choose an empty folder or an existing Lichtsaal storage folder."
        );
    }
    let subdir = |name| {
        let child = path.join(name);
        if child.exists() { child } else { path.to_owned() }
    };
    // Check an actual link between the two destinations, including mounts
    // under the chosen folder. Missing children inherit their parent's volume.
    let probe = tempfile::NamedTempFile::new_in(subdir("torrents")).context("Can't write to this folder")?;
    let link = subdir("library").join(probe.path().file_name().unwrap()).with_extension("link");
    fs::hard_link(probe.path(), &link).context("Downloads and imports must share a filesystem supporting hard links")?;
    fs::remove_file(link)?;
    Ok(())
}

pub(super) async fn resolve_storage(config: &mut Config) -> Result<()> {
    if configured_path("MEDIA_ROOT").is_none() {
        let mut folders = Folders::load(&config.data_dir)?;
        if let Some(path) = folders.pending.clone() {
            // A download can start between choosing a new folder and quitting.
            let store = Store::open(config.data_dir.join("media.db")).await?;
            if idle(&store).await? && folders.check_separate(&path).is_ok() && validate_storage(&path).is_ok() {
                folders.managed = folders.pending.take();
                folders.save(&config.data_dir)?;
            }
        }
        if let Some(path) = folders.managed {
            config.media_root = path;
            // Do not recreate an unmounted external volume on the internal disk.
            return Ok(());
        }
    }
    fs::create_dir_all(&config.media_root).with_context(|| format!("create {}", config.media_root.display()))
}

impl DesktopApi {
    pub async fn library_settings(&self) -> Result<Value> {
        let library = &self.library;
        let mut status = library.local.folder_status(true).await?;
        let folders = Folders::load(&library.data)?;
        status["household"] = json!(self.pairing.household);
        status["guest"] = json!(self.pairing.remote);
        status["managed"] = json!(library.managed);
        status["pending"] = json!(folders.pending);
        status["overridden"] = json!(configured_path("MEDIA_ROOT").is_some());
        Ok(status)
    }

    /// Libraries found on this computer that could still be added. Network
    /// volumes can stall, so a slow search returns nothing rather than block.
    pub async fn discover_folders(&self) -> Result<Value> {
        let data = self.library.data.clone();
        let managed = self.library.managed.clone();
        let task = tokio::task::spawn_blocking(move || -> Result<Vec<gateway::Suggestion>> {
            let folders = Folders::load(&data)?;
            Ok(addable(gateway::discover(&gateway::Roots::system()), &folders, &managed))
        });
        let items = match tokio::time::timeout(std::time::Duration::from_secs(8), task).await {
            Ok(result) => result??,
            Err(_) => {
                tracing::warn!("Media folder discovery timed out");
                vec![]
            }
        };
        Ok(json!({"items":items}))
    }

    pub async fn progress_backup(&self, path: PathBuf, restore: bool) -> Result<usize> {
        let _guard = self.library.edit.lock().await;
        self.library.local.progress_backup(path, restore).await
    }

    pub async fn fix_match(&self, movie: bool, id: i64, tag: Option<String>) -> Result<()> {
        let _guard = self.library.edit.lock().await;
        ensure!(
            self.get("/api/player").await?["player"] == "builtin",
            "Choose the built-in player before matching titles."
        );
        self.library.local.fix_match(movie, id, tag).await
    }

    pub async fn edit_folder(&self, edit: FolderEdit) -> Result<()> {
        let library = self.library.clone();
        let _guard = library.edit.lock().await;
        if matches!(edit, FolderEdit::Storage(_)) {
            ensure!(
                configured_path("MEDIA_ROOT").is_none(),
                "Storage is set by the environment."
            );
            ensure!(
                idle(&library.store).await?,
                "Wait for downloads, imports and seeding to finish before changing storage."
            );
        }
        let data = library.data.clone();
        let managed = library.managed.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut folders = Folders::load(&data)?;
            match edit {
                FolderEdit::Add(kind, path) => folders.add(kind, &path, &managed)?,
                FolderEdit::AddMany(picks) => {
                    let mut added = 0;
                    for (kind, path) in picks {
                        added += usize::from(folders.add(kind, &path, &managed).is_ok());
                    }
                    ensure!(added > 0, "These folders are already in the library or overlap it.");
                }
                FolderEdit::Remove(path) => folders.remove(&path)?,
                FolderEdit::Storage(path) => {
                    let path = path.canonicalize()?;
                    folders.check_separate(&path)?;
                    validate_storage(&path)?;
                    folders.pending = (path != managed).then_some(path);
                }
                FolderEdit::CancelStorage => folders.pending = None,
            }
            folders.save(&data)
        })
        .await??;
        library.local.scan_library().await
    }
}

fn addable(found: Vec<gateway::Suggestion>, folders: &Folders, managed: &Path) -> Vec<gateway::Suggestion> {
    found
        .into_iter()
        .filter(|s| folders.clone().add(s.kind, &s.path, managed).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn storage_changes_wait_for_a_connected_folder_and_preserve_existing_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let current = root.join("original");
        let next = root.join("external");
        let mut config = Config {
            data_dir: root.clone(),
            media_root: current.clone(),
            bind: Ipv4Addr::LOCALHOST.into(),
            port: 0,
            ui_dir: None,
            output: None,
        };
        fs::create_dir(&current)?;
        fs::write(current.join("existing.mp4"), b"keep")?;
        assert!(validate_storage(&current).is_err());
        let mut folders = Folders::default();
        folders.pending = Some(next.clone());
        folders.save(&root)?;
        resolve_storage(&mut config).await?;
        assert_eq!(config.media_root, current);
        assert!(!next.exists());
        fs::create_dir(&next)?;
        resolve_storage(&mut config).await?;
        assert_eq!(config.media_root, next);
        assert!(Folders::load(&root)?.pending.is_none());
        assert_eq!(fs::read(current.join("existing.mp4"))?, b"keep");
        fs::remove_dir(&next)?;
        resolve_storage(&mut config).await?;
        assert!(!next.exists());
        Ok(())
    }

    #[test]
    fn suggestions_skip_added_folders_and_managed_storage() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let managed = root.join("Lichtsaal");
        let (movies, shows) = (root.join("Movies"), root.join("Shows"));
        for folder in [&managed.join("library/Movies"), &movies, &shows] {
            fs::create_dir_all(folder)?;
        }
        let suggest = |kind, path: &Path| gateway::Suggestion {
            kind,
            path: path.to_owned(),
            names: vec![],
            origins: vec![gateway::Origin::Common],
            entries: 0,
        };
        let mut folders = Folders::default();
        folders.add(FolderKind::Movies, &movies, &managed)?;
        let found = vec![
            suggest(FolderKind::Movies, &movies),
            suggest(FolderKind::Movies, &managed.join("library/Movies")),
            suggest(FolderKind::TvShows, &shows),
        ];
        let left = addable(found, &folders, &managed);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, shows);
        Ok(())
    }
}
