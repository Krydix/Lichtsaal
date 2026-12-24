//! The app bundle on a Mac and how an update takes its place.
use super::Installer;
use anyhow::{Context as _, Result, ensure};
use semver::Version;
use std::{
    ffi::CString,
    fs,
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};

/// What an app that replaces itself downloads.
pub(super) const PACKAGE: &str = "Lichtsaal-macOS-arm64.zip";
const BINARY: &str = "Contents/MacOS/Lichtsaal";

/// What starts the app at this place.
pub(super) fn executable(app: &Path) -> PathBuf {
    app.join(BINARY)
}

pub(super) fn installed() -> Result<PathBuf> {
    ensure!(cfg!(target_arch = "aarch64"), "Updates are only built for Apple Silicon");
    let exe = std::env::current_exe()?.canonicalize()?;
    let app = exe.ancestors().nth(3).context("Not an application")?;
    ensure!(
        app.extension().is_some_and(|s| s == "app") && app.join(BINARY) == exe,
        "Not a Lichtsaal bundle"
    );
    ensure!(
        !app.components().any(|c| c.as_os_str() == "AppTranslocation"),
        "Move Lichtsaal to Applications first"
    );
    Ok(app.to_owned())
}

/// A writable parent folder is not enough. Moving a folder into another one also
/// needs write access to the folder itself, and the PKG installs the app as root.
pub(super) fn movable(app: &Path) -> Result<()> {
    let path = CString::new(app.as_os_str().as_bytes())?;
    // SAFETY: the path is a live, NUL-terminated string.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
        return Err(std::io::Error::last_os_error()).context("No permission to replace the app");
    }
    Ok(())
}

fn validate(app: &Path, version: &Version) -> Result<()> {
    ensure!(
        app.symlink_metadata()?.is_dir() && app.join(BINARY).symlink_metadata()?.is_file(),
        "Invalid app"
    );
    ensure!(
        app.join("Contents/Resources/ui/index.html").metadata()?.len() > 0,
        "Missing phone remote"
    );
    // The Mac release job produces a thin arm64 executable. Reject a mixed
    // architecture upload before closing the current app.
    let mut header = [0; 8];
    fs::File::open(app.join(BINARY))?.read_exact(&mut header)?;
    ensure!(
        header == [0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 1],
        "Expected an arm64 Mach-O executable"
    );
    let plist = app.join("Contents/Info.plist");
    for (field, expected) in [
        ("CFBundleIdentifier", "com.krydix.Lichtsaal"),
        ("CFBundleExecutable", "Lichtsaal"),
        ("CFBundleShortVersionString", version.to_string().as_str()),
    ] {
        let out = Command::new("/usr/bin/plutil")
            .args(["-extract", field, "raw"])
            .arg(&plist)
            .output()?;
        ensure!(
            out.status.success() && std::str::from_utf8(&out.stdout)?.trim() == expected,
            "Unexpected {field}"
        );
    }
    ensure!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app)
            .status()?
            .success(),
        "Invalid app signature"
    );
    Ok(())
}

pub(super) fn stage(pkg: &Installer, cached: &Path, dir: &Path) -> Result<PathBuf> {
    // Verify a private copy so a replaced cache entry cannot change what ditto reads.
    let zip = dir.join(PACKAGE);
    let mut source = fs::File::open(cached)?.take(pkg.size + 1);
    std::io::copy(&mut source, &mut fs::File::create_new(&zip)?)?;
    pkg.verify(&zip)?;
    ensure!(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&zip)
            .arg(dir)
            .status()?
            .success(),
        "Extraction failed"
    );
    let app = dir.join("Lichtsaal.app");
    validate(&app, &pkg.version)?;
    Ok(app)
}

pub(super) fn exchange(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, NUL-terminated strings. A single filesystem
    // transaction keeps the original installation path populated at all times.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::updates::{manifest, unix::{tests::fixture, workspace}};
    use std::os::unix::fs::PermissionsExt;

    // An app installed by the PKG belongs to root. Only its folder is writable.
    #[test]
    fn unwritable_bundle_is_refused_before_quitting() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Lichtsaal.app");
        fixture(&app, "exit 0");
        movable(&app).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o555)).unwrap();
        let dir = workspace(&app).unwrap();
        let staged = dir.path().join("Lichtsaal.app");
        fixture(&staged, "exit 0");
        assert!(exchange(&app, &staged).is_err());
        assert!(movable(&app).is_err());
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Run after make mac, using the freshly built archive without launching it.
    #[test]
    #[ignore = "requires a packaged Mac release"]
    fn verify_packaged_update() {
        use ring::{
            digest,
            signature::{Ed25519KeyPair, KeyPair},
        };
        let path = PathBuf::from(std::env::var_os("LICHTSAAL_TEST_ZIP").unwrap());
        let bytes = fs::read(&path).unwrap();
        let key = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let version = Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        let doc = serde_json::json!({"version":version.to_string(),"files":{(PACKAGE):{
            "size":bytes.len(),"sha256":hex::encode(digest::digest(&digest::SHA256,&bytes))
        }}})
        .to_string();
        let pkg = manifest(
            &hex::encode(key.public_key().as_ref()),
            doc.as_bytes(),
            key.sign(doc.as_bytes()).as_ref(),
            version,
            PACKAGE,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = stage(&pkg, &path, dir.path()).unwrap();
        assert!(validate(&app, &Version::new(0, 0, 0)).is_err());
        let bad = dir.path().join("bad.zip");
        let mut bytes = bytes;
        bytes[0] ^= 1;
        fs::write(&bad, bytes).unwrap();
        let other = tempfile::tempdir().unwrap();
        let err = stage(&pkg, &bad, other.path()).unwrap_err();
        assert_eq!(err.to_string(), "Wrong installer digest");
        assert!(!other.path().join("Lichtsaal.app").exists());
    }
}
