//! Media folder suggestions for first launch: libraries already set up in
//! Plex, Kodi or Jellyfin on this computer, and folders with common names on
//! the home folder and mounted drives. Discovery only reads. Nothing is added
//! until the user picks a suggestion.
use super::folders::FolderKind;
use super::{VIDEO_EXTENSIONS, list_folder};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Origin {
    Plex,
    Kodi,
    Jellyfin,
    #[serde(rename = "Common folder")]
    Common,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub kind: FolderKind,
    pub path: PathBuf,
    /// Library names in the app that already uses this folder, if any.
    pub names: Vec<String>,
    pub origins: Vec<Origin>,
    /// Visible entries directly inside the folder, a cheap size hint.
    pub entries: usize,
}

/// Where to look. [`Roots::system`] fills it in for this computer.
#[derive(Debug, Default, Clone)]
pub struct Roots {
    pub plex: Vec<PathBuf>,
    pub kodi: Vec<PathBuf>,
    pub jellyfin: Vec<PathBuf>,
    /// Folders whose children may be named Movies, TV Shows and so on.
    pub common: Vec<PathBuf>,
}

const PLEX_DB: &str = "Plug-in Support/Databases/com.plexapp.plugins.library.db";
const MOVIE_NAMES: [&str; 6] = ["movies", "films", "filme", "film", "spielfilme", "kino"];
const SHOW_NAMES: [&str; 8] = [
    "tv shows",
    "tv",
    "tvshows",
    "shows",
    "series",
    "serien",
    "tv series",
    "tv-shows",
];
/// Subfolders of a drive or the home folder that often hold the libraries.
const CONTAINERS: [&str; 6] = ["Media", "Plex", "Videos", "Movies", "Jellyfin", "Kodi"];

impl Roots {
    pub fn system() -> Self {
        let home = std::env::home_dir();
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let mut roots = Roots::default();
        if let Some(home) = &home {
            roots.common.push(home.clone());
            roots.common.push(home.join("Movies"));
            roots.common.push(home.join("Videos"));
            roots.jellyfin.push(home.join(".local/share/jellyfin"));
        }
        if cfg!(target_os = "macos") {
            if let Some(home) = &home {
                let support = home.join("Library/Application Support");
                roots.plex.push(support.join("Plex Media Server"));
                roots.kodi.push(support.join("Kodi/userdata"));
                roots.jellyfin.push(support.join("jellyfin"));
            }
            roots.common.extend(volumes(Path::new("/Volumes")));
        } else if cfg!(windows) {
            if let Some(local) = env("LOCALAPPDATA") {
                roots.plex.push(local.join("Plex Media Server"));
                roots.jellyfin.push(local.join("jellyfin"));
            }
            if let Some(appdata) = env("APPDATA") {
                roots.kodi.push(appdata.join("Kodi").join("userdata"));
            }
            if let Some(program) = env("ProgramData") {
                roots.jellyfin.push(program.join("Jellyfin").join("Server"));
            }
            // Skip A: and B:, which may be slow legacy drives.
            for letter in b'C'..=b'Z' {
                let drive = PathBuf::from(format!("{}:\\", letter as char));
                if drive.is_dir() {
                    roots.common.push(drive);
                }
            }
        } else {
            let plex = "Library/Application Support/Plex Media Server";
            roots
                .plex
                .push(Path::new("/var/lib/plexmediaserver").join(plex));
            roots
                .plex
                .push(Path::new("/var/snap/plexmediaserver/common").join(plex));
            roots.jellyfin.push("/var/lib/jellyfin".into());
            if let Some(home) = &home {
                roots.kodi.push(home.join(".kodi/userdata"));
                roots
                    .kodi
                    .push(home.join(".var/app/tv.kodi.Kodi/data/userdata"));
            }
            let user = env("USER").unwrap_or_default();
            for base in [
                Path::new("/media").join(&user),
                Path::new("/run/media").join(&user),
                "/mnt".into(),
            ] {
                roots.common.extend(volumes(&base));
            }
        }
        roots
    }
}

fn volumes(base: &Path) -> Vec<PathBuf> {
    list_folder(base)
        .into_iter()
        .map(|(_, path)| path)
        // The startup disk also appears under /Volumes as a link to `/`.
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()))
        .collect()
}

