//! Desktop-only release checks. Neither the remote nor release metadata can
//! choose an installer URL, a program to run, or a signing key.
mod session;
pub(crate) use session::Session;
// Each system replaces the app in its own way behind the same functions:
// `can_replace`, `prepare`, `startup` and `acknowledge`.
#[cfg(unix)]
pub(crate) mod unix;
#[cfg(unix)]
pub(crate) use unix as restart;
#[cfg(target_os = "macos")]
#[path = "updates/mac.rs"]
mod bundle;
#[cfg(target_os = "linux")]
#[path = "updates/linux.rs"]
mod bundle;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows as restart;
#[cfg(windows)]
use windows as bundle;
use super::Desktop;
use anyhow::{Context as _, Result, ensure};
use gpui::Context;
use reqwest::{Client, Response, StatusCode};
use ring::{digest, signature};
use semver::Version;
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

const API: &str = "https://api.github.com/repos/Krydix/Lichtsaal/releases/latest";
const RELEASES: &str = "https://github.com/Krydix/Lichtsaal/releases/download";
const KEY: Option<&str> = option_env!("LICHTSAAL_UPDATE_PUBLIC_KEY");
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_METADATA: u64 = 256 * 1024;

fn package(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("Lichtsaal-macOS-arm64.pkg"),
        ("macos", "x86_64") => Some("Lichtsaal-macOS-x86_64.pkg"),
        ("windows", "x86_64") => Some("Lichtsaal-windows-x64-setup.exe"),
        ("linux", "x86_64") => Some("Lichtsaal-linux-amd64.deb"),
        ("linux", "aarch64") => Some("Lichtsaal-linux-arm64.deb"),
        _ => None,
    }
}

fn newer(release: &Value, current: &Version) -> Result<Option<Version>> {
    ensure!(
        release["draft"] == false && release["prerelease"] == false,
        "Not a stable release"
    );
    let tag = release["tag_name"]
        .as_str()
        .and_then(|s| s.strip_prefix('v'))
        .context("Missing version")?;
    let version = Version::parse(tag)?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "Expected a stable version"
    );
    Ok((version > *current).then_some(version))
}

#[derive(Clone, Debug)]
pub(super) struct Installer {
    version: Version,
    name: &'static str,
    /// Replaces the running app instead of opening an installer.
    restart: bool,
    size: u64,
    hash: [u8; 32],
    #[cfg(unix)]
    proof: std::sync::Arc<(Vec<u8>, Vec<u8>)>,
}

fn manifest(key: &str, body: &[u8], sig: &[u8], version: Version, name: &'static str) -> Result<Installer> {
    let public: [u8; 32] = hex::decode(key)?.try_into().ok().context("Invalid update key")?;
    signature::UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(body, sig)
        .map_err(|_| anyhow::anyhow!("Invalid release signature"))?;
    let data: Value = serde_json::from_slice(body)?;
    ensure!(data["version"] == version.to_string(), "Wrong manifest version");
    let entry = &data["files"][name];
    let size = entry["size"].as_u64().context("Missing package")?;
    ensure!((1..=MAX_PACKAGE).contains(&size), "Invalid package size");
    let hash = hex::decode(entry["sha256"].as_str().context("Missing digest")?)?
        .try_into()
        .ok()
        .context("Invalid digest")?;
    Ok(Installer {
        version,
        name,
        restart: name == bundle::PACKAGE,
        size,
        hash,
        #[cfg(unix)]
        proof: std::sync::Arc::new((body.to_vec(), sig.to_vec())),
    })
}

async fn small(mut response: Response) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= MAX_METADATA as usize, "Oversized metadata");
        bytes.extend(chunk);
    }
    Ok(bytes)
}

fn folder() -> Result<PathBuf> {
    let cache = dirs::cache_dir().context("Missing cache folder")?;
    Ok(cache.join("Lichtsaal").join("updates"))
}

impl Installer {
    fn path(&self) -> Result<PathBuf> {
        // Keep only one package. Every reuse and launch rechecks the signed digest.
        Ok(folder()?.join(self.name))
    }

    fn verify(&self, path: &Path) -> Result<()> {
        let meta = path.symlink_metadata()?;
        ensure!(meta.is_file() && meta.len() == self.size, "Wrong installer size");
        let mut file = std::fs::File::open(path)?.take(self.size + 1);
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut buf = [0; 65536];
        loop {
            let count = file.read(&mut buf)?;
            if count == 0 {
                break;
            }
            hash.update(&buf[..count]);
        }
        ensure!(hash.finish().as_ref() == self.hash, "Wrong installer digest");
        Ok(())
    }

