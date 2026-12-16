//! TMDB token and indexer settings.

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
};
use serde::Deserialize;
use serde_json::json;

use super::*;
use crate::app::{DownloadSettings, SaveIndexerCommand};

fn tmdb(state: &HttpState) -> Result<&Arc<tmdb::Provider>, ApiError> {
    state.tmdb.as_ref().ok_or(ApiError(AppError::NotConfigured))
}

pub(super) async fn tmdb_status(State(state): State<SharedState>) -> ApiResult {
    match &state.tmdb {
        Some(provider) => ok(&provider.status().await?),
        None => ok(&tmdb::ConfigurationStatus { configured: false, managed: false, source: "none".into() }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TokenCommand {
    #[serde(default)]
    token: String,
}

pub(super) async fn configure_tmdb(State(state): State<SharedState>, JsonBody(command): JsonBody<TokenCommand>) -> ApiResult {
    ok(&tmdb(&state)?.configure(&command.token).await?)
}

pub(super) async fn test_tmdb(State(state): State<SharedState>) -> ApiResult {
    let provider = tmdb(&state)?;
    provider.validate().await?;
    ok(&provider.status().await?)
}

pub(super) async fn remove_tmdb(State(state): State<SharedState>) -> ApiResult {
    ok(&tmdb(&state)?.remove().await?)
}

pub(super) async fn list_indexers(State(state): State<SharedState>) -> ApiResult {
    items(&state.service.list_indexers().await?)
}

pub(super) async fn create_indexer(State(state): State<SharedState>, JsonBody(command): JsonBody<SaveIndexerCommand>) -> ApiResult {
    let created = state.service.create_indexer(command).await?;
    let mut response = json_response(StatusCode::CREATED, &created);
    if let Ok(location) = format!("{API_PREFIX}/settings/indexers/{}", created.id).parse() {
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
}

pub(super) async fn update_indexer(State(state): State<SharedState>, Path(id): Path<String>, JsonBody(command): JsonBody<SaveIndexerCommand>) -> ApiResult {
    ok(&state.service.update_indexer(&id, command).await?)
}

pub(super) async fn delete_indexer(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    state.service.delete_indexer(&id).await?;
    ok(&json!({"deleted": true}))
}

pub(super) async fn test_indexer(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.test_indexer(&id).await?)
}

/// The keyless providers shipped with the application.
pub(super) async fn list_builtin_indexers(State(state): State<SharedState>) -> ApiResult {
    items(&state.service.list_builtin_indexers().await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnabledCommand {
    enabled: bool,
}

/// Enables or disables one built-in provider (`apibay`, `yts`, `eztv`,
/// `torrents-csv`, `knaben`).
pub(super) async fn set_builtin_indexer(State(state): State<SharedState>, Path(id): Path<String>, JsonBody(command): JsonBody<EnabledCommand>) -> ApiResult {
    ok(&state.service.set_builtin_indexer_enabled(&id, command.enabled).await?)
}

pub(super) async fn test_builtin_indexer(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.test_builtin_indexer(&id).await?)
}

pub(super) async fn download_settings(State(state): State<SharedState>) -> ApiResult {
    ok(&state.service.download_settings().await?)
}

pub(super) async fn set_download_settings(State(state): State<SharedState>, JsonBody(settings): JsonBody<DownloadSettings>) -> ApiResult {
    ok(&state.service.set_download_settings(settings).await?)
}
