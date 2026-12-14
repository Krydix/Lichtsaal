//! Keeps yt-dlp current between app releases on macOS, Windows and Linux.
//!
//! YouTube changes faster than the app ships. `.github/workflows/yt-dlp.yml`
//! tests each new yt-dlp on all three platforms and publishes one list, signed
//! with the app's update key. The list names the pure-Python wheels (Mac and
//! Linux) and the standalone Windows executable with their SHA-256. The app
//! verifies the signature and every hash, refuses native code in wheels, runs
//! the new yt-dlp once and only then switches. The shipped yt-dlp remains the
//! fallback, and an app update that ships a newer one removes the download.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use parking_lot::Mutex;
use ring::signature;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ytsession::YtDlpUpdate;

/// Published by `.github/workflows/yt-dlp.yml` on the `yt-dlp` prerelease.
pub const FEED: &str = "https://github.com/Krydix/Lichtsaal/releases/download/yt-dlp/yt-dlp.json";
/// Raise when `lichtsaal_jsc.py` changes in a way older packages cannot follow.
pub const LAUNCHER: u64 = 1;
const KIND: &str = "lichtsaal-yt-dlp";
/// Hex Ed25519 key, the same one that verifies app installers.
const PUBLIC_KEY: Option<&str> = option_env!("LICHTSAAL_UPDATE_PUBLIC_KEY");
const FIRST_CHECK: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
const WINDOWS_EXE: &str = "yt-dlp.exe";

#[derive(Deserialize)]
struct Envelope {
    /// Base64 of the exact signed manifest bytes.
    manifest: String,
    /// Base64 of the 64-byte Ed25519 signature.
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    kind: String,
    launcher: u64,
    version: String,
    #[serde(default)]
    python: Vec<Download>,
    #[serde(rename = "windows-x64")]
    windows: Option<Download>,
}

#[derive(Deserialize)]
struct Download {
    url: String,
    sha256: String,
    size: u64,
}

/// Where the shipped yt-dlp lives and how an update is tested.
#[derive(Clone, Debug)]
enum Target {
    /// The bundled launcher in `Lichtsaal.app/Contents/Helpers`.
    Mac(PathBuf),
    /// The distribution's yt-dlp, replaced by wheels run with the system Python.
    Linux,
    /// `helpers/yt-dlp.exe` next to `Lichtsaal.exe`.
    Windows(PathBuf),
}

impl Target {
    fn detect() -> Option<Self> {
        if std::env::var_os("YT_DLP_BIN").is_some_and(|value| !value.is_empty()) {
            return None;
        }
        let tool = ytsession::media_tool("YT_DLP_BIN", "yt-dlp");
        let path = PathBuf::from(&tool);
        if path.ends_with("Contents/Helpers/yt-dlp") && path.is_file() {
            return Some(Self::Mac(path));
        }
        if cfg!(windows) && path.ends_with("helpers/yt-dlp.exe") && path.is_file() {
            return Some(Self::Windows(path));
        }
        if cfg!(target_os = "linux") && tool == "yt-dlp" && Path::new(ytsession::SYSTEM_PYTHON).is_file() {
            return Some(Self::Linux);
        }
        None
    }

    fn update(&self, installed: &Path) -> YtDlpUpdate {
        match self {
            Self::Windows(_) => YtDlpUpdate::Executable(installed.join(WINDOWS_EXE)),
            _ => YtDlpUpdate::Packages(installed.to_owned()),
        }
    }

    /// The version a ready folder holds, if it is complete.
    fn installed_version(&self, installed: &Path) -> Option<String> {
        match self {
            Self::Windows(_) => {
                let version = installed.file_name()?.to_str()?;
                (installed.join(WINDOWS_EXE).is_file() && parse_version(version).is_some()).then(|| version.to_owned())
            }
            _ => package_version(installed),
        }
    }

