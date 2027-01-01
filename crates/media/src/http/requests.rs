//! Media requests, release search and release selection.

use axum::{
    Extension,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
};

use super::*;
use crate::app::CreateRequestCommand;

pub(super) async fn create(
    State(state): State<SharedState>,
    Extension(correlation): Extension<CorrelationId>,
    headers: HeaderMap,
    JsonBody(mut command): JsonBody<CreateRequestCommand>,
) -> ApiResult {
    command.idempotency_key = headers.get("idempotency-key").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    command.correlation_id = correlation.0;
    let created = state.service.create_request(command).await?;
    let mut response = json_response(StatusCode::CREATED, &created);
    if let Ok(location) = format!("{API_PREFIX}/requests/{}", created.id).parse() {
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
}

pub(super) async fn get(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.get_request(&id).await?)
}

pub(super) async fn list(State(state): State<SharedState>, axum::extract::Query(query): QueryMap) -> ApiResult {
    items(&state.service.list_requests(parse_limit(&query, 100)).await?)
}

pub(super) async fn cancel(State(state): State<SharedState>, Extension(correlation): Extension<CorrelationId>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.cancel_request(&id, &actor_id(&headers), &correlation.0).await?)
}

pub(super) async fn retry(State(state): State<SharedState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.retry_request(&id, &actor_id(&headers)).await?)
}

pub(super) async fn search_releases(State(state): State<SharedState>, Extension(correlation): Extension<CorrelationId>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.search_request_releases(&id, &actor_id(&headers), &correlation.0).await?)
}

/// Searches and starts the best release now, as the automatic picker would.
pub(super) async fn download_best(State(state): State<SharedState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.acquire_best_release(&id, &actor_id(&headers), false).await?)
}

pub(super) async fn latest_releases(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    ok(&state.service.latest_request_release_search(&id).await?)
}

pub(super) async fn select_release(
    State(state): State<SharedState>,
    Extension(correlation): Extension<CorrelationId>,
    headers: HeaderMap,
    Path((id, candidate_id)): Path<(String, String)>,
) -> ApiResult {
    let selection = state.service.select_release_candidate(&id, &candidate_id, &actor_id(&headers), &correlation.0).await?;
    let mut response = json_response(StatusCode::ACCEPTED, &selection);
    if let Ok(location) = format!("{API_PREFIX}/jobs/{}", selection.job.id).parse() {
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
}

/// Searches releases for a title without creating a request; for tuning the automatic picker.
pub(super) async fn preview_releases(State(state): State<SharedState>, JsonBody(command): JsonBody<CreateRequestCommand>) -> ApiResult {
    ok(&state.service.preview_release_search(command).await?)
}

pub(super) async fn follow(State(state): State<SharedState>, JsonBody(command): JsonBody<crate::app::MonitorCommand>) -> ApiResult {
    ok(&state.service.follow(command).await?)
}

pub(super) async fn stop_monitor(State(state): State<SharedState>, Path(id): Path<String>) -> ApiResult {
    state.service.stop_monitor(&id).await?;
    ok(&json!({"stopped": true}))
}

pub(super) async fn check_monitor(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    axum::extract::Query(query): QueryMap,
) -> ApiResult {
    let upgrades =
        query.get("upgrades").map(|v| v.parse::<bool>().map_err(|_| AppError::invalid("invalid upgrade option"))).transpose()?;
    ok(&state.service.check_now(&id, upgrades).await?)
}
