//! Read-only views of background work: jobs, downloads, imports, scans.

use axum::extract::{Path, State};

use super::*;

fn request_id(query: &HashMap<String, String>) -> &str {
    query.get("requestId").map(String::as_str).unwrap_or_default()
}

pub(super) async fn list_jobs(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    items(&state.service.list_jobs(request_id(&query), parse_limit(&query, 100)).await?)
}

pub(super) async fn get_job(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.get_job(&id).await?)
}

pub(super) async fn list_downloads(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    items(&state.service.list_downloads(request_id(&query), parse_limit(&query, 100)).await?)
}

pub(super) async fn get_download(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.get_download(&id).await?)
}

pub(super) async fn list_imports(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    items(&state.service.list_media_imports(request_id(&query), parse_limit(&query, 100)).await?)
}

pub(super) async fn get_import(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.get_media_import(&id).await?)
}

pub(super) async fn list_kodi_scans(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    items(&state.service.list_kodi_scans(request_id(&query), parse_limit(&query, 100)).await?)
}
