//! `Lichtsaal mcp`: stdio for assistants that start their tools as a
//! program on this computer. It forwards every message to the running app.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn connection(data: &Path) -> PathBuf {
    data.join("agent.json")
}

/// Tells assistants on this computer where this process listens. The port
/// can differ between launches; the token does not.
pub(crate) fn announce(data: &Path, addr: SocketAddr, token: &str) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(data)?;
    file.write_all(json!({"url": format!("http://{addr}/api/mcp"), "token": token}).to_string().as_bytes())?;
    file.persist(connection(data))?;
    Ok(())
}

async fn forward(http: &reqwest::Client, data: &Path, message: &Value) -> Result<Option<Value>> {
    let stored = tokio::fs::read(connection(data)).await.context("Open Lichtsaal on this computer first.")?;
    let stored: Value = serde_json::from_slice(&stored)?;
    let (url, token) = (stored["url"].as_str().unwrap_or_default(), stored["token"].as_str().unwrap_or_default());
    let mut request = http.post(url).bearer_auth(token).header("accept", "application/json, text/event-stream").json(message);
    // The HTTP transport mirrors these from the body; stdio clients never send them.
    if let Some(version) = message["params"]["_meta"][super::VERSION_KEY].as_str() {
        request = request.header("mcp-protocol-version", version);
        if let Some(method) = message["method"].as_str() {
            request = request.header("mcp-method", method);
        }
    }
    let response = request.send().await.context("Lichtsaal is not running. Open it and try again.")?;
    if response.status() == reqwest::StatusCode::FORBIDDEN {
        anyhow::bail!(super::SWITCHED_OFF);
    }
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::bail!("Lichtsaal did not accept this assistant. Restart Lichtsaal and try again.");
    }
    let body = response.bytes().await?;
    if body.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&body).context("Unexpected answer from Lichtsaal")?))
}

/// Runs until the assistant closes stdin. Prints nothing but protocol messages.
pub fn stdio() -> Result<()> {
    let data = crate::Config::from_env()?.data_dir;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let http = reqwest::Client::builder().no_proxy().build()?;
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let mut out = tokio::io::stdout();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let answer = match serde_json::from_str::<Value>(&line) {
                Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}})),
                Ok(message) => match forward(&http, &data, &message).await {
                    Ok(answer) => answer,
                    // Notifications get no answer, also when they fail.
                    Err(_) if message.get("id").is_none_or(Value::is_null) => None,
                    Err(problem) => Some(json!({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32000, "message": format!("{problem:#}")}})),
                },
            };
            if let Some(answer) = answer {
                out.write_all(format!("{answer}\n").as_bytes()).await?;
                out.flush().await?;
            }
        }
        Ok(())
    })
}
