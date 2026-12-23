//! Small files that must survive a crash or a power cut: settings, the watch
//! state, sign-ins. Writing replaces the whole file or nothing, and every file
//! that was read in order leaves a copy behind for the day one is not.
use std::{
    ffi::OsString,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Replaces `path` for this user only. The contents are on the disk before
/// the old file goes away, so there is always one complete version.
pub fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if !folder.is_dir() {
        crate::private_dir(folder)?;
    }
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let temporary = beside(path, &format!(".{}-{time}-{count}.tmp", std::process::id()));
    let result = (|| {
        let mut file = crate::private_file().open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    // The new name itself. Windows offers no such call and journals renames.
    #[cfg(unix)]
    if result.is_ok()
        && let Ok(folder) = fs::File::open(folder)
    {
        let _ = folder.sync_all();
    }
    result
}

/// The parsed file, or its last good copy when it is damaged. A damaged file
/// is set aside as `.damaged`. `None` without a file, the error when neither
/// the file nor its copy can be used.
pub fn read_private<T, E: std::fmt::Display>(path: &Path, parse: impl Fn(&[u8]) -> Result<T, E>) -> io::Result<Option<T>> {
    let backup = beside(path, ".bak");
    let saved = || fs::read(&backup).ok().and_then(|bytes| Some((parse(&bytes).ok()?, bytes)));
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        // Unreadable right now says nothing about its contents.
        Err(error) => return saved().map(|(value, _)| Some(value)).ok_or(error),
    };
    let problem = match parse(&bytes) {
        Ok(value) => {
            if fs::read(&backup).ok().as_deref() != Some(&bytes)
                && let Err(error) = write_private(&backup, &bytes)
            {
                tracing::warn!(path = %path.display(), %error, "Could not keep a copy");
            }
            return Ok(Some(value));
        }
        Err(problem) => problem,
    };
    tracing::error!(path = %path.display(), %problem, "This file is damaged; using its last good copy");
    let _ = write_private(&beside(path, ".damaged"), &bytes);
    let Some((value, bytes)) = saved() else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, problem.to_string()));
    };
    write_private(path, &bytes)?;
    Ok(Some(value))
}

/// Removes the copies as well, for contents that must be gone.
pub fn forget_copies(path: &Path) {
    for suffix in [".bak", ".damaged"] {
        let _ = fs::remove_file(beside(path, suffix));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(bytes: &[u8]) -> Result<u32, String> {
        std::str::from_utf8(bytes).ok().and_then(|text| text.parse().ok()).ok_or_else(|| "not a number".into())
    }

    #[test]
    fn a_damaged_file_comes_back_from_its_last_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/count.json");
        assert_eq!(read_private(&path, number).unwrap(), None);
        write_private(&path, b"41").unwrap();
        assert_eq!(read_private(&path, number).unwrap(), Some(41));
        write_private(&path, b"42").unwrap();
        assert_eq!(read_private(&path, number).unwrap(), Some(42));

        // A power cut can leave zeros or nothing.
        for damage in [&b"\0\0"[..], b""] {
            fs::write(&path, damage).unwrap();
            assert_eq!(read_private(&path, number).unwrap(), Some(42));
            assert_eq!((fs::read(&path).unwrap(), fs::read(beside(&path, ".damaged")).unwrap()), (b"42".to_vec(), damage.to_vec()));
        }
        fs::write(&path, b"x").unwrap();
        forget_copies(&path);
        assert_eq!(read_private(&path, number).unwrap_err().kind(), io::ErrorKind::InvalidData);
        // Nothing else stays behind.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
