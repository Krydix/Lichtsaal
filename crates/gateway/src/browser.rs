//! Local browser sign-in: launch an isolated Chrome/Chromium with remote
//! debugging bound to loopback, let the user sign in to YouTube, then read
//! the session cookies over the DevTools protocol and hand them to the
//! session connector.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;

pub struct BrowserAuth {
    http: reqwest::Client,
    debug_port: u16,
    profile_dir: PathBuf,
    executable_override: Option<String>,
    process: Mutex<Option<Child>>,
}

fn candidates(executable_override: Option<&str>) -> Vec<PathBuf> {
    if let Some(executable) = executable_override {
        return vec![PathBuf::from(executable)];
    }
    if cfg!(target_os = "macos") {
        return vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
        ];
    }
    if cfg!(windows) {
        return ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .filter(|base| !base.is_empty())
            .map(|base| Path::new(&base).join("Google/Chrome/Application/chrome.exe"))
            .collect();
    }
    ["/usr/bin/google-chrome", "/usr/bin/google-chrome-stable", "/usr/bin/chromium", "/usr/bin/chromium-browser"]
        .iter()
        .map(PathBuf::from)
        .collect()
}

/// Only cookies for youtube.com / google.com (and subdomains) are exported.
pub fn is_session_cookie_domain(domain: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    ["youtube.com", "google.com"]
        .iter()
        .any(|site| domain == *site || domain.ends_with(&format!(".{site}")))
}