    /// Runs yt-dlp the way the app will and returns the version it reports.
    /// The caller compares it with the expected version, so a silent fallback
    /// to the shipped copy cannot pass for an update.
    async fn run_version(&self, update: Option<&Path>) -> Result<String> {
        let mut command = match (self, update) {
            (Self::Mac(launcher), Some(site)) => {
                // Also runs the JavaScript challenge solver offline.
                let mut command = std::process::Command::new(launcher);
                command.arg("--lichtsaal-self-test").env("LICHTSAAL_YT_DLP_PACKAGES", site);
                command
            }
            (Self::Linux, Some(site)) => {
                let mut command = std::process::Command::new(ytsession::SYSTEM_PYTHON);
                command.args(["-I", "-c", ytsession::PYTHON_YT_DLP, "--version"]).env("LICHTSAAL_YT_DLP_PACKAGES", site);
                command
            }
            (Self::Windows(_), Some(site)) => {
                let mut command = platform::background_command(&site.join(WINDOWS_EXE).to_string_lossy());
                command.arg("--version");
                command
            }
            (Self::Mac(tool) | Self::Windows(tool), None) => {
                let mut command = platform::background_command(&tool.to_string_lossy());
                command.arg("--version");
                command
            }
            (Self::Linux, None) => {
                let mut command = std::process::Command::new("yt-dlp");
                command.arg("--version");
                command
            }
        };
        command.stdin(std::process::Stdio::null());
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(60), command.output())
            .await
            .context("yt-dlp did not finish its self-test")??;
        let reported = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        ensure!(output.status.success() && parse_version(&reported).is_some(),
            "yt-dlp failed its self-test: {}", String::from_utf8_lossy(&output.stderr).trim());
        Ok(reported)
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// A supported yt-dlp and an update key are both present.
    pub enabled: bool,
    /// The version that shipped with the app or the system.
    pub bundled: Option<String>,
    /// The version yt-dlp runs with now.
    pub active: Option<String>,
    pub checking: bool,
    /// Unix seconds of the last completed check.
    pub checked: Option<u64>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct YtDlpUpdates(Arc<Inner>);

struct Inner {
    target: Target,
    root: PathBuf,
    key: Option<[u8; 32]>,
    feed: String,
    client: reqwest::Client,
    status: Mutex<Status>,
    /// Held during checks. True once the shipped version is known.
    prepared: tokio::sync::Mutex<bool>,
}

/// Dotted numeric versions only: yt-dlp uses `YYYY.MM.DD` with an optional
/// build number. This also keeps the version safe to use as a folder name.
fn parse_version(version: &str) -> Option<Vec<u64>> {
    let parts: Vec<_> = version
        .split('.')
        .map(|part| (!part.is_empty() && part.len() <= 8 && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse().ok()).flatten())
        .collect::<Option<_>>()?;
    (3..=4).contains(&parts.len()).then_some(parts)
}

fn newer(candidate: &str, than: Option<&str>) -> bool {
    match (parse_version(candidate), than.and_then(parse_version)) {
        (Some(candidate), Some(than)) => candidate > than,
        (Some(_), None) => true,
        _ => false,
    }
}

fn package_version(site: &Path) -> Option<String> {
    let source = std::fs::read_to_string(site.join("yt_dlp/version.py")).ok()?;
    let line = source.lines().find(|line| line.starts_with("__version__ = "))?;
    let version = line.trim_start_matches("__version__ = ").trim().trim_matches(['\'', '"']);
    parse_version(version).map(|_| version.to_owned())
}

fn public_key(encoded: &str) -> Result<[u8; 32]> {
    hex::decode(encoded.trim())?.try_into().map_err(|_| anyhow::anyhow!("The update key must be 32 bytes"))
}

fn open(key: &[u8; 32], envelope: &[u8]) -> Result<Manifest> {
    let envelope: Envelope = serde_json::from_slice(envelope).context("Invalid yt-dlp update list")?;
    let decode = |text: &str| base64::engine::general_purpose::STANDARD.decode(text.trim());
    let manifest = decode(&envelope.manifest).context("Invalid yt-dlp update list")?;
    let signature = decode(&envelope.signature).context("Invalid yt-dlp update signature")?;
    verify(key, &manifest, &signature)
}

fn verify(key: &[u8; 32], manifest: &[u8], sig: &[u8]) -> Result<Manifest> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, sig)
        .map_err(|_| anyhow::anyhow!("The yt-dlp update is not signed by Lichtsaal"))?;
    let manifest: Manifest = serde_json::from_slice(manifest).context("Invalid yt-dlp update manifest")?;
    ensure!(manifest.kind == KIND, "Invalid yt-dlp update manifest");
    ensure!(parse_version(&manifest.version).is_some(), "Invalid yt-dlp version {}", manifest.version);
    ensure!(manifest.python.len() <= 8, "Invalid yt-dlp update manifest");
    for download in manifest.python.iter().chain(&manifest.windows) {
        ensure!(download.url.starts_with("https://") || (cfg!(test) && download.url.starts_with("http://127.0.0.1:")),
            "yt-dlp updates must use HTTPS");
        ensure!((1..=MAX_DOWNLOAD).contains(&download.size), "Invalid yt-dlp download size");
        ensure!(download.sha256.len() == 64 && download.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "Invalid download hash");
    }
    Ok(manifest)
}

