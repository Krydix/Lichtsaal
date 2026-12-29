//! The HTTP adapter: `/healthz` and everything below `/api/media/v1`.
//!
//! Responses never contain secrets, provider download URLs, torrent
//! metainfo or host filesystem paths; the domain types leave those fields
//! out of their JSON form, and error messages are built without them.

mod activity;
mod catalog;
mod events;
mod requests;
mod settings;
mod watch;
#[cfg(test)]
mod tests;

use std::{collections::HashMap, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::{FromRequest, Request},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures::FutureExt;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    app::{MediaType, Service},
    catalog::{ActiveCatalog, tmdb},
    error::AppError,
};

pub const API_PREFIX: &str = "/api/media/v1";
/// Films that are still downloading are served to the player below this
/// path, by an unguessable token. It is outside the API prefix because the
/// player sends no pairing credential.
pub const STREAM_PREFIX: &str = "/api/stream/torrent";
const MAX_BODY_BYTES: usize = 1 << 20;
const CORRELATION_HEADER: &str = "x-correlation-id";

/// Everything the handlers need.
pub struct HttpState {
    pub library: Option<Arc<dyn crate::CatalogLibrary>>,
    pub service: Service,
    /// "Play this film" sessions; `None` answers like an unconfigured backend.
    pub watch: Option<crate::downloads::Watcher>,
    /// TMDB token management; `None` answers like an unconfigured backend.
    pub tmdb: Option<Arc<tmdb::Provider>>,
    /// Reports which catalog is active; `None` when no catalog is wired.
    pub catalog: Option<Arc<ActiveCatalog>>,
    /// Ends event streams on shutdown.
    pub shutdown: CancellationToken,
}

pub(crate) type SharedState = Arc<HttpState>;

pub fn router(state: HttpState) -> Router {
    let state: SharedState = Arc::new(state);
    // Mutable or fast-changing resources must not be cached.
    let no_store = Router::new()
        .route("/settings/tmdb", get(settings::tmdb_status).put(settings::configure_tmdb).delete(settings::remove_tmdb))
        .route("/settings/tmdb/test", post(settings::test_tmdb))
        .route("/settings/downloads", get(settings::download_settings).put(settings::set_download_settings))
        .route("/settings/indexers", get(settings::list_indexers).post(settings::create_indexer))
        .route("/settings/indexers/builtin", get(settings::list_builtin_indexers))
        .route("/settings/indexers/builtin/{id}", put(settings::set_builtin_indexer))
        .route("/settings/indexers/builtin/{id}/test", post(settings::test_builtin_indexer))
        .route("/settings/indexers/{id}", put(settings::update_indexer).delete(settings::delete_indexer))
        .route("/settings/indexers/{id}/test", post(settings::test_indexer))
        .route("/requests/monitors", post(requests::follow))
        .route("/requests/monitors/{id}", axum::routing::delete(requests::stop_monitor))
        .route("/requests/monitors/{id}/check", post(requests::check_monitor))
        .route("/activity", get(activity::snapshot))
        .route("/jobs", get(activity::list_jobs))
        .route("/jobs/{id}", get(activity::get_job))
        .route("/downloads", get(activity::list_downloads))
        .route("/downloads/{id}", get(activity::get_download))
        .route("/imports", get(activity::list_imports))
        .route("/imports/{id}", get(activity::get_import))
        .route("/kodi-scans", get(activity::list_kodi_scans))
        .layer(middleware::from_fn(no_store_header));
    let api = Router::new()
        .route("/catalog/search", get(catalog::search))
        .route("/catalog/discover", get(catalog::discover))
        .route("/catalog/source", get(catalog::source))
        .route("/catalog/tv/{id}/seasons/{number}", get(catalog::season))
        .route("/catalog/{type}/{id}", get(catalog::details))
        .route("/requests", post(requests::create).get(requests::list))
        .route("/requests/preview", post(requests::preview_releases))
        .route("/requests/{id}", get(requests::get).delete(requests::cancel))
        .route("/requests/{id}/retry", post(requests::retry))
        .route("/requests/{id}/releases", get(requests::latest_releases))
        .route("/requests/{id}/releases/search", post(requests::search_releases))
        .route("/requests/{id}/releases/best", post(requests::download_best))
        .route("/requests/{id}/releases/{candidate_id}/select", post(requests::select_release))
        .route("/events", get(events::stream))
        .merge(no_store);
    let no_store_watch = Router::new()
        .route("/requests/{id}/watch", post(watch::start))
        .route("/watch", get(watch::status).delete(watch::stop))
        .route("/watch/play", post(watch::play_now))
        .layer(middleware::from_fn(no_store_header));
    let api = api.merge(no_store_watch);
    Router::new()
        .route("/healthz", get(health))
        .route(&format!("{STREAM_PREFIX}/{{token}}"), get(watch::stream).head(watch::stream))
        .nest(API_PREFIX, api)
        .fallback(|| async { ApiError(AppError::NotFound) })
        .method_not_allowed_fallback(|| async { error_response(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "method not allowed") })
        .layer(middleware::from_fn(request_metadata))
        .with_state(state)
}

