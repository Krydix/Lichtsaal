//! The AppImage on Linux and how an update takes its place. A copy from the
//! Debian package belongs to the package manager and is never replaced here.
use super::Installer;
use anyhow::{Context as _, Result, ensure};
use std::{
    ffi::CString,
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
};

/// What an app that replaces itself downloads.
pub(super) const PACKAGE: &str = "Lichtsaal-linux-x86_64.AppImage";

/// Whether this process came out of an AppImage. The variables alone may
/// belong to another one that started this app.
pub(super) fn is_image() -> bool {
    let mounted = || {
        let root = fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
        Some(std::env::current_exe().ok()?.canonicalize().ok()?.starts_with(root))
    };
    mounted() == Some(true)
}

pub(super) fn installed() -> Result<PathBuf> {
    ensure!(cfg!(target_arch = "x86_64") && is_image(), "Not an AppImage");
    let image = PathBuf::from(std::env::var_os("APPIMAGE").context("Missing AppImage path")?).canonicalize()?;
    ensure!(image.is_file(), "Not an AppImage file");
    Ok(image)
}

/// What starts the app at this place.
pub(super) fn executable(app: &Path) -> PathBuf {
    app.to_owned()
}

/// A file only needs a writable folder, and the caller creates one inside it.
pub(super) fn movable(_: &Path) -> Result<()> {
    Ok(())
}

pub(super) fn stage(pkg: &Installer, cached: &Path, dir: &Path) -> Result<PathBuf> {
    // Verify a private copy so a replaced cache entry cannot change what starts.
    let app = dir.join(PACKAGE);
    let mut file = fs::File::create_new(&app)?;
    std::io::copy(&mut fs::File::open(cached)?.take(pkg.size + 1), &mut file)?;
    file.sync_all()?;
    drop(file);
    pkg.verify(&app)?;
    validate(&app)?;
    fs::set_permissions(&app, fs::Permissions::from_mode(0o755))?;
    Ok(app)
}

/// Reject another file type or architecture before closing the current app.
fn validate(app: &Path) -> Result<()> {
    let mut header = [0; 20];
    fs::File::open(app)?.read_exact(&mut header)?;
    ensure!(
        header.starts_with(b"\x7fELF\x02\x01") && &header[8..11] == b"AI\x02" && header[18..] == [62, 0],
        "Expected an AppImage for x86_64"
    );
    Ok(())
}

pub(super) fn exchange(a: &Path, b: &Path) -> Result<()> {
    let first = CString::new(a.as_os_str().as_bytes())?;
    let second = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, NUL-terminated strings. A single filesystem
    // transaction keeps the original path populated at all times.
    let done =
        unsafe { libc::renameat2(libc::AT_FDCWD, first.as_ptr(), libc::AT_FDCWD, second.as_ptr(), libc::RENAME_EXCHANGE) };
    if done == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) {
        return Err(error.into());
    }
    // Some network and removable filesystems cannot swap. Never leave the
    // original path empty for longer than this.
    let aside = b.with_extension("previous");
    fs::rename(a, &aside)?;
    if let Err(error) = fs::rename(b, a) {
        fs::rename(&aside, a)?;
        return Err(error.into());
    }
    fs::rename(&aside, b)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_image_for_this_architecture_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        let mut header = *b"\x7fELF\x02\x01\x01\0AI\x02\0\0\0\0\0\x02\0\x3e\0";
        fs::write(&app, header).unwrap();
        validate(&app).unwrap();
        header[18] = 183;
        fs::write(&app, header).unwrap();
        assert!(validate(&app).is_err());
        fs::write(&app, "#!/bin/sh\necho no image\n").unwrap();
        assert!(validate(&app).is_err());
    }
}