/// Unpack a wheel's pure-Python files. Native code, links and path tricks are refused:
/// only the signed app may bring native code.
fn unpack(wheel: &[u8], site: &Path, budget: &mut u64) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(wheel))?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        ensure!(!entry.is_symlink(), "yt-dlp packages must not contain links");
        let Some(name) = entry.enclosed_name() else { bail!("Unsafe path in yt-dlp package") };
        if entry.is_dir() {
            continue;
        }
        let extension = name.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        ensure!(!["so", "dylib", "pyd", "dll", "exe", "pth", "bundle"].contains(&extension.as_str()),
            "yt-dlp packages must not contain native code");
        let size = entry.size();
        ensure!(size <= *budget, "yt-dlp package is too large");
        *budget -= size;
        let path = site.join(&name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut data = Vec::with_capacity(size as usize);
        entry.by_ref().take(size + 1).read_to_end(&mut data)?;
        ensure!(data.len() as u64 == size, "Corrupt yt-dlp package");
        std::fs::write(path, data)?;
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

impl YtDlpUpdates {
    /// Packaged apps on all three platforms. An explicit `YT_DLP_BIN` stays in charge.
    pub fn new(data_dir: &Path) -> Option<Self> {
        let target = Target::detect()?;
        let key = PUBLIC_KEY.filter(|key| !key.trim().is_empty()).and_then(|key| match public_key(key) {
            Ok(key) => Some(key),
            Err(error) => {
                tracing::warn!(%error, "Ignoring the update key");
                None
            }
        });
        Some(Self::with(target, data_dir.join("yt-dlp"), key, FEED.into()))
    }

    fn with(target: Target, root: PathBuf, key: Option<[u8; 32]>, feed: String) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(concat!("Lichtsaal/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
            .unwrap_or_default();
        Self(Arc::new(Inner {
            target,
            root,
            key,
            feed,
            client,
            status: Mutex::new(Status { enabled: key.is_some(), ..Status::default() }),
            prepared: tokio::sync::Mutex::new(false),
        }))
    }

    pub fn status(&self) -> Status {
        self.0.status.lock().clone()
    }

    /// Learn the shipped version once, then use a verified download only while it is newer.
    async fn prepare(&self, prepared: &mut bool) {
        if std::mem::replace(prepared, true) {
            return;
        }
        let inner = &self.0;
        let bundled = match &inner.target {
            Target::Mac(launcher) => launcher.parent().and_then(Path::parent)
                .and_then(|contents| std::fs::read_dir(contents.join("Resources/python/lib")).ok())
                .and_then(|dirs| dirs.flatten().find_map(|dir| package_version(&dir.path().join("site-packages")))),
            target => target.run_version(None).await.ok(),
        };
        let current = std::fs::read_to_string(inner.root.join("current")).unwrap_or_default();
        let current = current.trim();
        let installed = inner.root.join(current);
        let usable = inner.key.is_some()
            && !current.is_empty()
            && inner.target.installed_version(&installed).is_some_and(|version| version == current && newer(&version, bundled.as_deref()));
        let mut status = inner.status.lock();
        status.bundled = bundled.clone();
        if usable {
            ytsession::set_yt_dlp_update(Some(inner.target.update(&installed)));
            status.active = Some(current.to_owned());
        } else {
            ytsession::set_yt_dlp_update(None);
            status.active = bundled;
            if inner.root.exists() {
                // The app or system now ships the same or newer. Drop the download.
                let _ = std::fs::remove_dir_all(&inner.root);
            }
        }
    }

    /// Checks shortly after launch and then a few times a day.
    pub async fn run(self) {
        self.prepare(&mut *self.0.prepared.lock().await).await;
        if self.0.key.is_none() {
            return;
        }
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if let Err(error) = self.check().await {
                tracing::warn!("yt-dlp update check failed: {error:#}");
            }
            tokio::time::sleep(INTERVAL).await;
        }
    }

    /// Returns the version now active.
    pub async fn check(&self) -> Result<String> {
        let inner = &self.0;
        let Some(key) = inner.key else { bail!("This build of Lichtsaal does not receive yt-dlp updates") };
        let mut prepared = inner.prepared.lock().await;
        self.prepare(&mut prepared).await;
        inner.status.lock().checking = true;
        let result = self.update(&key).await;
        let mut status = inner.status.lock();
        status.checking = false;
        status.checked = Some(now());
        status.error = result.as_ref().err().map(|error| format!("{error:#}"));
        if let Ok(version) = &result {
            status.active = Some(version.clone());
        }
        result
    }

    async fn fetch(&self, download: &Download) -> Result<Vec<u8>> {
        let body = self.fetch_limited(&download.url, download.size).await.with_context(|| format!("Could not download {}", download.url))?;
        ensure!(body.len() as u64 == download.size, "Incomplete yt-dlp download");
        ensure!(hex::encode(Sha256::digest(&body)) == download.sha256.to_ascii_lowercase(), "The yt-dlp download does not match the signed list");
        Ok(body)
    }

    async fn fetch_limited(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let mut response = self.0.client.get(url).send().await?.error_for_status()?;
        ensure!(response.content_length().unwrap_or_default() <= limit, "Download is too large");
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            body.extend_from_slice(&chunk);
            ensure!(body.len() as u64 <= limit, "Download is too large");
        }
        Ok(body)
    }

    async fn update(&self, key: &[u8; 32]) -> Result<String> {
        let inner = &self.0;
        let active = inner.status.lock().active.clone();
        let envelope = self.fetch_limited(&inner.feed, MAX_MANIFEST).await.context("Could not download the yt-dlp update list")?;
        let manifest = open(key, &envelope)?;
        let unchanged = || active.clone().context("yt-dlp is not installed");
        if manifest.launcher != LAUNCHER || !newer(&manifest.version, active.as_deref()) {
            return unchanged();
        }

        platform::private_dir(&inner.root)?;
        let stage = tempfile::Builder::new().prefix(".download-").tempdir_in(&inner.root)?;
        let site = stage.path().join("site");
        std::fs::create_dir_all(&site)?;
        match &inner.target {
            Target::Windows(_) => {
                let Some(download) = &manifest.windows else { return unchanged() };
                let exe = self.fetch(download).await?;
                std::fs::write(site.join(WINDOWS_EXE), exe)?;
            }
            Target::Mac(_) | Target::Linux => {
                if manifest.python.is_empty() {
                    return unchanged();
                }
                let mut budget = MAX_UNPACKED;
                for download in &manifest.python {
                    let wheel = self.fetch(download).await?;
                    let site = site.clone();
                    budget = tokio::task::spawn_blocking(move || unpack(&wheel, &site, &mut budget).map(|_| budget)).await??;
                }
                ensure!(package_version(&site).as_deref() == Some(manifest.version.as_str()), "The yt-dlp download has the wrong version");
            }
        }
        let reported = inner.target.run_version(Some(&site)).await?;
        ensure!(reported == manifest.version, "The yt-dlp update reported version {reported}");

        let installed = inner.root.join(&manifest.version);
        if installed.exists() {
            std::fs::remove_dir_all(&installed)?;
        }
        std::fs::rename(&site, &installed)?;
        let pointer = inner.root.join(".current");
        std::fs::write(&pointer, &manifest.version)?;
        std::fs::rename(&pointer, inner.root.join("current"))?;
        ytsession::set_yt_dlp_update(Some(inner.target.update(&installed)));
        for entry in std::fs::read_dir(&inner.root)?.flatten() {
            let name = entry.file_name();
            let keep = name == *manifest.version.as_str() || name.to_string_lossy().starts_with('.');
            if !keep && entry.path().is_dir() {
                // Windows may still be running the previous executable; a later check retries.
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        tracing::info!(version = %manifest.version, "Updated yt-dlp");
        Ok(manifest.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::io::Write;

    #[test]
    fn versions_are_numeric_and_ordered() {
        assert!(newer("2026.12.12", Some("2026.11.30")));
        assert!(newer("2026.12.12.1", Some("2026.12.12")));
        assert!(newer("2026.12.12", None));
        assert!(!newer("2026.12.12", Some("2026.12.12")));
        assert!(!newer("2026.1.1", Some("2026.12.12")));
        for bad in ["../x", "2026", "2026.12.12-dev", "", "1..2", "2026.12.12.1.2"] {
            assert!(parse_version(bad).is_none(), "{bad}");
            assert!(!newer(bad, Some("2020.01.01")));
        }
    }

    fn key(seed: u8) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
    }

    fn public(pair: &Ed25519KeyPair) -> [u8; 32] {
        pair.public_key().as_ref().try_into().unwrap()
    }

    fn envelope(pair: &Ed25519KeyPair, manifest: &str) -> String {
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        serde_json::json!({"manifest": b64(manifest.as_bytes()), "signature": b64(pair.sign(manifest.as_bytes()).as_ref())}).to_string()
    }

    const MANIFEST: &str = r#"{"kind":"lichtsaal-yt-dlp","launcher":1,"version":"2026.12.12","python":[{"url":"https://files.pythonhosted.org/yt_dlp.whl","sha256":"76b13e5485f34841bf10807be1103bb9d8e0551c0aef9aedbfd0e8eb69d9d974","size":3000000}],"windows-x64":{"url":"https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe","sha256":"4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6","size":18000000}}"#;

    #[test]
    fn only_signed_manifests_are_accepted() {
        let pair = key(7);
        assert_eq!(public_key(&hex::encode(public(&pair))).unwrap(), public(&pair));
        let manifest = open(&public(&pair), envelope(&pair, MANIFEST).as_bytes()).unwrap();
        assert_eq!(manifest.version, "2026.12.12");
        assert_eq!(manifest.python.len(), 1);
        assert!(manifest.windows.is_some());
        assert!(open(&public(&key(8)), envelope(&pair, MANIFEST).as_bytes()).is_err());
        let signature = pair.sign(MANIFEST.as_bytes());
        let tampered = MANIFEST.replace("\"2026.12.12\",\"python", "\"2026.12.13\",\"python");
        assert_ne!(tampered, MANIFEST);
        assert!(verify(&public(&pair), tampered.as_bytes(), signature.as_ref()).is_err());
        // A valid signature over something other than a yt-dlp list is useless.
        let other = MANIFEST.replace("lichtsaal-yt-dlp", "lichtsaal-installers");
        assert!(open(&public(&pair), envelope(&pair, &other).as_bytes()).is_err());
        let plain = MANIFEST.replace("https://", "http://");
        assert!(open(&public(&pair), envelope(&pair, &plain).as_bytes()).is_err());
    }

    /// Signed by the yt-dlp workflow's commands: `openssl pkeyutl -sign -rawin`
    /// and `yt-dlp-channel.py envelope`, with a throwaway key.
    #[test]
    fn lists_signed_with_openssl_are_accepted() {
        let list = r#"{"manifest": "eyJraW5kIjoibGljaHRzYWFsLXl0LWRscCIsImxhdW5jaGVyIjoxLCJ2ZXJzaW9uIjoiMjAyNi4xMi4xMiIsInB5dGhvbiI6W3sidXJsIjoiaHR0cHM6Ly9maWxlcy5weXRob25ob3N0ZWQub3JnL3BhY2thZ2VzL2M4L2IwLzY0OGRkYjRlOWMwYTAzYWY2NmY4NWUzNjNmODAzNGRlZjFjYTI4MWM0OGU3MzExODIzOGUwMDY3NjI5OS95dF9kbHAtMjAyNi4xMi4xMi1weTMtbm9uZS1hbnkud2hsIiwic2hhMjU2IjoiNzZiMTNlNTQ4NWYzNDg0MWJmMTA4MDdiZTExMDNiYjlkOGUwNTUxYzBhZWY5YWVkYmZkMGU4ZWI2OWQ5ZDk3NCIsInNpemUiOjMyMDE3ODZ9LHsidXJsIjoiaHR0cHM6Ly9maWxlcy5weXRob25ob3N0ZWQub3JnL3BhY2thZ2VzLzk2LzViLzI4M2RhNzQwMWExNDUwZTNkYTQ0NzgxZGM5NWM2ODc3ZmZiNjY3NjkwOTRlNGNjY2YyYTNmNTQ0M2E2Ni95dF9kbHBfZWpzLTAuOS4wLXB5My1ub25lLWFueS53aGwiLCJzaGEyNTYiOiIyNjY0NWUzYzZlZjhjZjlmZTFlY2Q5OWZiYmM1NmM0ZTI1NzFlZTAwZDBlNDA1YmYwNDJiOGNlZWVkNTU2NTliIiwic2l6ZSI6NDg0MTV9XSwid2luZG93cy14NjQiOnsidXJsIjoiaHR0cHM6Ly9naXRodWIuY29tL3l0LWRscC95dC1kbHAvcmVsZWFzZXMvZG93bmxvYWQvMjAyNi4xMi4xMi95dC1kbHAuZXhlIiwic2hhMjU2IjoiNGVjZjI2OWNmOGQ0OTJkZjlhMWU1YzhiNTI2NThhMmI1MzFiYjE4Y2I3NzM5MDQ1MjI5NzA3ZmEzZDhjNzZiNiIsInNpemUiOjIzNjc2ODAzfX0=", "signature": "0QSCHKX+2raALCWIY52NJl1a7S/fvzG4Cmo9YA+VMhLB9SfOq8B2uL8a94B0JHt2g3ios8na9gjqGsmgDee3Ag=="}"#;
        let trusted = public_key("d00f48f23aca6be4d36ccad612a5bc76095bbf34eeb3b90db565261610f36714").unwrap();
        let manifest = open(&trusted, list.as_bytes()).unwrap();
        assert_eq!(manifest.version, "2026.12.12");
        assert_eq!(manifest.python.len(), 2);
        assert!(manifest.windows.unwrap().url.ends_with("/2026.12.12/yt-dlp.exe"));
        assert!(open(&public(&key(7)), list.as_bytes()).is_err());
    }

    fn wheel(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            out.write_all(data).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    #[test]
    fn wheels_unpack_only_python_files() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site");
        let good = wheel(&[("yt_dlp/version.py", b"__version__ = '2026.12.12'\n"), ("yt_dlp/__init__.py", b"")]);
        let mut budget = MAX_UNPACKED;
        unpack(&good, &site, &mut budget).unwrap();
        assert_eq!(package_version(&site).as_deref(), Some("2026.12.12"));
        for bad in [wheel(&[("../escape.py", b"")]), wheel(&[("yt_dlp/native.so", b"")]), wheel(&[("evil.pth", b"")])] {
            let mut budget = MAX_UNPACKED;
            assert!(unpack(&bad, &dir.path().join("bad"), &mut budget).is_err());
        }
        assert!(!dir.path().join("escape.py").exists());
        let mut small = 4;
        assert!(unpack(&good, &dir.path().join("small"), &mut small).is_err());
    }

    /// Stands in for the Mac launcher: reports the version it would import.
    #[cfg(unix)]
    fn fake_launcher(dir: &Path, bundled: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let contents = dir.join("Lichtsaal.app/Contents");
        let site = contents.join("Resources/python/lib/python3.14/site-packages/yt_dlp");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(site.join("version.py"), format!("__version__ = '{bundled}'\n")).unwrap();
        let launcher = contents.join("Helpers/yt-dlp");
        std::fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        std::fs::write(&launcher, "#!/bin/sh\n[ \"$1\" = --lichtsaal-self-test ] || exit 2\n\
            sed -n \"s/^__version__ = '\\(.*\\)'/\\1/p\" \"$LICHTSAAL_YT_DLP_PACKAGES/yt_dlp/version.py\"\n").unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        launcher
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn verified_updates_pass_the_self_test_before_they_are_used() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = fake_launcher(dir.path(), "2026.11.30");
        let good = wheel(&[("yt_dlp/version.py", b"__version__ = '2026.12.12'\n")]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let manifest = format!(r#"{{"kind":"lichtsaal-yt-dlp","launcher":1,"version":"2026.12.12","python":[{{"url":"{base}/yt_dlp.whl","sha256":"{}","size":{}}}]}}"#,
            hex::encode(Sha256::digest(&good)), good.len());
        let pair = key(7);
        let list = envelope(&pair, &manifest);
        let app = axum::Router::new()
            .route("/yt-dlp.json", axum::routing::get(move || async move { list }))
            .route("/yt_dlp.whl", axum::routing::get(move || async move { good }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let feed = format!("{base}/yt-dlp.json");

        let root = dir.path().join("data/yt-dlp");
        let updates = YtDlpUpdates::with(Target::Mac(launcher.clone()), root.clone(), Some(public(&pair)), feed.clone());
        assert_eq!(updates.check().await.unwrap(), "2026.12.12");
        assert_eq!(updates.status().bundled.as_deref(), Some("2026.11.30"));
        assert_eq!(std::fs::read_to_string(root.join("current")).unwrap(), "2026.12.12");
        // Already current: nothing is downloaded again.
        assert_eq!(updates.check().await.unwrap(), "2026.12.12");
        assert_eq!(updates.status().error, None);

        // The next launch keeps using it while the bundle is older.
        let restarted = YtDlpUpdates::with(Target::Mac(launcher.clone()), root.clone(), Some(public(&pair)), feed.clone());
        restarted.prepare(&mut false).await;
        assert_eq!(restarted.status().active.as_deref(), Some("2026.12.12"));

        // An app update that bundles the same version removes the download.
        let newer_app = fake_launcher(&dir.path().join("new"), "2026.12.12");
        let upgraded = YtDlpUpdates::with(Target::Mac(newer_app), root.clone(), Some(public(&pair)), feed.clone());
        upgraded.prepare(&mut false).await;
        assert_eq!(upgraded.status().active.as_deref(), Some("2026.12.12"));
        assert!(!root.exists());

        // A different key never installs anything.
        let fresh = dir.path().join("other/yt-dlp");
        let updates = YtDlpUpdates::with(Target::Mac(launcher), fresh.clone(), Some(public(&key(9))), feed);
        assert!(updates.check().await.is_err());
        assert!(updates.status().error.is_some());
        assert!(!fresh.join("current").exists());
        ytsession::set_yt_dlp_update(None);
    }
}