    async fn download(&self, client: &Client) -> Result<()> {
        let path = self.path()?;
        let dir = path.parent().context("Missing parent")?;
        platform::private_dir(dir)?;
        let cached = self.clone();
        let existing = path.clone();
        if tokio::task::spawn_blocking(move || cached.verify(&existing).is_ok()).await? {
            return Ok(());
        }
        let mut response = client
            .get(format!("{RELEASES}/v{}/{}", self.version, self.name))
            .timeout(Duration::from_secs(300))
            .send()
            .await?
            .error_for_status()?;
        let temp = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
        let mut file = tokio::fs::File::create(&temp).await?;
        let mut count = 0;
        let mut hash = digest::Context::new(&digest::SHA256);
        while let Some(chunk) = response.chunk().await? {
            count += chunk.len() as u64;
            ensure!(count <= self.size, "Oversized download");
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        ensure!(
            count == self.size && hash.finish().as_ref() == self.hash,
            "Bad download"
        );
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        temp.persist(path)?;
        Ok(())
    }

    pub(super) fn restart(&self) -> bool {
        self.restart
    }

    /// Whether a program took the installer.
    fn launch(&self) -> Result<bool> {
        ensure!(!self.restart(), "This update replaces the app itself");
        let path = self.path()?;
        self.verify(&path)?;
        #[cfg(target_os = "macos")]
        std::process::Command::new("/usr/bin/open").arg(&path).spawn()?;
        #[cfg(target_os = "linux")]
        let opened = opened(std::process::Command::new("xdg-open").arg(&path));
        #[cfg(windows)]
        std::process::Command::new(&path).spawn()?;
        #[cfg(not(target_os = "linux"))]
        let opened = true;
        Ok(opened)
    }
}

/// xdg-open reports with its exit code whether a program accepts the file.
/// It may also stay open for as long as that program runs.
#[cfg(target_os = "linux")]
fn opened(command: &mut std::process::Command) -> bool {
    let Ok(mut child) = command.spawn() else { return false };
    for _ in 0..50 {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return false,
        }
    }
    true
}

#[derive(Clone, Default)]
pub(super) enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Unpublished,
    Available(Version),
    Ready(Installer),
    Opening,
    /// No program on this computer opens the installer.
    Manual(Installer),
    Waiting(Installer),
    Restarting,
    Restored,
    RestartFailed,
    Error,
}

impl State {
    pub fn message(&self) -> String {
        match self {
            Self::Idle => return String::new(),
            Self::Checking => "Checking GitHub and preparing any signed update…",
            Self::Current => "You're up to date.",
            Self::Unpublished => "No stable release has been published yet.",
            Self::Available(v) => return format!("Version {v} is available on GitHub."),
            Self::Ready(pkg) => return format!("Version {} is ready to install.", pkg.version),
            Self::Waiting(_) => "Update scheduled. Lichtsaal will restart when playback stops.",
            Self::Restarting => "Preparing the new app. Lichtsaal will reopen automatically…",
            Self::Restored => "The update could not start. Your previous version has been restored.",
            Self::RestartFailed => "Could not replace the app. Check free space and write access, or install from View releases.",
            Self::Manual(pkg) => {
                let path = pkg.path().map(|path| path.display().to_string()).unwrap_or_default();
                return format!("No program on this computer opens the installer. Install it from a terminal: {path}");
            }
            Self::Opening => "Verifying the installer…",
            Self::Error => "Could not check or verify the update. Try again or view releases.",
        }
        .to_owned()
    }
}