/// Every suggestion, merged by folder. Folders that no longer exist, or that
/// another app reports with a path this computer can't read, are left out.
pub fn discover(roots: &Roots) -> Vec<Suggestion> {
    let mut found: Vec<(FolderKind, PathBuf, Origin, Option<String>)> = vec![];
    for root in &roots.plex {
        for (kind, path, name) in plex(&root.join(PLEX_DB)) {
            found.push((kind, path, Origin::Plex, Some(name)));
        }
    }
    for root in &roots.kodi {
        for (kind, path, name) in kodi(root) {
            found.push((kind, path, Origin::Kodi, Some(name)));
        }
    }
    for root in &roots.jellyfin {
        for (kind, path, name) in jellyfin(&root.join("root").join("default")) {
            found.push((kind, path, Origin::Jellyfin, Some(name)));
        }
    }
    for root in &roots.common {
        for (kind, path) in common(root) {
            found.push((kind, path, Origin::Common, None));
        }
    }
    let mut merged: BTreeMap<PathBuf, Suggestion> = BTreeMap::new();
    for (kind, path, origin, name) in found {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !path.is_dir() || path.parent().is_none() {
            continue;
        }
        let entry = merged.entry(path.clone()).or_insert_with(|| Suggestion {
            kind,
            entries: list_folder(&path).len(),
            path,
            names: vec![],
            origins: vec![],
        });
        // A media app's own library type wins over a guess from the name.
        if origin != Origin::Common && entry.origins.iter().all(|o| *o == Origin::Common) {
            entry.kind = kind;
        }
        if !entry.origins.contains(&origin) {
            entry.origins.push(origin);
            entry.origins.sort();
        }
        if let Some(name) = name.filter(|n| !n.is_empty() && !entry.names.contains(n)) {
            entry.names.push(name);
        }
    }
    let mut list: Vec<_> = merged.into_values().collect();
    // Libraries from another app first, then movies before shows.
    list.sort_by(|a, b| {
        (
            a.origins.contains(&Origin::Common) && a.origins.len() == 1,
            a.kind == FolderKind::TvShows,
            &a.path,
        )
            .cmp(&(
                b.origins.contains(&Origin::Common) && b.origins.len() == 1,
                b.kind == FolderKind::TvShows,
                &b.path,
            ))
    });
    list
}

fn guess_kind(name: &str) -> Option<FolderKind> {
    let name = name.trim().to_lowercase();
    if MOVIE_NAMES.contains(&name.as_str()) {
        Some(FolderKind::Movies)
    } else if SHOW_NAMES.contains(&name.as_str()) {
        Some(FolderKind::TvShows)
    } else {
        None
    }
}

/// Broader than [`guess_kind`], for a library another app already uses.
fn guess_library_kind(name: &str) -> Option<FolderKind> {
    let name = name.to_lowercase();
    if ["tv", "show", "serie", "episode", "anime"]
        .iter()
        .any(|w| name.contains(w))
    {
        Some(FolderKind::TvShows)
    } else if ["movie", "film", "cinema", "kino"]
        .iter()
        .any(|w| name.contains(w))
    {
        Some(FolderKind::Movies)
    } else {
        None
    }
}

fn holds_video(folder: &Path, depth: usize) -> bool {
    list_folder(folder).into_iter().take(200).any(|(_, path)| {
        if path.is_dir() {
            depth > 0 && holds_video(&path, depth - 1)
        } else {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        }
    })
}

fn common(root: &Path) -> Vec<(FolderKind, PathBuf)> {
    let mut found = vec![];
    let mut look = |folder: &Path| {
        for (name, path) in list_folder(folder) {
            if let Some(kind) = guess_kind(&name)
                && path.is_dir()
                && holds_video(&path, 2)
            {
                found.push((kind, path));
            }
        }
    };
    look(root);
    for container in CONTAINERS {
        let inner = root.join(container);
        if inner.is_dir() {
            look(&inner);
        }
    }
    found
}

fn open_sqlite(path: &Path) -> Option<rusqlite::Connection> {
    use rusqlite::{Connection, OpenFlags};
    if !path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let ready = |c: Connection| {
        c.query_row("select count(*) from sqlite_master", [], |_| Ok(()))
            .ok()
            .map(|_| c)
    };
    Connection::open_with_flags(path, flags)
        .ok()
        .and_then(ready)
        .or_else(|| {
            // Without write access to the -shm file, read the last checkpoint.
            let uri = url::Url::from_file_path(path).ok()?;
            Connection::open_with_flags(
                format!("{uri}?immutable=1"),
                flags | OpenFlags::SQLITE_OPEN_URI,
            )
            .ok()
            .and_then(ready)
        })
}

