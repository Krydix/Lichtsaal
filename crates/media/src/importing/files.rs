//! Filesystem primitives of the importer. They run on blocking threads.
//!
//! Error messages name files by their torrent- or library-relative path
//! only; absolute host paths never appear in them.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// Why an import step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fault {
    pub reason: String,
    /// The disk refused for a moment; the same step can succeed later.
    pub temporary: bool,
}

impl Fault {
    pub fn io(context: impl fmt::Display, error: &io::Error) -> Self {
        Self { reason: format!("{context}: {}", describe(error)), temporary: true }
    }

    pub fn temporary(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), temporary: true }
    }

    pub fn context(self, context: impl fmt::Display) -> Self {
        Self { reason: format!("{context}: {}", self.reason), ..self }
    }
}

impl From<String> for Fault {
    fn from(reason: String) -> Self {
        Self { reason, temporary: false }
    }
}

impl From<&str> for Fault {
    fn from(reason: &str) -> Self {
        reason.to_string().into()
    }
}

/// Creates a hard link (`source`, `destination`). Replaceable in tests.
pub type Linker = dyn Fn(&Path, &Path) -> io::Result<()> + Send + Sync;

/// A relative, already-clean, slash-separated path that stays inside its
/// root.
pub(crate) fn safe_relative_path(value: &str) -> bool {
    value.split('/').all(platform::safe_component)
}

fn join_relative(root: &Path, relative: &str) -> PathBuf {
    relative.split('/').fold(root.to_path_buf(), |path, segment| path.join(segment))
}

fn describe(error: &io::Error) -> String {
    error.kind().to_string()
}

/// The absolute path of a payload file, after checking that it is a regular
/// file (not a symlink) that really lives below `root`.
pub(crate) fn safe_payload_path(root: &Path, relative: &str) -> Result<PathBuf, Fault> {
    if !safe_relative_path(relative) {
        return Err("torrent payload path is unsafe".to_string().into());
    }
    if !root.is_absolute() {
        return Err("torrent payload root is not absolute".to_string().into());
    }
    let candidate = join_relative(root, relative);
    let metadata = fs::symlink_metadata(&candidate).map_err(|error| Fault::io(format!("payload {relative:?} is not readable"), &error))?;
    if !metadata.file_type().is_file() {
        return Err(format!("payload {relative:?} is not a regular file").into());
    }
    let real_root = fs::canonicalize(root).map_err(|error| Fault::io(format!("torrent payload root is not readable"), &error))?;
    let real_candidate = fs::canonicalize(&candidate).map_err(|error| Fault::io(format!("payload {relative:?} is not readable"), &error))?;
    if !real_candidate.starts_with(&real_root) || real_candidate == real_root {
        return Err(format!("payload {relative:?} escapes the torrent root").into());
    }
    Ok(candidate)
}

/// Checks that a payload is still a regular file of the expected size. Its
/// content was verified piece by piece while it downloaded, and the library
/// gets the same file by hard link, so there is nothing to read again.
pub(crate) fn check_payload(path: &Path, expected_length: i64) -> Result<(), Fault> {
    let metadata = fs::metadata(path).map_err(|error| Fault::io("payload is not readable", &error))?;
    if !metadata.is_file() || i64::try_from(metadata.len()).ok() != Some(expected_length) {
        return Err(format!("payload size changed: got {} bytes, expected {expected_length}", metadata.len()).into());
    }
    Ok(())
}

fn real_directory(path: &Path) -> io::Result<bool> {
    Ok(platform::plain_directory(&fs::symlink_metadata(path)?))
}

