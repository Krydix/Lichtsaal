//! The installed executable doubles as a short-lived supervisor. It accepts
//! signed metadata, never a path or command. No admin rights or shell scripts.
use super::{Desktop, Installer, KEY, MAC_ZIP, MAX_METADATA, State, manifest};
use crate::desktop::{Location, model::Page};
use anyhow::{Context as _, Result, ensure};
use gpui::{Bounds, Context, WindowBounds, point, px, size};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs,
    io::{Read, Write},
    os::{
        fd::AsFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const HELPER: &str = "--lichtsaal-update-helper";
const RESTART: &str = "--lichtsaal-update-restart";
const BINARY: &str = "Contents/MacOS/Lichtsaal";
const LIMIT: usize = 1024 * 1024;
const READY: u8 = 1;

fn bundle() -> Result<PathBuf> {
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

fn workspace(app: &Path) -> Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(".Lichtsaal-update-")
        .tempdir_in(app.parent().context("Missing app folder")?)?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// A writable parent folder is not enough. Moving a folder into another one also
/// needs write access to the folder itself, and the PKG installs the app as root.
fn movable(app: &Path) -> Result<()> {
    let path = CString::new(app.as_os_str().as_bytes())?;
    // SAFETY: the path is a live, NUL-terminated string.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
        return Err(std::io::Error::last_os_error()).context("No permission to replace the app");
    }
    Ok(())
}

/// Otherwise the update uses the PKG, which asks for an administrator.
pub(crate) fn can_replace() -> bool {
    bundle()
        .and_then(|app| {
            movable(&app)?;
            workspace(&app)
        })
        .is_ok()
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

fn stage(pkg: &Installer, cached: &Path, dir: &Path) -> Result<PathBuf> {
    // Verify a private copy so a replaced cache entry cannot change what ditto reads.
    let zip = dir.join(MAC_ZIP);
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

fn exchange(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, NUL-terminated strings. A single filesystem
    // transaction keeps the original installation path populated at all times.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn send(pipe: &mut UnixStream, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= LIMIT, "Update message too large");
    pipe.write_all(&(bytes.len() as u32).to_be_bytes())?;
    pipe.write_all(bytes)?;
    Ok(())
}

fn receive(pipe: &mut UnixStream, limit: usize) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    pipe.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!(len <= limit, "Update message too large");
    let mut bytes = vec![0; len];
    pipe.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn spawn(exe: &Path, mode: &str) -> Result<(Child, UnixStream)> {
    let (parent, child) = UnixStream::pair()?;
    parent.set_read_timeout(Some(Duration::from_secs(90)))?;
    parent.set_write_timeout(Some(Duration::from_secs(5)))?;
    let child = Command::new(exe)
        .arg(mode)
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(child)))
        .spawn()?;
    Ok((child, parent))
}

fn ready(pipe: &mut UnixStream) -> Result<()> {
    let mut byte = [0];
    pipe.read_exact(&mut byte)?;
    ensure!(byte[0] == READY, "Update aborted");
    Ok(())
}

fn prepare(pkg: &Installer) -> Result<UnixStream> {
    let (mut child, mut pipe) = spawn(&std::env::current_exe()?, HELPER)?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    send(&mut pipe, pkg.version.to_string().as_bytes())?;
    send(&mut pipe, &pkg.proof.0)?;
    send(&mut pipe, &pkg.proof.1)?;
    ready(&mut pipe)?;
    Ok(pipe)
}

fn launch(app: &Path, session: &[u8]) -> Result<()> {
    let (mut child, mut pipe) = spawn(&app.join(BINARY), RESTART)?;
    if let Err(e) = send(&mut pipe, session).and_then(|_| ready(&mut pipe)) {
        let _ = child.kill();
        child.wait()?;
        return Err(e);
    }
    Ok(())
}

fn replace(app: &Path, staged: &Path, dir: tempfile::TempDir, session: &mut Session) -> Result<()> {
    let bytes = serde_json::to_vec(session)?;
    if let Err(e) = exchange(app, staged) {
        eprintln!("Could not install update: {e:#}");
        session.rolled_back = true;
        return launch(app, &serde_json::to_vec(session)?);
    }
    if let Err(error) = launch(app, &bytes) {
        eprintln!("Update startup failed: {error:#}");
        if let Err(e) = exchange(app, staged) {
            // Never clean up the only remaining working copy on rollback failure.
            let backup = dir.keep();
            anyhow::bail!("Previous app retained at {}: {e}", backup.display());
        }
        session.rolled_back = true;
        launch(app, &serde_json::to_vec(session)?)?;
    }
    // TempDir removes the old bundle only after the new app reports readiness.
    Ok(())
}

fn supervise(mut pipe: UnixStream) -> Result<()> {
    // SAFETY: getppid has no arguments or preconditions.
    let parent = unsafe { libc::getppid() };
    ensure!(parent > 1, "Missing running app");
    let app = bundle()?;
    // Fail while the old app is still open, not after it has quit.
    movable(&app)?;
    let original = app.metadata()?;
    let version = Version::parse(std::str::from_utf8(&receive(&mut pipe, 128)?)?)?;
    ensure!(
        version > Version::parse(env!("CARGO_PKG_VERSION"))? && version.pre.is_empty() && version.build.is_empty(),
        "Invalid upgrade"
    );
    let body = receive(&mut pipe, MAX_METADATA as usize)?;
    let signature = receive(&mut pipe, 64)?;
    let pkg = manifest(KEY.context("Missing signing key")?, &body, &signature, version, MAC_ZIP)?;
    let dir = workspace(&app)?;
    let staged = stage(&pkg, &pkg.path()?, dir.path())?;
    pipe.write_all(&[READY])?;
    let mut session: Session = serde_json::from_slice(&receive(&mut pipe, LIMIT)?)?;
    pipe.write_all(&[READY])?;
    let deadline = Instant::now() + Duration::from_secs(30);
    // SAFETY: as above. Wait for the backend and its instance lock to be gone.
    while unsafe { libc::getppid() } == parent {
        ensure!(Instant::now() < deadline, "App did not quit");
        std::thread::sleep(Duration::from_millis(100));
    }
    let current = app.symlink_metadata()?;
    ensure!(
        current.dev() == original.dev() && current.ino() == original.ino(),
        "The installed app changed"
    );
    replace(&app, &staged, dir, &mut session)
}

pub(crate) fn startup() -> Result<Option<(Session, UnixStream)>> {
    let mode = std::env::args_os().nth(1);
    let Some(mode @ (HELPER | RESTART)) = mode.as_ref().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    let mut pipe = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    pipe.set_read_timeout(Some(Duration::from_secs(60)))?;
    if mode == HELPER {
        supervise(pipe)?;
        std::process::exit(0);
    }
    let session = serde_json::from_slice(&receive(&mut pipe, LIMIT)?)?;
    Ok(Some((session, pipe)))
}

pub(crate) fn acknowledge(mut pipe: UnixStream) {
    let _ = pipe.write_all(&[READY]);
}

// Only navigation travels over the private socket. Never serialize forms,
// passwords, pairing codes, or live API responses from Settings.
#[derive(Serialize, Deserialize)]
struct Visit {
    page: Page,
    query: String,
    offset: usize,
    continuation: String,
    unwatched: bool,
    scroll: [f32; 2],
    rail: [f32; 2],
    focused: Option<usize>,
}

impl Visit {
    fn capture(loc: &Location) -> Self {
        Self {
            page: loc.page.clone(),
            query: loc.query.clone(),
            offset: loc.offset,
            continuation: loc.continuation.clone(),
            unwatched: loc.unwatched,
            scroll: loc.scroll.position(),
            rail: loc.rail.position(),
            focused: loc.focused,
        }
    }

    fn location(self) -> Location {
        let mut loc = Location::new(self.page);
        loc.query = self.query;
        loc.offset = self.offset;
        loc.continuation = self.continuation;
        loc.unwatched = self.unwatched;
        loc.scroll.restore(self.scroll);
        loc.rail.restore(self.rail);
        loc.focused = self.focused;
        loc
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Session {
    pub(crate) desktop: bool,
    bounds: [f32; 4],
    fullscreen: bool,
    maximized: bool,
    tab: Option<String>,
    current: Visit,
    history: Vec<Visit>,
    rolled_back: bool,
}

impl Session {
    pub(crate) fn window(&self) -> WindowBounds {
        let [x, y, w, h] = self.bounds;
        let bounds = Bounds::new(point(px(x), px(y)), size(px(w.max(400.)), px(h.max(300.))));
        if self.fullscreen {
            WindowBounds::Fullscreen(bounds)
        } else if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }
}

impl Desktop {
    fn session(&self) -> Session {
        let (window, desktop) = self.update_window.get();
        let b = window.get_bounds();
        let mut current = Visit::capture(&self.location);
        current.focused = self.nav.focused.get();
        Session {
            desktop,
            bounds: [b.origin.x.into(), b.origin.y.into(), b.size.width.into(), b.size.height.into()],
            fullscreen: matches!(window, WindowBounds::Fullscreen(_)),
            maximized: matches!(window, WindowBounds::Maximized(_)),
            tab: self.setup.map(str::to_owned),
            current,
            history: self.history.iter().map(Visit::capture).collect(),
            rolled_back: false,
        }
    }

    pub(crate) fn restore_update_session(&mut self) {
        let Some(s) = self.services.restart.take() else { return };
        self.location = s.current.location();
        self.draft = self.location.query.clone();
        self.nav.restore.set(self.location.focused);
        self.history = s.history.into_iter().map(Visit::location).collect();
        self.setup = s.tab.as_deref().and_then(crate::desktop::view::settings_tab);
        self.live.update_state = if s.rolled_back { State::Restored } else { State::Current };
    }

    pub(crate) fn resume_pending_update(&mut self, cx: &mut Context<Self>) {
        if !self.playing
            && let State::Waiting(pkg) = &self.live.update_state
        {
            self.restart_update(pkg.clone(), cx);
        }
    }

    pub(in crate::desktop) fn restart_update(&mut self, pkg: Installer, cx: &mut Context<Self>) {
        if self.playing {
            self.live.update_state = State::Waiting(pkg);
            cx.notify();
            return;
        }
        self.live.update_state = State::Restarting;
        cx.notify();
        let copy = pkg.clone();
        let task = self.services.runtime.spawn_blocking(move || prepare(&copy));
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |d, cx| {
                // A remote may have started playback while we were unpacking.
                if d.playing {
                    d.live.update_state = State::Waiting(pkg);
                } else if d.form.is_some() || d.editing || d.live.busy || d.confirm.is_some() {
                    d.live.update_state = State::Ready(pkg);
                } else if let Ok(Ok(mut pipe)) = result
                    && let Ok(session) = serde_json::to_vec(&d.session())
                    && pipe.set_read_timeout(Some(Duration::from_secs(2))).is_ok()
                    && send(&mut pipe, &session).and_then(|_| ready(&mut pipe)).is_ok()
                {
                    cx.quit();
                    return;
                } else {
                    d.live.update_state = State::RestartFailed;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::model::Section;

    fn session() -> Session {
        let mut loc = Location::new(Page::Main(Section::Library));
        loc.query = "test query".into();
        loc.unwatched = true;
        loc.scroll.restore([0., -240.]);
        Session {
            desktop: true,
            bounds: [20., 80., 920., 720.],
            fullscreen: true,
            maximized: false,
            tab: None,
            current: Visit::capture(&loc),
            history: vec![Visit::capture(&Location::new(Page::Main(Section::Movies)))],
            rolled_back: false,
        }
    }

    #[test]
    fn bounded_handoff_preserves_window_navigation_and_filters() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        send(&mut client, &serde_json::to_vec(&session()).unwrap()).unwrap();
        let state: Session = serde_json::from_slice(&receive(&mut server, LIMIT).unwrap()).unwrap();
        assert!(matches!(state.window(), WindowBounds::Fullscreen(_)));
        assert_eq!(state.history.len(), 1);
        let loc = state.current.location();
        assert_eq!(loc.query, "test query");
        assert!(loc.unwatched);
        assert_eq!(loc.scroll.position(), [0., -240.]);
        client.write_all(&u32::MAX.to_be_bytes()).unwrap();
        assert!(receive(&mut server, LIMIT).is_err());
    }

    fn fixture(app: &Path, result: &str) {
        let binary = app.join(BINARY);
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, format!("#!/bin/sh\n{result}\n")).unwrap();
        fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn exchange_requires_startup_ack_and_recovers_failed_launch() {
        // Stand-ins consume the framed session and send the same ready byte
        // as the new window. No real player, user profile or server is opened.
        let ok = r#"dd bs=4096 count=1 2>/dev/null >/dev/null; printf '\001' >&0"#;
        for outcome in ["ready", "crash", "missing"] {
            let root = tempfile::tempdir().unwrap();
            let app = root.path().join("Lichtsaal.app");
            fixture(&app, ok);
            let dir = workspace(&app).unwrap();
            let staged = dir.path().join("Lichtsaal.app");
            fs::write(app.join("previous"), "old").unwrap();
            if outcome != "missing" {
                fixture(&staged, if outcome == "ready" { ok } else { "exit 1" });
            }
            let mut s = session();
            replace(&app, &staged, dir, &mut s).unwrap();
            assert_eq!(s.rolled_back, outcome != "ready");
            assert_eq!(app.join("previous").exists(), s.rolled_back);
            assert!(!staged.parent().unwrap().exists());
        }
    }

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
        let doc = serde_json::json!({"version":version.to_string(),"files":{(MAC_ZIP):{
            "size":bytes.len(),"sha256":hex::encode(digest::digest(&digest::SHA256,&bytes))
        }}})
        .to_string();
        let pkg = manifest(
            &hex::encode(key.public_key().as_ref()),
            doc.as_bytes(),
            key.sign(doc.as_bytes()).as_ref(),
            version,
            MAC_ZIP,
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