fn plex(db: &Path) -> Vec<(FolderKind, PathBuf, String)> {
    let Some(conn) = open_sqlite(db) else {
        return vec![];
    };
    let query = "select s.section_type, l.root_path, s.name from section_locations l \
                 join library_sections s on s.id = l.library_section_id";
    let Ok(mut statement) = conn.prepare(query) else {
        return vec![];
    };
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        ))
    });
    let Ok(rows) = rows else { return vec![] };
    rows.flatten()
        .filter_map(|(kind, path, name)| {
            let kind = match kind {
                1 => FolderKind::Movies,
                2 => FolderKind::TvShows,
                _ => return None,
            };
            Some((kind, PathBuf::from(path), name))
        })
        .collect()
}

/// Kodi keeps folder names in sources.xml and the content type the user set
/// for each folder in the newest MyVideos database.
fn kodi(userdata: &Path) -> Vec<(FolderKind, PathBuf, String)> {
    let mut content: BTreeMap<String, FolderKind> = BTreeMap::new();
    let newest = list_folder(&userdata.join("Database"))
        .into_iter()
        .filter_map(|(name, path)| {
            let version: u32 = name
                .strip_prefix("MyVideos")?
                .strip_suffix(".db")?
                .parse()
                .ok()?;
            Some((version, path))
        })
        .max();
    if let Some(conn) = newest.and_then(|(_, path)| open_sqlite(&path))
        && let Ok(mut statement) = conn.prepare(
            "select strPath, strContent from path where strContent in ('movies','tvshows')",
        )
        && let Ok(rows) =
            statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    {
        for (path, kind) in rows.flatten() {
            let kind = if kind == "movies" {
                FolderKind::Movies
            } else {
                FolderKind::TvShows
            };
            content.insert(trim_slash(&path).to_owned(), kind);
        }
    }
    let Ok(xml) = fs::read_to_string(userdata.join("sources.xml")) else {
        return vec![];
    };
    let Ok(doc) = roxmltree::Document::parse(&xml) else {
        return vec![];
    };
    let mut found = vec![];
    let Some(video) = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("video"))
    else {
        return vec![];
    };
    for source in video.children().filter(|n| n.has_tag_name("source")) {
        let child = |tag| {
            source
                .children()
                .find(|n| n.has_tag_name(tag))
                .and_then(|n| n.text())
                .unwrap_or("")
        };
        let name = child("name").trim().to_owned();
        for path in source
            .children()
            .filter(|n| n.has_tag_name("path"))
            .filter_map(|n| n.text())
        {
            // Network shares (smb://, nfs://) need a mounted path to be read here.
            if !Path::new(path).is_absolute() || path.contains("://") {
                continue;
            }
            let path = trim_slash(path);
            let folder = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if let Some(kind) = content
                .get(path)
                .copied()
                .or_else(|| guess_library_kind(&name))
                .or_else(|| guess_library_kind(folder))
            {
                found.push((kind, PathBuf::from(path), name.clone()));
            }
        }
    }
    found
}

fn trim_slash(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        path
    } else {
        trimmed
    }
}

