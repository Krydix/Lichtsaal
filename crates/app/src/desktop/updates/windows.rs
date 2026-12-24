//! Replaces the app on Windows. The signed installer waits for this process,
//! exchanges the files without a window and opens the app again, whether or not
//! the files changed. See packaging/windows/Lichtsaal.iss.
use super::{Installer, session::Session};
use anyhow::{Context as _, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::System::Threading::CreateMutexW;

const RESTART: &str = "--lichtsaal-update-restart";

/// What an app that replaces itself downloads.
pub(super) const PACKAGE: &str = "Lichtsaal-windows-x64-setup.exe";

/// The folder of a copy that setup installed. The ZIP is left alone.
fn installed() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("Missing app folder")?;
    ensure!(
        exe.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Lichtsaal.exe")) && dir.join("unins000.exe").is_file(),
        "Not installed by setup"
    );
    // Setup runs without administrator rights as well.
    tempfile::tempfile_in(dir)?;
    Ok(dir.to_owned())
}

pub(super) fn can_replace() -> bool {
    installed().is_ok()
}

#[derive(Serialize, Deserialize)]
struct Note {
    /// The version that setup was meant to install.
    version: Version,
    session: Session,
}

fn note() -> Result<PathBuf> {
    Ok(super::folder()?.join("restart.json"))
}

/// Setup waits until the mutex of this name is gone with this process.
pub(super) struct Handoff {
    setup: PathBuf,
    dir: PathBuf,
    version: Version,
    mutex: String,
}

pub(super) fn prepare(pkg: &Installer) -> Result<Handoff> {
    let setup = pkg.path()?;
    pkg.verify(&setup)?;
    let mutex = format!("Lichtsaal-update-{}", std::process::id());
    let name: Vec<u16> = mutex.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated and default security is allowed. The
    // handle is never closed, so Windows removes the mutex with this process.
    ensure!(!unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) }.is_null(), "Could not announce the update");
    Ok(Handoff { setup, dir: installed()?, version: pkg.version.clone(), mutex })
}

impl Handoff {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.setup);
        command
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOCANCEL", "/SP-"])
            .arg(format!("/DIR={}", self.dir.display()))
            .arg(format!("/UPDATEFROM={}", self.mutex));
        command
    }

    /// The app has to quit after this.
    pub(super) fn finish(self, session: &Session) -> Result<()> {
        let note = note()?;
        platform::files::write_private(&note, &serde_json::to_vec(&NoteRef { version: &self.version, session })?)?;
        if let Err(error) = self.command().spawn() {
            let _ = fs::remove_file(note);
            return Err(error.into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct NoteRef<'a> {
    version: &'a Version,
    session: &'a Session,
}

pub(crate) type Receipt = ();

pub(crate) fn startup() -> Result<Option<(Session, Receipt)>> {
    if std::env::args_os().nth(1).as_deref() != Some(RESTART.as_ref()) {
        return Ok(None);
    }
    // Without a readable note this is an ordinary start.
    Ok(take(&note()?).ok().map(|session| (session, ())))
}

fn take(note: &Path) -> Result<Session> {
    let bytes = fs::read(note)?;
    platform::files::forget_copies(note);
    fs::remove_file(note)?;
    let note: Note = serde_json::from_slice(&bytes)?;
    let mut session = note.session;
    session.rolled_back = note.version != Version::parse(env!("CARGO_PKG_VERSION"))?;
    Ok(session)
}

pub(crate) fn acknowledge((): Receipt) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::updates::session::tests::session;

    #[test]
    fn note_restores_the_session_once_and_tells_a_failed_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("restart.json");
        for (version, failed) in [(env!("CARGO_PKG_VERSION"), false), ("999.0.0", true)] {
            let version = Version::parse(version).unwrap();
            let bytes = serde_json::to_vec(&NoteRef { version: &version, session: &session() }).unwrap();
            platform::files::write_private(&path, &bytes).unwrap();
            assert_eq!(take(&path).unwrap().rolled_back, failed);
            assert!(take(&path).is_err());
        }
    }

    #[test]
    fn setup_is_quiet_and_stays_in_the_same_folder() {
        let handoff = Handoff {
            setup: "setup.exe".into(),
            dir: r"C:\My Apps\Lichtsaal".into(),
            version: Version::new(1, 0, 0),
            mutex: "name".into(),
        };
        let command = handoff.command();
        let args: Vec<_> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert!(args.contains(&"/VERYSILENT".to_owned()));
        assert_eq!(args[args.len() - 2..], [r"/DIR=C:\My Apps\Lichtsaal", "/UPDATEFROM=name"]);
    }
}
