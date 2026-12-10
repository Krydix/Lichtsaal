//! Guided sign-in: launches Chrome/Chromium with an isolated profile and a
//! loopback-only DevTools port, then reads the YouTube/Google cookies through
//! the Chrome DevTools Protocol (`Storage.getCookies`) once the user signed in.
//!
//! This is the flow the Node gateway implemented in `server/index.mjs`
//! (`startBrowserAuth` / `readBrowserCookies` / `stopBrowserAuth`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use futures::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use crate::config::Settings;
use crate::js::at;

const NOT_READY: &str = "The sign-in browser is not ready. Open it and finish signing in first.";
const COOKIE_FIELDS: [&str; 8] = [
    "name", "value", "domain", "path", "expires", "httpOnly", "secure", "sameSite",
];

struct RunningBrowser {
    id: u64,
    kill: oneshot::Sender<()>,
}

pub struct BrowserAuth {
    http: reqwest::Client,
    executable_override: Option<String>,
    profile_dir: PathBuf,
    debug_port: u16,
    process: std::sync::Arc<Mutex<Option<RunningBrowser>>>,
    next_id: AtomicU64,
}

fn browser_candidates(executable_override: Option<&str>) -> Vec<PathBuf> {
    if let Some(executable) = executable_override.filter(|path| !path.is_empty()) {
        return vec![PathBuf::from(executable)];
    }
    if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        ]
    } else if cfg!(windows) {
        ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .iter()
            .map(|variable| {
                PathBuf::from(std::env::var_os(variable).unwrap_or_default())
                    .join("Google/Chrome/Application/chrome.exe")
            })
            .collect()
    } else {
        [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}

fn find_browser_executable(executable_override: Option<&str>) -> Option<PathBuf> {
    browser_candidates(executable_override)
        .into_iter()
        .find(|candidate| !candidate.as_os_str().is_empty() && candidate.exists())
}

fn browser_arguments(debug_port: u16, profile_dir: &Path) -> Vec<String> {
    vec![
        "--remote-debugging-address=127.0.0.1".to_owned(),
        format!("--remote-debugging-port={debug_port}"),
        "--remote-allow-origins=*".to_owned(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--disable-gpu".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--no-first-run".to_owned(),
        "https://www.youtube.com/".to_owned(),
    ]
}

fn is_account_cookie_domain(domain: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    ["youtube.com", "google.com"]
        .iter()
        .any(|site| domain == *site || domain.ends_with(&format!(".{site}")))
}

/// Picks the YouTube/Google cookies out of a `Storage.getCookies` reply.
fn cookies_from_cdp_reply(reply: &Value) -> Result<Vec<Value>> {
    if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
        let message = at(error, &["message"])
            .and_then(Value::as_str)
            .unwrap_or("Unable to read the browser session.");
        bail!("{message}");
    }
    let cookies = at(reply, &["result", "cookies"]).and_then(Value::as_array);
    Ok(cookies
        .into_iter()
        .flatten()
        .filter(|cookie| {
            cookie
                .get("domain")
                .and_then(Value::as_str)
                .is_some_and(is_account_cookie_domain)
        })
        .map(|cookie| {
            let mut picked = Map::new();
            for field in COOKIE_FIELDS {
                if let Some(value) = cookie.get(field) {
                    picked.insert(field.to_owned(), value.clone());
                }
            }
            Value::Object(picked)
        })
        .collect())
}

/// Sends one CDP command (id 1) over a fresh websocket and returns its reply.
async fn cdp_call(websocket_url: &str, method: &str) -> Result<Value> {
    let (mut socket, _) = tokio_tungstenite::connect_async(websocket_url).await?;
    socket
        .send(Message::text(
            json!({ "id": 1, "method": method }).to_string(),
        ))
        .await?;
    while let Some(message) = socket.next().await {
        let text = match message? {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(reply) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if reply.get("id").and_then(Value::as_i64) == Some(1) {
            let _ = socket.close(None).await;
            return Ok(reply);
        }
    }
    bail!("The browser closed the connection before answering.")
}

/// Only ever talk DevTools to this machine, whatever the debug endpoint claims.
fn loopback_websocket_url(version: Option<&Value>) -> Option<String> {
    let raw = version?.get("webSocketDebuggerUrl")?.as_str()?;
    let url = url::Url::parse(raw).ok()?;
    let loopback = match url.host()? {
        url::Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
    };
    (url.scheme() == "ws" && loopback).then(|| raw.to_owned())
}

impl BrowserAuth {
    pub(crate) fn new(settings: &Settings) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()?,
            executable_override: settings.browser_executable.clone(),
            profile_dir: settings.browser_profile_dir.clone(),
            debug_port: settings.browser_debug_port,
            process: Default::default(),
            next_id: AtomicU64::new(1),
        })
    }

    /// `browserDebug`: a DevTools HTTP endpoint answer, or `None` when nothing is listening.
    async fn debug(&self, pathname: &str) -> Option<Value> {
        let url = format!("http://127.0.0.1:{}{pathname}", self.debug_port);
        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }

    /// `browserAuthStatus` without the `account` part (the caller adds it).
    pub async fn status(&self) -> (bool, bool, Option<String>) {
        let executable = find_browser_executable(self.executable_override.as_deref());
        let version = self.debug("/json/version").await;
        let ready = version
            .as_ref()
            .and_then(|version| version.get("webSocketDebuggerUrl"))
            .is_some_and(crate::js::truthy);
        let browser = executable
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        (executable.is_some(), ready, browser)
    }

    fn take_process(&self) -> Option<RunningBrowser> {
        self.process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn process_alive(&self) -> bool {
        self.process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    fn clear_stale_locks(&self) {
        for name in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
            // SingletonLock is a dangling symlink, so remove without checking existence first.
            match std::fs::remove_file(self.profile_dir.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(%error, lock = name, "Unable to remove stale Chrome lock")
                }
            }
        }
    }

    /// `startBrowserAuth`: opens the isolated sign-in browser unless one is already answering.
    pub async fn start(&self) -> Result<()> {
        if self.debug("/json/version").await.is_some() {
            return Ok(());
        }
        if let Some(previous) = self.take_process() {
            let _ = previous.kill.send(());
        }
        let executable = find_browser_executable(self.executable_override.as_deref()).ok_or_else(|| {
            anyhow!(
                "Chrome or Chromium was not found on the KodiYT-Remote computer. Install it or set YOUTUBE_BROWSER_EXECUTABLE."
            )
        })?;

        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&self.profile_dir)?;
        self.clear_stale_locks();

        let mut command = tokio::process::Command::new(&executable);
        command
            .args(browser_arguments(self.debug_port, &self.profile_dir))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        // Like Node's `detached: true`: the browser must survive in its own process group.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()?;

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (kill, mut killed) = oneshot::channel();
        *self
            .process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(RunningBrowser { id, kill });
        let process = self.process.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                requested = &mut killed => {
                    // A dropped handle (after a graceful Browser.close) is not a kill request.
                    if requested.is_ok() {
                        let _ = child.start_kill();
                    }
                    let _ = child.wait().await;
                }
            }
            let mut slot = process
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.as_ref().is_some_and(|running| running.id == id) {
                *slot = None;
            }
        });

        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.debug("/json/version").await.is_some() {
                return Ok(());
            }
            if !self.process_alive() {
                break;
            }
        }
        bail!(
            "Chrome exited before its local sign-in session became ready. Close other isolated KodiYT-Remote Chrome windows and try again."
        )
    }

    /// `readBrowserCookies`: YouTube/Google cookies of the sign-in browser. Never log the result.
    pub async fn read_cookies(&self) -> Result<Vec<Value>> {
        let version = self.debug("/json/version").await;
        let websocket_url =
            loopback_websocket_url(version.as_ref()).ok_or_else(|| anyhow!(NOT_READY))?;
        let reply = tokio::time::timeout(
            Duration::from_secs(5),
            cdp_call(&websocket_url, "Storage.getCookies"),
        )
        .await
        .map_err(|_| anyhow!("Timed out while reading the browser session."))??;
        cookies_from_cdp_reply(&reply)
    }

    /// `stopBrowserAuth`: asks the browser to close, or kills the process we spawned.
    pub async fn stop(&self) {
        let version = self.debug("/json/version").await;
        match loopback_websocket_url(version.as_ref()) {
            Some(websocket_url) => {
                let _ = tokio::time::timeout(
                    Duration::from_millis(1_500),
                    cdp_call(&websocket_url, "Browser.close"),
                )
                .await;
                // Forget the handle without killing: the browser is shutting down on its own.
                drop(self.take_process());
            }
            None => {
                if let Some(running) = self.take_process() {
                    let _ = running.kill.send(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_override_wins_and_missing_browsers_are_reported() {
        assert_eq!(
            browser_candidates(Some("/opt/custom/chrome")),
            vec![PathBuf::from("/opt/custom/chrome")]
        );
        assert!(browser_candidates(None).len() >= 2);
        assert!(find_browser_executable(Some("/nonexistent/browser")).is_none());
        let existing = std::env::current_exe().unwrap();
        assert_eq!(find_browser_executable(existing.to_str()), Some(existing));
    }

    #[test]
    fn browser_is_launched_with_an_isolated_loopback_only_profile() {
        let arguments = browser_arguments(9333, Path::new("/tmp/profile dir"));
        assert_eq!(
            arguments,
            [
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=9333",
                "--remote-allow-origins=*",
                "--user-data-dir=/tmp/profile dir",
                "--disable-gpu",
                "--no-default-browser-check",
                "--no-first-run",
                "https://www.youtube.com/",
            ]
        );
    }

    #[test]
    fn only_youtube_and_google_cookies_are_kept() {
        let reply = json!({"id": 1, "result": {"cookies": [
            {"name": "SID", "value": "a", "domain": ".google.com", "path": "/", "expires": 1.5, "httpOnly": true, "secure": true, "sameSite": "None", "size": 4, "session": false},
            {"name": "PREF", "value": "b", "domain": "www.YouTube.com", "path": "/"},
            {"name": "x", "value": "c", "domain": "notgoogle.com"},
            {"name": "y", "value": "d", "domain": "google.com.evil.example"},
            {"name": "z", "value": "e"}
        ]}});
        let cookies = cookies_from_cdp_reply(&reply).unwrap();
        assert_eq!(
            cookies,
            vec![
                json!({"name": "SID", "value": "a", "domain": ".google.com", "path": "/", "expires": 1.5, "httpOnly": true, "secure": true, "sameSite": "None"}),
                json!({"name": "PREF", "value": "b", "domain": "www.YouTube.com", "path": "/"}),
            ]
        );
        assert!(
            cookies_from_cdp_reply(&json!({"id": 1, "result": {}}))
                .unwrap()
                .is_empty()
        );
        let error = cookies_from_cdp_reply(&json!({"id": 1, "error": {"message": "Not allowed"}}))
            .unwrap_err();
        assert_eq!(error.to_string(), "Not allowed");
    }

    #[test]
    fn devtools_websocket_must_be_on_loopback() {
        let url = |raw: &str| loopback_websocket_url(Some(&json!({"webSocketDebuggerUrl": raw})));
        assert!(url("ws://127.0.0.1:9222/devtools/browser/abc").is_some());
        assert!(url("ws://localhost:9222/devtools/browser/abc").is_some());
        assert!(url("ws://[::1]:9222/devtools/browser/abc").is_some());
        assert!(url("ws://192.168.1.5:9222/devtools/browser/abc").is_none());
        assert!(url("wss://example.com/devtools").is_none());
        assert!(loopback_websocket_url(Some(&json!({}))).is_none());
        assert!(loopback_websocket_url(None).is_none());
    }

    /// A fake DevTools endpoint on loopback; no browser involved.
    #[tokio::test]
    async fn cdp_call_skips_events_and_returns_the_matching_reply() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request = socket.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
            socket.send(Message::text("not json")).await.unwrap();
            socket
                .send(Message::text(
                    r#"{"method":"Target.targetCreated","params":{}}"#,
                ))
                .await
                .unwrap();
            let reply = json!({"id": 1, "result": {"cookies": [{"name": "SID", "value": "v", "domain": ".youtube.com"}]}});
            socket.send(Message::text(reply.to_string())).await.unwrap();
            request
        });

        let reply = cdp_call(
            &format!("ws://{address}/devtools/browser/test"),
            "Storage.getCookies",
        )
        .await
        .unwrap();
        assert_eq!(cookies_from_cdp_reply(&reply).unwrap().len(), 1);
        assert_eq!(
            server.await.unwrap(),
            json!({"id": 1, "method": "Storage.getCookies"})
        );
    }
}