/// Each Jellyfin library is a folder with a `<type>.collection` marker and
/// its paths in options.xml, or in `.mblink` files on older servers.
fn jellyfin(root: &Path) -> Vec<(FolderKind, PathBuf, String)> {
    let mut found = vec![];
    for (name, library) in list_folder(root) {
        let entries = list_folder(&library);
        let kind = entries
            .iter()
            .find_map(|(file, _)| match file.strip_suffix(".collection") {
                Some("movies") => Some(Some(FolderKind::Movies)),
                Some("tvshows") => Some(Some(FolderKind::TvShows)),
                Some(_) => Some(None),
                None => None,
            });
        let Some(kind) = kind.unwrap_or_else(|| guess_library_kind(&name)) else {
            continue;
        };
        let mut paths = vec![];
        if let Ok(xml) = fs::read_to_string(library.join("options.xml"))
            && let Ok(doc) = roxmltree::Document::parse(&xml)
        {
            paths.extend(
                doc.descendants()
                    .filter(|n| n.has_tag_name("MediaPathInfo"))
                    .filter_map(|n| n.children().find(|c| c.has_tag_name("Path"))?.text())
                    .map(|p| p.trim().to_owned()),
            );
        }
        for (file, path) in &entries {
            if file.ends_with(".mblink")
                && let Ok(text) = fs::read_to_string(path)
            {
                paths.push(text.trim().to_owned());
            }
        }
        paths.sort();
        paths.dedup();
        for path in paths.into_iter().filter(|p| !p.is_empty()) {
            found.push((kind, PathBuf::from(path), name.clone()));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(folder: &Path, name: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(name), b"video").unwrap();
    }

    #[test]
    fn finds_libraries_from_media_apps_and_common_folders() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let drive = root.join("Drive");
        let films = drive.join("Media/Movies");
        let shows = drive.join("Media/TV Shows");
        let anime = drive.join("Anime");
        let docs = drive.join("Docs");
        video(&films.join("Heat (1995)"), "Heat.mkv");
        video(&shows.join("Dark/Season 1"), "Dark S01E01.mkv");
        video(&anime, "Show S01E01.mkv");
        video(&docs, "Doc.mp4");
        fs::create_dir_all(drive.join("Films"))?; // Empty, so not suggested.

        let plex = root.join("Plex");
        fs::create_dir_all(plex.join("Plug-in Support/Databases"))?;
        let db = rusqlite::Connection::open(plex.join(PLEX_DB))?;
        db.execute_batch(&format!(
            "create table library_sections (id integer primary key, name text, section_type integer);
             create table section_locations (id integer primary key, library_section_id integer, root_path text);
             insert into library_sections values (1, 'Films', 1), (2, 'Music', 8);
             insert into section_locations values (1, 1, '{}'), (2, 2, '{}'), (3, 1, '/missing/plex');",
            films.display(),
            docs.display()
        ))?;
        drop(db);

        let kodi = root.join("Kodi");
        fs::create_dir_all(kodi.join("Database"))?;
        fs::write(
            kodi.join("sources.xml"),
            format!(
                "<sources><video><default/>\
                 <source><name>Japanese</name><path pathversion=\"1\">{}/</path></source>\
                 <source><name>Documentaries</name><path>{}/</path></source>\
                 <source><name>NAS</name><path>smb://nas/movies/</path></source>\
                 </video><music><source><name>Movies</name><path>{}/</path></source></music></sources>",
                anime.display(),
                docs.display(),
                docs.display()
            ),
        )?;
        let db = rusqlite::Connection::open(kodi.join("Database/MyVideos131.db"))?;
        db.execute_batch(&format!(
            "create table path (idPath integer primary key, strPath text, strContent text);
             insert into path values (1, '{}/', 'tvshows');",
            anime.display()
        ))?;
        drop(db);

        let jellyfin = root.join("jellyfin");
        let library = jellyfin.join("root/default/Shows");
        fs::create_dir_all(&library)?;
        fs::write(library.join("tvshows.collection"), "")?;
        fs::write(
            library.join("options.xml"),
            format!(
                "<?xml version=\"1.0\"?><LibraryOptions><PathInfos><MediaPathInfo><Path>{}</Path></MediaPathInfo></PathInfos></LibraryOptions>",
                shows.display()
            ),
        )?;
        let mixed = jellyfin.join("root/default/Everything");
        fs::create_dir_all(&mixed)?;
        fs::write(mixed.join("mixed.collection"), "")?;
        fs::write(mixed.join("a.mblink"), drive.display().to_string())?;

        let found = discover(&Roots {
            plex: vec![plex],
            kodi: vec![kodi],
            jellyfin: vec![jellyfin],
            common: vec![drive.clone(), root.join("missing")],
        });
        let summary: Vec<_> = found
            .iter()
            .map(|s| {
                (
                    s.kind,
                    s.path.strip_prefix(&drive).unwrap().to_owned(),
                    s.origins.clone(),
                    s.names.clone(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    FolderKind::Movies,
                    "Media/Movies".into(),
                    vec![Origin::Plex, Origin::Common],
                    vec!["Films".to_owned()]
                ),
                (
                    FolderKind::TvShows,
                    "Anime".into(),
                    vec![Origin::Kodi],
                    vec!["Japanese".to_owned()]
                ),
                (
                    FolderKind::TvShows,
                    "Media/TV Shows".into(),
                    vec![Origin::Jellyfin, Origin::Common],
                    vec!["Shows".to_owned()]
                ),
            ]
        );
        assert_eq!(found[0].entries, 1);
        Ok(())
    }

    #[test]
    fn missing_or_damaged_app_data_finds_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("Plex/Plug-in Support/Databases")).unwrap();
        fs::write(root.join("Plex").join(PLEX_DB), b"not a database").unwrap();
        fs::write(root.join("sources.xml"), b"<sources><video>").unwrap();
        let roots = Roots {
            plex: vec![root.join("Plex")],
            kodi: vec![root.to_owned()],
            jellyfin: vec![root.join("nothing")],
            common: vec![root.to_owned()],
        };
        assert!(discover(&roots).is_empty());
    }
}
