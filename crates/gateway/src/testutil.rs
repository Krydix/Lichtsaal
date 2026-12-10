//! Test helpers: local mock HTTP servers bound to 127.0.0.1.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use parking_lot::Mutex;
use serde_json::{Value, json};

/// Serve a router on an ephemeral loopback port; returns its base URL.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
    let address = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{address}")
}

#[derive(Debug, Clone)]
pub struct RecordedCall {
    pub body: Value,
    pub authorization: Option<String>,
    pub content_type: Option<String>,
}

type Handler = dyn Fn(&str, &Value) -> Value + Send + Sync;

struct MockInner {
    handler: Box<Handler>,
    calls: Mutex<Vec<RecordedCall>>,
    images: Mutex<Vec<(String, Option<String>)>>,
    required_auth: Mutex<Option<String>>,
}

/// A fake Kodi JSON-RPC endpoint. The handler maps (method, params) to a
/// result; `{ "__error": {..} }` produces a JSON-RPC error and
/// `{ "__status": 500 }` an HTTP error.
#[derive(Clone)]
pub struct MockKodi {
    inner: Arc<MockInner>,
    base: String,
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_string)
}

async fn rpc(State(inner): State<Arc<MockInner>>, headers: HeaderMap, body: String) -> Response {
    let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let authorization = header(&headers, "authorization");
    inner.calls.lock().push(RecordedCall {
        body: body.clone(),
        authorization: authorization.clone(),
        content_type: header(&headers, "content-type"),
    });
    if let Some(required) = inner.required_auth.lock().clone()
        && authorization.as_deref() != Some(required.as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let method = body["method"].as_str().unwrap_or("");
    let result = (inner.handler)(method, &body["params"]);
    if let Some(status) = result.get("__status").and_then(Value::as_u64) {
        return StatusCode::from_u16(status as u16).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR).into_response();
    }
    if let Some(error) = result.get("__error") {
        return axum::Json(json!({ "jsonrpc": "2.0", "id": body["id"], "error": error })).into_response();
    }
    axum::Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result })).into_response()
}

async fn image(State(inner): State<Arc<MockInner>>, uri: Uri, headers: HeaderMap) -> Response {
    inner.images.lock().push((uri.path().to_string(), header(&headers, "authorization")));
    if uri.path().contains("missing") {
        return StatusCode::NOT_FOUND.into_response();
    }
    ([("content-type", "image/png")], "PNGDATA").into_response()
}

impl MockKodi {
    pub async fn start(handler: impl Fn(&str, &Value) -> Value + Send + Sync + 'static) -> Self {
        let inner = Arc::new(MockInner {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
            images: Mutex::new(Vec::new()),
            required_auth: Mutex::new(None),
        });
        let router = Router::new()
            .route("/jsonrpc", post(rpc))
            .route("/image/{*rest}", get(image))
            .with_state(inner.clone());
        let base = serve(router).await;
        Self { inner, base }
    }

    pub fn address(&self) -> String {
        format!("{}/jsonrpc", self.base)
    }

    pub fn port(&self) -> u16 {
        self.base.rsplit(':').next().and_then(|port| port.parse().ok()).unwrap_or(0)
    }

    pub fn calls(&self) -> Vec<RecordedCall> {
        self.inner.calls.lock().clone()
    }

    pub fn methods(&self) -> Vec<String> {
        self.calls().iter().filter_map(|call| call.body["method"].as_str().map(str::to_string)).collect()
    }

    pub fn image_requests(&self) -> Vec<(String, Option<String>)> {
        self.inner.images.lock().clone()
    }

    pub fn require_basic_auth(&self, header_value: &str) {
        *self.inner.required_auth.lock() = Some(header_value.to_string());
    }
}
