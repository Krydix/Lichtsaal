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

/// One round trip for the phone, with the same limits as the collection routes.
pub(super) async fn snapshot(State(state): State<SharedState>) -> ApiResult {
    let service = &state.service;
    let (requests, jobs, downloads, imports, scans, monitors) = tokio::try_join!(
        service.list_requests(100),
        service.list_jobs("", 100),
        service.list_downloads("", 100),
        service.list_media_imports("", 100),
        service.list_kodi_scans("", 100),
        service.monitors()
    )?;
    ok(&json!({"requests":requests,"jobs":jobs,"downloads":downloads,"imports":imports,"scans":scans,"monitors":monitors}))
}
