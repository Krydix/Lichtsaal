//! Model Context Protocol endpoint: lets an assistant operate Lichtsaal.
//!
//! One stateless `POST /api/mcp` behind pairing. It answers the per-request
//! protocol (2026-07-28) and the older `initialize` handshake, so current and
//! earlier clients both connect. Tools call the same handlers as the remote.

mod bridge;
mod tools;

pub(crate) use bridge::announce;
pub use bridge::stdio;

use crate::{pairing::Caller, screen::Screen};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Per-request metadata; no handshake.
const MODERN: &str = "2026-07-28";
/// Revisions that open with `initialize`, newest first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

const INSTRUCTIONS: &str = "Lichtsaal is the household's media player and library on the TV. \
Look in the library first (search_library) and play from there. When a title is missing, find it with search_catalog, \
then request_title: it returns the available releases. Pick one yourself with choose_release, preferring accepted \
releases with a high score, healthy seeders and a size that fits the asked quality, and say in one sentence which \
one you chose. Follow the download with list_activity. \
When someone wants to watch a missing title right away and watch_request is offered, use it after request_title: it \
plays as soon as enough is downloaded and tells you when; pass on its warning. When you suggest titles or want the room to see something, \
put it on the TV with show_on_screen instead of reading a list aloud, with view a2ui for anything that is not a list of titles, \
such as the weather or departures, and clear_screen when the conversation moves on. \
For YouTube, youtube_home, youtube_channel and youtube_video browse like the app does; show videos with wide and their thumbnail. \
Keep spoken answers short; ids are for tool calls, not for people.";

pub(crate) struct Mcp {
    /// The remote's routes without pairing. Callers are checked before they get here.
    pub routes: Router,
    /// `None` when Lichtsaal runs without its own window.
    pub screen: Option<Screen>,
    /// This build can play a download before it is complete.
    pub watch: bool,
}

impl Mcp {
    pub(crate) async fn new(routes: Router, screen: Option<Screen>) -> Self {
        let watch = crate::dispatch(&routes, "GET", "/api/media/v1/watch", Value::Null).await.is_ok();
        Self { routes, screen, watch }
    }
}

/// Shown to assistants while TV mode, and with it all remote control, is off.
pub(crate) const SWITCHED_OFF: &str = "Remote control is off. Turn TV mode on in Lichtsaal's Settings to use an assistant.";

pub(crate) fn router(mcp: Mcp, access: crate::access::Access) -> Router {
    let refuse = || async { StatusCode::METHOD_NOT_ALLOWED };
    Router::new()
        .route("/api/mcp", post(handle).get(refuse).delete(refuse))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(axum::middleware::from_fn(move |request: axum::extract::Request, next: axum::middleware::Next| {
            let open = access.is_open();
            async move {
                if open {
                    next.run(request).await
                } else {
                    failure(StatusCode::FORBIDDEN, &Value::Null, -32000, SWITCHED_OFF, None)
                }
            }
        }))
        .with_state(Arc::new(mcp))
}

fn failure(status: StatusCode, id: &Value, code: i64, message: &str, data: Option<Value>) -> Response {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    (status, Json(json!({"jsonrpc": "2.0", "id": id, "error": error}))).into_response()
}

fn server_info() -> Value {
    json!({"name": "lichtsaal", "title": "Lichtsaal", "version": env!("CARGO_PKG_VERSION")})
}

async fn handle(State(mcp): State<Arc<Mcp>>, Extension(caller): Extension<Caller>, headers: HeaderMap, body: Bytes) -> Response {
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return failure(StatusCode::BAD_REQUEST, &Value::Null, -32700, "Parse error", None);
    };
    let Some(method) = message["method"].as_str() else {
        return failure(StatusCode::BAD_REQUEST, &Value::Null, -32600, "Send one JSON-RPC request per POST.", None);
    };
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = &message["params"];
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let declared = params["_meta"][VERSION_KEY].as_str();
    // A handshake client names its version only in the header, if at all.
    let modern = declared.is_some() || header("mcp-protocol-version") == Some(MODERN);
    if modern {
        let mismatch = |what: &str| failure(StatusCode::BAD_REQUEST, id, -32020, &format!("Header mismatch: {what}"), None);
        if declared != Some(MODERN) {
            let data = json!({"supported": [MODERN], "requested": declared.unwrap_or_default()});
            return failure(StatusCode::BAD_REQUEST, id, -32022, "Unsupported protocol version", Some(data));
        }
        if header("mcp-protocol-version").is_some_and(|version| version != MODERN) {
            return mismatch("MCP-Protocol-Version");
        }
        if header("mcp-method").is_some_and(|value| value != method) {
            return mismatch("Mcp-Method");
        }
        let named = header("mcp-name").filter(|value| !value.starts_with("=?base64?"));
        if method == "tools/call" && named.is_some_and(|value| Some(value) != params["name"].as_str()) {
            return mismatch("Mcp-Name");
        }
    }
    let capabilities = json!({"tools": {}});
    let mut result = match method {
        "server/discover" => json!({
            "supportedVersions": [MODERN],
            "capabilities": capabilities,
            "instructions": INSTRUCTIONS,
            "ttlMs": 3_600_000,
            "cacheScope": "public",
        }),
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            json!({
                "protocolVersion": LEGACY.iter().find(|version| **version == asked).unwrap_or(&LEGACY[0]),
                "capabilities": capabilities,
                "serverInfo": server_info(),
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools::list(&mcp), "ttlMs": 3_600_000, "cacheScope": "public"}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !tools::known(&mcp, name) {
                return failure(StatusCode::OK, id, -32602, &format!("Unknown tool: {name}"), None);
            }
            let empty = json!({});
            let arguments = params.get("arguments").filter(|arguments| arguments.is_object()).unwrap_or(&empty);
            match tools::call(&mcp, caller, name, arguments).await {
                Ok(data) => json!({"content": [{"type": "text", "text": data.to_string()}], "structuredContent": data, "isError": false}),
                // The assistant reads this and can correct itself or tell the room.
                Err(problem) => json!({"content": [{"type": "text", "text": format!("{problem:#}")}], "isError": true}),
            }
        }
        _ => {
            let status = if modern { StatusCode::NOT_FOUND } else { StatusCode::OK };
            return failure(status, id, -32601, "Method not found", None);
        }
    };
    if modern {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": server_info()});
    }
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

#[cfg(test)]
mod tests;
