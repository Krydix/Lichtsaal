//! HTTP surface, identical to `connector/server.mjs`: same paths, methods, JSON
//! bodies and status codes (200/202 on success, 400 `{ "error" }` on any failure,
//! 404 `{ "error": "Not found" }` otherwise, 204 for every `OPTIONS`), with the
//! static CORS headers on every response. Like the Node connector, the service
//! performs no authentication; it is meant to be reachable by the gateway only.
//!
//! All paths are relative, so the router can be nested under any prefix.

use std::future::Future;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    CONTENT_TYPE,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{any, get, post};
use serde_json::{Value, json};

use crate::service::Service;

type App = State<Arc<Service>>;

fn json_response(status: StatusCode, payload: &Value) -> Response {
    let mut response = Response::new(Body::from(payload.to_string()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

fn respond(status: StatusCode, result: Result<Value>) -> Response {
    match result {
        Ok(payload) => json_response(status, &payload),
        Err(error) => {
            tracing::error!(%error, "Connector request failed.");
            json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": error.to_string() }),
            )
        }
    }
}

async fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "error": "Not found" }))
}

/// `readJsonBody`: an empty body is `{}`.
fn parse_body(bytes: &Bytes) -> Result<Value> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|_| anyhow!("Invalid JSON body."))
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query?.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Runs work to completion even if the HTTP client goes away (the gateway gives up after
/// 10 s, but a session import or a history mark must still finish and be persisted).
async fn detached<F>(work: F) -> Result<Value>
where
    F: Future<Output = Result<Value>> + Send + 'static,
{
    tokio::spawn(work)
        .await
        .map_err(|_| anyhow!("Request failed."))?
}

async fn cors(State(service): App, request: Request, next: Next) -> Response {
    let mut response = if request.method() == Method::OPTIONS {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NO_CONTENT;
        response
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    if let Ok(origin) = HeaderValue::from_str(&service.settings.allowed_origin) {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    headers.insert(
        ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET,POST,DELETE,OPTIONS"),
    );
    headers.insert(
        ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type"),
    );
    response
}

async fn health(State(service): App) -> Response {
    json_response(StatusCode::OK, &service.health())
}

async fn get_session(State(service): App) -> Response {
    json_response(StatusCode::OK, &service.session_info())
}

async fn import_session(State(service): App, body: Bytes) -> Response {
    let result = detached(async move { service.import_session(&parse_body(&body)?).await }).await;
    respond(StatusCode::OK, result)
}

async fn delete_session(State(service): App) -> Response {
    let result = detached(async move {
        service
            .clear_session()
            .await
            .map(|()| json!({ "ok": true }))
    })
    .await;
    respond(StatusCode::OK, result)
}

async fn home(State(service): App, RawQuery(query): RawQuery) -> Response {
    let continuation = query_param(query.as_deref(), "continuation").unwrap_or_default();
    respond(StatusCode::OK, service.home(&continuation).await)
}

async fn watch_context(State(service): App, RawQuery(query): RawQuery) -> Response {
    let video_id = query_param(query.as_deref(), "id");
    respond(
        StatusCode::OK,
        service.watch_context(video_id.as_deref()).await,
    )
}

async fn watch_context_continuation(State(service): App, body: Bytes) -> Response {
    let result = async { service.comments_continuation(&parse_body(&body)?).await }.await;
    respond(StatusCode::OK, result)
}

async fn watch(State(service): App, body: Bytes) -> Response {
    let result = detached(async move { service.watch(&parse_body(&body)?).await }).await;
    respond(StatusCode::ACCEPTED, result)
}

async fn browser_status(State(service): App) -> Response {
    json_response(StatusCode::OK, &service.browser_status().await)
}

async fn browser_start(State(service): App) -> Response {
    let result = detached(async move {
        service
            .browser_start()
            .await
            .map(|()| json!({ "ok": true }))
    })
    .await;
    respond(StatusCode::OK, result)
}

async fn browser_complete(State(service): App) -> Response {
    respond(
        StatusCode::OK,
        detached(async move { service.browser_complete().await }).await,
    )
}

async fn browser_cancel(State(service): App) -> Response {
    let result = detached(async move {
        service.browser_cancel().await;
        Ok(json!({ "ok": true }))
    })
    .await;
    respond(StatusCode::OK, result)
}

pub(crate) fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/health", any(health))
        .route(
            "/api/ytsync/session",
            get(get_session).delete(delete_session).fallback(not_found),
        )
        .route(
            "/api/ytsync/session/import",
            post(import_session).fallback(not_found),
        )
        .route("/api/ytsync/home", get(home).fallback(not_found))
        .route(
            "/api/ytsync/watch-context",
            get(watch_context).fallback(not_found),
        )
        .route(
            "/api/ytsync/watch-context/continuation",
            post(watch_context_continuation).fallback(not_found),
        )
        .route("/api/ytsync/watch", post(watch).fallback(not_found))
        // Guided sign-in. In the Node code base these lived in the gateway as /api/account/browser*.
        .route(
            "/api/ytsync/browser",
            get(browser_status)
                .delete(browser_cancel)
                .fallback(not_found),
        )
        .route(
            "/api/ytsync/browser/start",
            post(browser_start).fallback(not_found),
        )
        .route(
            "/api/ytsync/browser/complete",
            post(browser_complete).fallback(not_found),
        )
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(service.clone(), cors))
        .with_state(service)
}