/// Filter and trim the `Storage.getCookies` result to what the connector needs.
pub fn select_cookies(result: &Value) -> Vec<Value> {
    const FIELDS: [&str; 8] = ["name", "value", "domain", "path", "expires", "httpOnly", "secure", "sameSite"];
    result["cookies"]
        .as_array()
        .map(|cookies| {
            cookies
                .iter()
                .filter(|cookie| cookie["domain"].as_str().is_some_and(is_session_cookie_domain))
                .map(|cookie| {
                    let picked: Map<String, Value> = FIELDS
                        .iter()
                        .filter_map(|field| cookie.get(*field).map(|value| (field.to_string(), value.clone())))
                        .collect();
                    Value::Object(picked)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The DevTools socket must be the loopback one we launched.
fn loopback_debugger_url(version: &Value) -> Option<String> {
    let raw = version.get("webSocketDebuggerUrl")?.as_str()?;
    let url = url::Url::parse(raw).ok()?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    (url.scheme() == "ws" && loopback).then(|| raw.to_string())
}

/// Send one DevTools command (id 1) and wait for its reply.
async fn devtools_command(socket_url: &str, method: &str) -> Result<Value> {
    let (mut socket, _) = tokio_tungstenite::connect_async(socket_url).await?;
    socket.send(Message::Text(json!({ "id": 1, "method": method }).to_string().into())).await?;
    while let Some(frame) = socket.next().await {
        let Message::Text(text) = frame? else { continue };
        let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        if message["id"] != 1 {
            continue;
        }
        let _ = socket.close(None).await;
        return Ok(message);
    }
    bail!("The browser closed the connection.")
}

impl BrowserAuth {
    pub fn new(
        http: reqwest::Client,
        debug_port: u16,
        profile_dir: PathBuf,
        executable_override: Option<String>,
    ) -> Self {
        Self { http, debug_port, profile_dir, executable_override, process: Mutex::new(None) }
    }

    pub fn find_executable(&self) -> Option<PathBuf> {
        candidates(self.executable_override.as_deref()).into_iter().find(|candidate| candidate.exists())
    }

    async fn debug(&self, path: &str) -> Option<Value> {
        let response = self
            .http
            .get(format!("http://127.0.0.1:{}{path}", self.debug_port))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }

    async fn debugger_url(&self) -> Option<String> {
        loopback_debugger_url(&self.debug("/json/version").await?)
    }

    /// `{ supported, ready, browser }`; the caller adds `account`.
    pub async fn status(&self) -> Value {
        let executable = self.find_executable();
        let ready = self.debugger_url().await.is_some();
        json!({
            "supported": executable.is_some(),
            "ready": ready,
            "browser": executable.as_ref().and_then(|path| path.file_name()).map(|name| name.to_string_lossy().into_owned()),
        })
    }

    fn clear_stale_locks(&self) {
        for name in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
            if let Err(error) = std::fs::remove_file(self.profile_dir.join(name))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("Unable to remove stale Chrome {name}: {error}");
            }
        }
    }

    fn kill_process(&self) {
        if let Some(mut child) = self.process.lock().take() {
            let _ = child.start_kill();
        }
    }

    fn process_exited(&self) -> bool {
        let mut guard = self.process.lock();
        match guard.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => false,
            _ => {
                *guard = None;
                true
            }
        }
    }

    pub async fn start(&self) -> Result<()> {
        if self.debug("/json/version").await.is_some() {
            return Ok(());
        }
        self.kill_process();
        let executable = self.find_executable().ok_or_else(|| {
            anyhow!(
                "Chrome or Chromium was not found on the KodiYT-Remote computer. Install it or set YOUTUBE_BROWSER_EXECUTABLE."
            )
        })?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.profile_dir).map_err(|error| anyhow!("Unable to create the browser profile: {error}"))?;
        self.clear_stale_locks();
        let mut command = Command::new(&executable);
        command
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--remote-debugging-port={}", self.debug_port))
            .arg("--remote-allow-origins=*")
            .arg(format!("--user-data-dir={}", self.profile_dir.display()))
            .args(["--disable-gpu", "--no-default-browser-check", "--no-first-run", "https://www.youtube.com/"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn().map_err(|error| anyhow!("Unable to start the sign-in browser: {error}"))?;
        *self.process.lock() = Some(child);
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.debug("/json/version").await.is_some() {
                return Ok(());
            }
            if self.process_exited() {
                break;
            }
        }
        bail!(
            "Chrome exited before its local sign-in session became ready. Close other isolated KodiYT-Remote Chrome windows and try again."
        )
    }

    pub async fn read_cookies(&self) -> Result<Vec<Value>> {
        let socket_url = self
            .debugger_url()
            .await
            .ok_or_else(|| anyhow!("The sign-in browser is not ready. Open it and finish signing in first."))?;
        let reply = tokio::time::timeout(Duration::from_secs(5), devtools_command(&socket_url, "Storage.getCookies"))
            .await
            .map_err(|_| anyhow!("Timed out while reading the browser session."))?
            .map_err(|_| anyhow!("Unable to read the browser session."))?;
        if reply.get("error").is_some_and(|error| !error.is_null()) {
            bail!("{}", reply["error"]["message"].as_str().unwrap_or("Unable to read the browser session."));
        }
        Ok(select_cookies(&reply["result"]))
    }

    pub async fn stop(&self) {
        match self.debugger_url().await {
            Some(socket_url) => {
                let _ =
                    tokio::time::timeout(Duration::from_millis(1_500), devtools_command(&socket_url, "Browser.close"))
                        .await;
                // Let the browser exit on its own; just forget the handle.
                self.process.lock().take();
            }
            None => self.kill_process(),
        }
    }

    /// Kill the browser if we started it (process shutdown).
    pub fn shutdown(&self) {
        self.kill_process();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_domains_are_allow_listed() {
        for domain in [".youtube.com", "youtube.com", "www.YouTube.com", ".google.com", "accounts.google.com"] {
            assert!(is_session_cookie_domain(domain), "{domain}");
        }
        for domain in ["evilyoutube.com", "youtube.com.evil.example", "google.co.uk", "example.com", ""] {
            assert!(!is_session_cookie_domain(domain), "{domain}");
        }
    }

    #[test]
    fn cookies_are_filtered_and_trimmed() {
        let cookies = select_cookies(&json!({ "cookies": [
            { "name": "SID", "value": "v", "domain": ".google.com", "path": "/", "expires": 1.5, "httpOnly": true,
              "secure": true, "sameSite": "None", "size": 10, "priority": "High" },
            { "name": "other", "value": "x", "domain": ".example.com", "path": "/" },
            { "name": "PREF", "value": "p", "domain": ".youtube.com", "path": "/" }
        ] }));
        assert_eq!(cookies.len(), 2);
        assert_eq!(
            cookies[0],
            json!({ "name": "SID", "value": "v", "domain": ".google.com", "path": "/", "expires": 1.5,
                    "httpOnly": true, "secure": true, "sameSite": "None" })
        );
        assert_eq!(cookies[1], json!({ "name": "PREF", "value": "p", "domain": ".youtube.com", "path": "/" }));
        assert!(select_cookies(&json!({})).is_empty());
    }

    #[test]
    fn only_loopback_debugger_urls_are_used() {
        let url = |value: &str| loopback_debugger_url(&json!({ "webSocketDebuggerUrl": value }));
        assert!(url("ws://127.0.0.1:9222/devtools/browser/abc").is_some());
        assert!(url("ws://localhost:9222/devtools/browser/abc").is_some());
        assert!(url("ws://203.0.113.5:9222/devtools/browser/abc").is_none());
        assert!(url("wss://127.0.0.1:9222/x").is_none());
        assert!(loopback_debugger_url(&json!({})).is_none());
    }

    #[tokio::test]
    async fn status_without_a_browser() {
        let auth = BrowserAuth::new(
            reqwest::Client::new(),
            1,
            std::env::temp_dir().join("gateway-no-profile"),
            Some("/nonexistent/chrome".into()),
        );
        assert_eq!(auth.status().await, json!({ "supported": false, "ready": false, "browser": null }));
        assert!(auth.start().await.unwrap_err().to_string().starts_with("Chrome or Chromium was not found"));
        assert!(auth.read_cookies().await.unwrap_err().to_string().starts_with("The sign-in browser is not ready"));
        auth.stop().await;
    }
}