async fn health() -> Response {
    json_response(StatusCode::OK, &json!({"status": "ok", "service": "lichtsaal-media", "time": chrono::Utc::now()}))
}

async fn no_store_header(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The request's correlation id (client-supplied or generated).
#[derive(Clone)]
pub(crate) struct CorrelationId(pub String);

/// Assigns a correlation id, echoes it on the response and turns a handler
/// panic into a plain 500 instead of a dropped connection.
async fn request_metadata(mut request: Request, next: Next) -> Response {
    let supplied = request.headers().get(CORRELATION_HEADER).and_then(|value| value.to_str().ok()).map(str::trim).unwrap_or_default();
    let id = if !supplied.is_empty() && supplied.len() <= 128 && supplied.chars().all(|character| character.is_ascii_graphic()) {
        supplied.to_string()
    } else {
        crate::app::new_id()
    };
    request.extensions_mut().insert(CorrelationId(id.clone()));
    let mut response = match std::panic::AssertUnwindSafe(next.run(request)).catch_unwind().await {
        Ok(response) => response,
        Err(_) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "internal server error"),
    };
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(CORRELATION_HEADER, value);
    }
    response
}

pub(crate) fn json_response(status: StatusCode, value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-content-type-options", "nosniff")
            .body(Body::from(body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "internal server error"),
    }
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    json_response(status, &json!({"error": {"code": code, "message": message}}))
}

pub(crate) fn ok(value: &impl Serialize) -> ApiResult {
    Ok(json_response(StatusCode::OK, value))
}

pub(crate) fn items(values: &impl Serialize) -> ApiResult {
    ok(&json!({"items": values}))
}

/// A domain error rendered as `{"error":{"code","message"}}`.
pub(crate) struct ApiError(pub AppError);

pub(crate) type ApiResult = Result<Response, ApiError>;

impl From<AppError> for ApiError {
    fn from(error: AppError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            AppError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            AppError::NotConfigured => (StatusCode::SERVICE_UNAVAILABLE, "not_configured"),
            AppError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            AppError::Unreachable(_) => (StatusCode::SERVICE_UNAVAILABLE, "sources_unreachable"),
            AppError::VpnClosed(_) => (StatusCode::SERVICE_UNAVAILABLE, "vpn_unavailable"),
            AppError::Cancelled => (StatusCode::SERVICE_UNAVAILABLE, "shutting_down"),
            AppError::Invalid(_) => (StatusCode::BAD_REQUEST, "invalid_request"),
        };
        error_response(status, code, &self.0.to_string())
    }
}

/// One JSON value of at most 1 MiB; unknown fields are rejected by the
/// command types themselves.
pub(crate) struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| ApiError(AppError::invalid("invalid JSON: request body is unreadable or larger than 1 MiB")))?;
        serde_json::from_slice(&bytes).map(JsonBody).map_err(|error| ApiError(AppError::invalid(format!("invalid JSON: {error}"))))
    }
}

pub(crate) type QueryMap = axum::extract::Query<HashMap<String, String>>;

pub(crate) fn parse_limit(query: &HashMap<String, String>, fallback: i64) -> i64 {
    query.get("limit").and_then(|value| value.parse::<i64>().ok()).filter(|value| *value >= 1).unwrap_or(fallback)
}

pub(crate) fn required_media_type(value: &str) -> Result<MediaType, ApiError> {
    match value.trim() {
        "movie" => Ok(MediaType::Movie),
        "tv" => Ok(MediaType::Tv),
        _ => Err(ApiError(AppError::invalid("type must be movie or tv"))),
    }
}

pub(crate) fn actor_id(headers: &axum::http::HeaderMap) -> String {
    let actor = headers.get("x-actor-id").and_then(|value| value.to_str().ok()).map(str::trim).unwrap_or_default();
    if actor.is_empty() { "user:local".to_string() } else { actor.to_string() }
}