/// Creates `root/relative` one segment at a time, refusing to walk through
/// anything that is not a real directory (a symlink could lead outside the
/// library).
pub(crate) fn ensure_directory(root: &Path, relative: &str) -> Result<PathBuf, Fault> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    if !root.is_absolute() {
        return Err("library root is not absolute".to_string().into());
    }
    // Never recreate the parent of an unmounted library.
    if let Err(error) = builder.create(root)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(Fault::io(format!("create library root"), &error));
    }
    if !real_directory(root).map_err(|error| Fault::io(format!("inspect library root"), &error))? {
        return Err("library root must be a real directory, not a symlink".to_string().into());
    }
    if relative.is_empty() || relative == "." {
        return Ok(root.to_path_buf());
    }
    if !safe_relative_path(relative) {
        return Err(format!("unsafe library directory {relative:?}").into());
    }
    let mut current = root.to_path_buf();
    for segment in relative.split('/') {
        current.push(segment);
        match builder.create(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Fault::io(format!("create library directory {relative:?}"), &error)),
        }
        if !real_directory(&current).map_err(|error| Fault::io(format!("inspect library directory {relative:?}"), &error))? {
            return Err(format!("library directory {relative:?} is not a real directory").into());
        }
    }
    Ok(current)
}

/// Makes `destination` a hard link of `source`. Returns whether the link was
/// created now (false: it already was that link). An existing different
/// file is a collision and is never overwritten. `label` names the
/// destination in errors.
pub(crate) fn ensure_hardlink(source: &Path, destination: &Path, label: &str, link: &Linker) -> Result<bool, Fault> {
    let source_metadata = fs::metadata(source).map_err(|error| Fault::io(format!("source of {label:?} is not readable"), &error))?;
    if !source_metadata.is_file() {
        return Err(format!("source of {label:?} is not a regular file").into());
    }
    match fs::symlink_metadata(destination) {
        Ok(existing) => {
            return if existing.file_type().is_file() && same_file::is_same_file(source, destination).unwrap_or(false) {
                Ok(false)
            } else {
                Err(format!("library collision at {label:?}").into())
            };
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(Fault::io(format!("inspect {label:?}"), &error)),
    }
    if let Err(error) = link(source, destination) {
        if error.kind() == io::ErrorKind::CrossesDevices {
            return Err("torrent and library paths are on different filesystems; hardlink import requires one filesystem".to_string().into());
        }
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(format!("library collision at {label:?}").into());
        }
        return Err(Fault::io(format!("link {label:?}"), &error));
    }
    match fs::symlink_metadata(destination) {
        Ok(created) if created.file_type().is_file() && same_file::is_same_file(source, destination).unwrap_or(false) => Ok(true),
        _ => {
            // Whatever the linker produced is not our payload.
            Err(format!("hardlink verification failed for {label:?}").into())
        }
    }
}