async fn check() -> Result<State> {
    let client = Client::builder()
        .user_agent(concat!("Lichtsaal/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .timeout(Duration::from_secs(20))
        .build()?;
    let response = client.get(API).send().await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(State::Unpublished);
    }
    let release = serde_json::from_slice(&small(response.error_for_status()?).await?)?;
    let Some(version) = newer(&release, &Version::parse(env!("CARGO_PKG_VERSION"))?)? else {
        return Ok(State::Current);
    };
    let (Some(key), Some(name)) = (
        KEY.filter(|k| !k.is_empty()),
        package(std::env::consts::OS, std::env::consts::ARCH),
    ) else {
        return Ok(State::Available(version));
    };
    let base = format!("{RELEASES}/v{version}/Lichtsaal-updates.json");
    let body = small(client.get(&base).send().await?.error_for_status()?).await?;
    let sig = small(client.get(format!("{base}.sig")).send().await?.error_for_status()?).await?;
    // A release may only hold the installer. Never use an unsigned file.
    let listed = serde_json::from_slice::<Value>(&body)?["files"].get(bundle::PACKAGE).is_some();
    let replace = listed && restart::can_replace();
    #[cfg(target_os = "linux")]
    if !replace && bundle::is_image() {
        // The Debian package would install a second copy.
        return Ok(State::Available(version));
    }
    let mut installer = manifest(key, &body, &sig, version, if replace { bundle::PACKAGE } else { name })?;
    installer.restart = replace;
    installer.download(&client).await?;
    Ok(State::Ready(installer))
}

impl Desktop {
    pub fn start_updates(&mut self, cx: &mut Context<Self>) {
        self.auto_update(cx);
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(86400)).await;
                if view.update(cx, |d, cx| d.auto_update(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn auto_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.live.update_state, State::Restored) {
            return;
        }
        if self.preferences["autoUpdate"] == true {
            self.check_update(cx);
        }
    }

    pub(super) fn check_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.live.update_state, State::Restarting | State::Waiting(_)) {
            return;
        }
        if matches!(self.live.update_state, State::Checking | State::Opening) {
            return;
        }
        self.live.update_state = State::Checking;
        let task = self.services.runtime.spawn(check());
        cx.spawn(async move |view, cx| {
            let state = match task.await {
                Ok(Ok(s)) => s,
                _ => State::Error,
            };
            let _ = view.update(cx, |d, cx| {
                d.live.update_state = state;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn install_update(&mut self, cx: &mut Context<Self>) {
        if let State::Waiting(package) = &self.live.update_state {
            self.live.update_state = State::Ready(package.clone());
            cx.notify();
            return;
        }
        let State::Ready(package) = &self.live.update_state else {
            return;
        };
        let package = package.clone();
        if package.restart() {
            self.restart_update(package, cx);
            return;
        }
        self.live.update_state = State::Opening;
        let installer = package.clone();
        let task = self.services.runtime.spawn_blocking(move || installer.launch());
        cx.spawn(async move |view, cx| {
            let opened = task.await;
            let _ = view.update(cx, |d, cx| {
                d.live.update_state = match opened {
                    Ok(Ok(true)) => return cx.quit(),
                    Ok(Ok(false)) => State::Manual(package),
                    _ => State::Error,
                };
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    #[cfg(target_os = "linux")]
    #[test]
    fn an_installer_without_a_program_keeps_the_app_open() {
        assert!(opened(&mut std::process::Command::new("true")));
        assert!(!opened(&mut std::process::Command::new("false")));
        assert!(!opened(&mut std::process::Command::new("lichtsaal-no-such-program")));
    }

    #[test]
    fn stable_versions_only() {
        let installed = Version::parse("1.9.9").unwrap();
        let release = |tag: &str| json!({"tag_name":tag,"draft":false,"prerelease":false});
        assert!(newer(&release("v1.10.0"), &installed).unwrap().is_some());
        for v in ["v1.8.0", "v1.9.9"] {
            assert!(newer(&release(v), &installed).unwrap().is_none());
        }
        for v in ["v2.0.0-beta", "v2.0.0/../x", "v2.0.0+build"] {
            assert!(newer(&release(v), &installed).is_err());
        }
        let mut draft = release("v2.0.0");
        draft["draft"] = true.into();
        assert!(newer(&draft, &installed).is_err());
    }

    #[test]
    fn signature_binds_version_target_and_artifact() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key = hex::encode(pair.public_key().as_ref());
        let name = package("windows", "x86_64").unwrap();
        let v = Version::parse("1.0.0").unwrap();
        let hash = hex::encode(digest::digest(&digest::SHA256, b"ok"));
        let doc = json!({"version":"1.0.0","files":{(name):{"size":2,"sha256":hash}}}).to_string();
        let sig = pair.sign(doc.as_bytes());
        let read = |s: &str, version: Version, target| manifest(&key, s.as_bytes(), sig.as_ref(), version, target);
        assert!(read(&format!("{doc} "), v.clone(), name).is_err());
        assert!(read(&doc, Version::parse("2.0.0").unwrap(), name).is_err());
        assert!(read(&doc, v.clone(), "different").is_err());
        assert!(package("windows", "aarch64").is_none());
        let package = read(&doc, v, name).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, b"ok").unwrap();
        package.verify(&path).unwrap();
        std::fs::write(&path, b"no").unwrap();
        assert!(package.verify(&path).is_err());
    }
}
