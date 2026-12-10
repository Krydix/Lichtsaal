//! Catalog browsing.

use axum::extract::{Path, State};
use serde_json::json;

use super::*;
use crate::catalog::is_imdb_id;

pub(super) async fn search(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    let media_type = match query.get("type").map(String::as_str).unwrap_or_default() {
        "" => MediaType::Movie,
        value => required_media_type(value)?,
    };
    let text = query.get("q").map(String::as_str).unwrap_or_default();
    let limit = parse_limit(&query, 24) as usize;
    items(&state.service.search_catalog(text, media_type, limit).await?)
}

pub(super) async fn discover(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    let media_type = required_media_type(query.get("type").map(String::as_str).unwrap_or_default())?;
    items(&state.service.discover_catalog(media_type, parse_limit(&query, 24) as usize).await?)
}

/// Which catalog search and discover results come from.
pub(super) async fn source(State(state): State<SharedState>) -> ApiResult {
    let Some(catalog) = &state.catalog else { return Err(AppError::NotConfigured.into()) };
    ok(&json!({"source": catalog.active_source().await?}))
}

/// A TMDB id (positive integer) or an IMDb id (`tt…`).
fn catalog_id(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if is_imdb_id(value) {
        return Ok(value.to_string());
    }
    match value.parse::<i64>() {
        Ok(id) if id >= 1 => Ok(id.to_string()),
        _ => Err(ApiError(AppError::invalid("catalog id must be a positive integer or an IMDb id"))),
    }
}

pub(super) async fn details(State(state): State<SharedState>, Path((media_type, id)): Path<(String, String)>) -> ApiResult {
    let media_type = required_media_type(&media_type)?;
    ok(&state.service.catalog_details(media_type, &catalog_id(&id)?).await?)
}

pub(super) async fn season(State(state): State<SharedState>, Path((id, number)): Path<(String, String)>) -> ApiResult {
    let id = catalog_id(&id)?;
    let season = number.trim().parse::<i32>().ok().filter(|season| *season >= 0).ok_or_else(|| ApiError(AppError::invalid("season must be a non-negative integer")))?;
    ok(&state.service.catalog_season(&id, season).await?)
}
