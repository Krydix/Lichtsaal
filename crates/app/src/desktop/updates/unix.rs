//! Replaces the app on macOS and Linux. The installed executable doubles as a
//! short-lived supervisor. It accepts signed metadata, never a path or command.
//! No admin rights or shell scripts.
use super::{Installer, KEY, MAX_METADATA, bundle, manifest, session::Session};
use anyhow::{Context as _, Result, ensure};
use semver::Version;
use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::AsFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

const HELPER: &str = "--lichtsaal-update-helper";
const RESTART: &str = "--lichtsaal-update-restart";
const LIMIT: usize = 1024 * 1024;
const READY: u8 = 1;

/// Otherwise the update opens the installer, which asks for an administrator.
pub(super) fn can_replace() -> bool {
    bundle::installed()
        .and_then(|app| {
            bundle::movable(&app)?;
            workspace(&app)
        })
        .is_ok()
}

pub(super) fn workspace(app: &Path) -> Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(".Lichtsaal-update-")
        .tempdir_in(app.parent().context("Missing app folder")?)?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    Ok(dir)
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

/// A supervisor that has checked the new version and waits for this app to quit.
pub(super) struct Handoff(UnixStream);

pub(super) fn prepare(pkg: &Installer) -> Result<Handoff> {
    let (mut child, mut pipe) = spawn(&bundle::executable(&bundle::installed()?), HELPER)?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    send(&mut pipe, pkg.version.to_string().as_bytes())?;
    send(&mut pipe, &pkg.proof.0)?;
    send(&mut pipe, &pkg.proof.1)?;
    ready(&mut pipe)?;
    Ok(Handoff(pipe))
}

impl Handoff {
    /// The app has to quit after this.
    pub(super) fn finish(mut self, session: &Session) -> Result<()> {
        self.0.set_read_timeout(Some(Duration::from_secs(2)))?;
        send(&mut self.0, &serde_json::to_vec(session)?)?;
        ready(&mut self.0)?;
        // Stays open until this process is gone. The supervisor waits for that.
        std::mem::forget(self.0);
        Ok(())
    }
}

/// Waits for the backend and its instance lock to be gone.
fn wait_for_exit(pipe: &mut UnixStream) -> Result<()> {
    pipe.set_read_timeout(Some(Duration::from_secs(30)))?;
    let count = pipe.read(&mut [0]).context("App did not quit")?;
    ensure!(count == 0, "Unexpected update message");
    Ok(())
}

fn launch(app: &Path, session: &[u8]) -> Result<()> {
    let (mut child, mut pipe) = spawn(&bundle::executable(app), RESTART)?;
    if let Err(e) = send(&mut pipe, session).and_then(|_| ready(&mut pipe)) {
        let _ = child.kill();
        child.wait()?;
        return Err(e);
    }
    Ok(())
}

fn replace(app: &Path, staged: &Path, dir: tempfile::TempDir, session: &mut Session) -> Result<()> {
    let bytes = serde_json::to_vec(session)?;
    if let Err(e) = bundle::exchange(app, staged) {
        eprintln!("Could not install update: {e:#}");
        session.rolled_back = true;
        return launch(app, &serde_json::to_vec(session)?);
    }
    if let Err(error) = launch(app, &bytes) {
        eprintln!("Update startup failed: {error:#}");
        if let Err(e) = bundle::exchange(app, staged) {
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
    let app = bundle::installed()?;
    // Fail while the old app is still open, not after it has quit.
    bundle::movable(&app)?;
    let original = app.metadata()?;
    let version = Version::parse(std::str::from_utf8(&receive(&mut pipe, 128)?)?)?;
    ensure!(
        version > Version::parse(env!("CARGO_PKG_VERSION"))? && version.pre.is_empty() && version.build.is_empty(),
        "Invalid upgrade"
    );
    let body = receive(&mut pipe, MAX_METADATA as usize)?;
    let signature = receive(&mut pipe, 64)?;
    let pkg = manifest(KEY.context("Missing signing key")?, &body, &signature, version, bundle::PACKAGE)?;
    let dir = workspace(&app)?;
    let staged = bundle::stage(&pkg, &pkg.path()?, dir.path())?;
    pipe.write_all(&[READY])?;
    let mut session: Session = serde_json::from_slice(&receive(&mut pipe, LIMIT)?)?;
    pipe.write_all(&[READY])?;
    wait_for_exit(&mut pipe)?;
    let current = app.symlink_metadata()?;
    ensure!(
        current.dev() == original.dev() && current.ino() == original.ino(),
        "The installed app changed"
    );
    replace(&app, &staged, dir, &mut session)
}

/// Answers the supervisor once the new window is up.
pub(crate) type Receipt = UnixStream;

pub(crate) fn startup() -> Result<Option<(Session, Receipt)>> {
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

pub(crate) fn acknowledge(mut pipe: Receipt) {
    let _ = pipe.write_all(&[READY]);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::desktop::updates::session::tests::session;
    use gpui::WindowBounds;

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

    #[test]
    fn supervisor_waits_until_the_app_is_gone() {
        let (app, mut helper) = UnixStream::pair().unwrap();
        let quit = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(app);
        });
        wait_for_exit(&mut helper).unwrap();
        assert!(quit.is_finished() || quit.join().is_ok());
    }

    pub(in crate::desktop::updates) fn fixture(app: &Path, result: &str) {
        let binary = bundle::executable(app);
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
            let old = app.metadata().unwrap().ino();
            if outcome != "missing" {
                fixture(&staged, if outcome == "ready" { ok } else { "exit 1" });
            }
            let mut s = session();
            replace(&app, &staged, dir, &mut s).unwrap();
            assert_eq!(s.rolled_back, outcome != "ready");
            assert_eq!(app.metadata().unwrap().ino() == old, s.rolled_back);
            assert!(!staged.parent().unwrap().exists());
        }
    }
}
