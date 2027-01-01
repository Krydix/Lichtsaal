//! Catalog browsing.

use axum::extract::{Path, State};
use serde_json::json;

use super::*;
use crate::catalog::is_imdb_id;

async fn catalog_response(state: &SharedState, payload: serde_json::Value) -> ApiResult {
    match &state.library {
        Some(library) => ok(&library.annotate(payload).await),
        None => ok(&payload),
    }
}

pub(super) async fn search(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    let media_type = match query.get("type").map(String::as_str).unwrap_or_default() {
        "" => MediaType::Movie,
        value => required_media_type(value)?,
    };
    let text = query.get("q").map(String::as_str).unwrap_or_default();
    let limit = parse_limit(&query, 24) as usize;
    catalog_response(&state, json!({"items": state.service.search_catalog(text, media_type, limit).await?})).await
}

pub(super) async fn discover(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    let media_type = required_media_type(query.get("type").map(String::as_str).unwrap_or_default())?;
    catalog_response(&state, json!({"items": state.service.discover_catalog(media_type, parse_limit(&query, 24) as usize).await?}))
        .await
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
    let details = state.service.catalog_details(media_type, &catalog_id(&id)?).await?;
    let mut payload = json!(&details);
    let monitors: Vec<_> = state.service.monitors().await?.into_iter().filter(|m| {
        m.media.media_type == media_type && (m.media == details.media || details.external_ids.get(&m.media.source) == Some(&m.media.id))
    }).collect();
    payload["monitors"] = json!(monitors);
    payload["releasePicker"] = json!(state.service.download_settings().await?.release_picker);
    catalog_response(&state, payload).await
}

pub(super) async fn season(State(state): State<SharedState>, Path((id, number)): Path<(String, String)>) -> ApiResult {
    let id = catalog_id(&id)?;
    let season = number
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|season| *season >= 0)
        .ok_or_else(|| ApiError(AppError::invalid("season must be a non-negative integer")))?;
    catalog_response(&state, json!(state.service.catalog_season(&id, season).await?)).await
}