/// Removes links created by a failed import, newest first.
pub(crate) fn remove_created_links(paths: &[PathBuf]) {
    for path in paths.iter().rev() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hard_link(source: &Path, destination: &Path) -> io::Result<()> {
        fs::hard_link(source, destination)
    }

    #[test]
    fn relative_path_safety() {
        for safe in ["a.mkv", "Movies/Arrival (2016)/Arrival.mkv", "a/..b/c"] {
            assert!(safe_relative_path(safe), "{safe}");
        }
        for bad in ["", "/a", "a/../b", "../a", "a//b", "a/", "./a", "a\\b", "a\0b", ".", ".."] {
            assert!(!safe_relative_path(bad), "{bad}");
        }
    }

    #[test]
    fn payload_paths_must_be_regular_files_inside_the_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("torrent");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/a.mkv"), b"payload").unwrap();
        fs::write(directory.path().join("outside.mkv"), b"outside").unwrap();
        assert_eq!(safe_payload_path(&root, "sub/a.mkv").unwrap(), root.join("sub/a.mkv"));
        assert!(safe_payload_path(&root, "../outside.mkv").unwrap_err().reason.contains("unsafe"));
        assert!(safe_payload_path(&root, "sub").unwrap_err().reason.contains("not a regular file"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(directory.path().join("outside.mkv"), root.join("link.mkv")).unwrap();
            assert!(safe_payload_path(&root, "link.mkv").unwrap_err().reason.contains("not a regular file"));
            // A symlinked directory that leads out of the root.
            std::os::unix::fs::symlink(directory.path(), root.join("escape")).unwrap();
            let escaped = safe_payload_path(&root, "escape/outside.mkv").unwrap_err().reason;
            assert!(escaped.contains("escapes the torrent root"), "{escaped}");
        }
        let missing = safe_payload_path(&root, "missing.mkv").unwrap_err().reason;
        assert!(!missing.contains(directory.path().to_str().unwrap()), "{missing}");
    }

    #[test]
    fn payload_must_have_the_expected_length() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.bin");
        fs::write(&path, b"abc").unwrap();
        check_payload(&path, 3).unwrap();
        let changed = check_payload(&path, 4).unwrap_err();
        assert!(changed.reason.contains("payload size changed") && !changed.temporary);
        assert!(check_payload(&directory.path().join("gone"), 3).unwrap_err().temporary);
    }

    #[test]
    fn directories_are_created_without_following_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("library");
        assert!(ensure_directory(&directory.path().join("unmounted/library"), "Movies").is_err());
        assert!(!directory.path().join("unmounted").exists());
        assert_eq!(ensure_directory(&root, "Movies/Arrival").unwrap(), root.join("Movies/Arrival"));
        assert_eq!(ensure_directory(&root, "").unwrap(), root);
        assert!(ensure_directory(&root, "../x").unwrap_err().reason.contains("unsafe"));
        #[cfg(unix)]
        {
            let outside = directory.path().join("outside");
            fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("TV")).unwrap();
            assert!(ensure_directory(&root, "TV/Show").unwrap_err().reason.contains("not a real directory"));
            assert!(!outside.join("Show").exists());
            let linked_root = directory.path().join("linked-root");
            std::os::unix::fs::symlink(&outside, &linked_root).unwrap();
            assert!(ensure_directory(&linked_root, "x").unwrap_err().reason.contains("real directory"));
        }
    }

    #[test]
    fn hardlinks_share_an_inode_and_never_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.mkv");
        fs::write(&source, b"payload").unwrap();
        let destination = directory.path().join("destination.mkv");
        assert!(ensure_hardlink(&source, &destination, "d.mkv", &hard_link).unwrap());
        assert!(same_file::is_same_file(&source, &destination).unwrap());
        assert!(!ensure_hardlink(&source, &destination, "d.mkv", &hard_link).unwrap(), "an existing link is not created again");

        let foreign = directory.path().join("foreign.mkv");
        fs::write(&foreign, b"other").unwrap();
        assert_eq!(ensure_hardlink(&source, &foreign, "f.mkv", &hard_link).unwrap_err().reason, "library collision at \"f.mkv\"");
        assert_eq!(fs::read(&foreign).unwrap(), b"other");
        #[cfg(unix)]
        {
            let symlink = directory.path().join("symlink.mkv");
            std::os::unix::fs::symlink(&source, &symlink).unwrap();
            assert!(ensure_hardlink(&source, &symlink, "s.mkv", &hard_link).unwrap_err().reason.contains("collision"));
        }

        let cross = |_: &Path, _: &Path| Err(io::Error::from(io::ErrorKind::CrossesDevices));
        let error = ensure_hardlink(&source, &directory.path().join("x.mkv"), "x.mkv", &cross).unwrap_err().reason;
        assert_eq!(error, "torrent and library paths are on different filesystems; hardlink import requires one filesystem");
        // A linker that copies instead of linking is detected.
        let copy = |source: &Path, destination: &Path| fs::copy(source, destination).map(|_| ());
        assert!(ensure_hardlink(&source, &directory.path().join("c.mkv"), "c.mkv", &copy).unwrap_err().reason.contains("verification failed"));

        remove_created_links(std::slice::from_ref(&destination));
        assert!(!destination.exists() && source.exists());
    }
}
