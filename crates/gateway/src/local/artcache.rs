//! Offline copies of the catalog artwork (TMDB posters, backdrops and
//! episode stills) of titles in the built-in library.
//!
//! The library refers to artwork by its catalog URL. Once a title is on disk,
//! its artwork is downloaded into `<data_dir>/artwork/` and served from there,
//! so posters keep showing without a network connection. The same plain
//! files and code paths are used on macOS, Linux and Windows.

use super::*;
use futures::StreamExt;

/// Unreferenced copies are only removed after this long, so a drive that is
/// unplugged for a while does not cost its artwork.
const PRUNE_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A failed download is retried after this long.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const EXTENSIONS: [(&str, &str); 3] = [("jpg", "image/jpeg"), ("png", "image/png"), ("webp", "image/webp")];

pub(super) fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("artwork")
}

fn stem(url: &str) -> String {
    Sha256::digest(url.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The image type named by the file's own bytes; nothing else is stored.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// The stored copy of `url`, if any.
pub(super) fn read(dir: &Path, url: &str) -> Option<PlayerImage> {
    let stem = stem(url);
    EXTENSIONS.iter().find_map(|(extension, content_type)| {
        let bytes = std::fs::read(dir.join(format!("{stem}.{extension}"))).ok()?;
        (bytes.len() <= IMAGE_MAX_BYTES && sniff(&bytes) == Some(*extension))
            .then(|| PlayerImage { content_type: (*content_type).into(), bytes: Bytes::from(bytes) })
    })
}

fn stored(dir: &Path, url: &str) -> bool {
    let stem = stem(url);
    EXTENSIONS.iter().any(|(extension, _)| dir.join(format!("{stem}.{extension}")).is_file())
}

/// Keep a copy of `url`. Bytes that are not a JPEG, PNG or WebP are refused.
pub(super) fn store(dir: &Path, url: &str, bytes: &[u8]) -> Result<()> {
    let extension = sniff(bytes).ok_or_else(|| anyhow!("Artwork is not an image."))?;
    platform::files::write_private(&dir.join(format!("{}.{extension}", stem(url))), bytes)?;
    Ok(())
}

/// Catalog artwork URLs of every title in the library, offline ones included.
pub(super) fn wanted(library: &Library, view: &View<'_>) -> HashSet<String> {
    let mut urls = HashSet::new();
    let mut add = |url: &str| {
        if Url::parse(url).is_ok_and(|url| url.scheme() == "https" && url.has_host()) {
            urls.insert(url.to_string());
        }
    };
    for movie in &library.movies {
        if let Some(metadata) = view.title_metadata("movie", &movie.name) {
            add(&metadata.poster_url);
            add(&metadata.backdrop_url);
        }
    }
    for show in &library.shows {
        if let Some(metadata) = view.title_metadata("tv", &show.name) {
            add(&metadata.poster_url);
            add(&metadata.backdrop_url);
        }
        for episode in &show.episodes {
            if let Some(metadata) = view.episode_metadata(show, episode) {
                add(&metadata.still_url);
            }
        }
    }
    urls
}

/// Remove copies that no library title refers to and that are old enough.
/// Only files this module names (`<sha256>.<ext>`) are ever touched.
pub(super) fn prune(dir: &Path, wanted: &HashSet<String>, older_than: Duration) {
    let keep: HashSet<String> = wanted.iter().map(|url| stem(url)).collect();
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = path.file_stem().and_then(|s| s.to_str()).filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let Some(stem) = ours.filter(|_| EXTENSIONS.iter().any(|(known, _)| *known == extension)) else { continue };
        if keep.contains(stem) {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= older_than);
        if old {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// One background pass at a time; a request during a pass runs one more.
#[derive(Default)]
pub(super) struct ArtSync {
    running: bool,
    again: bool,
    failed: HashMap<String, Instant>,
}

impl Inner {
    /// Bring the offline artwork in line with the library, in the background.
    pub(super) fn request_artwork(self: &Arc<Self>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        {
            let mut sync = self.artwork.lock();
            if sync.running {
                sync.again = true;
                return;
            }
            sync.running = true;
        }
        let inner = self.clone();
        runtime.spawn(async move {
            loop {
                inner.sync_artwork().await;
                let mut sync = inner.artwork.lock();
                if !std::mem::take(&mut sync.again) {
                    sync.running = false;
                    break;
                }
            }
        });
    }

    async fn sync_artwork(self: &Arc<Self>) {
        let Ok(library) = self.library().await else { return };
        let wanted = self.view(|view| wanted(&library, view));
        let dir = folder(&self.data_dir);
        let missing: Vec<String> = {
            let check = (dir.clone(), wanted.clone());
            let missing = tokio::task::spawn_blocking(move || {
                let (dir, wanted) = check;
                let mut missing: Vec<String> = wanted.into_iter().filter(|url| !stored(&dir, url)).collect();
                missing.sort();
                missing
            });
            let Ok(missing) = missing.await else { return };
            let sync = self.artwork.lock();
            missing
                .into_iter()
                .filter(|url| sync.failed.get(url).is_none_or(|at| at.elapsed() >= RETRY_AFTER))
                .collect()
        };
        let mut downloads = futures::stream::iter(missing.into_iter().map(|url| {
            let http = self.http.clone();
            async move {
                let result = match Url::parse(&url) {
                    Ok(parsed) => download_image(&http, parsed).await,
                    Err(_) => Err(anyhow!("Artwork not found.")),
                };
                (url, result)
            }
        }))
        .buffer_unordered(4);
        while let Some((url, result)) = downloads.next().await {
            let saved = match result {
                Ok(image) => {
                    let dir = dir.clone();
                    let key = url.clone();
                    tokio::task::spawn_blocking(move || store(&dir, &key, &image.bytes)).await.map_err(anyhow::Error::from).and_then(|r| r)
                }
                Err(error) => Err(error),
            };
            let mut sync = self.artwork.lock();
            match saved {
                Ok(()) => drop(sync.failed.remove(&url)),
                Err(error) => {
                    tracing::debug!(%error, %url, "Unable to keep artwork offline");
                    sync.failed.insert(url, Instant::now());
                }
            }
        }
        // Never clear the copies because a scan came back empty.
        if !wanted.is_empty() {
            let _ = tokio::task::spawn_blocking(move || prune(&dir, &wanted, PRUNE_AFTER)).await;
        }
    }
}
