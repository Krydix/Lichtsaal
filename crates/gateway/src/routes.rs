//! HTTP routes. Same paths, methods, bodies and status codes as the Node
//! server's `/api/*` surface (minus the media proxy and static files,
//! which the host binary mounts itself).

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::{MethodRouter, any, delete, get, post, put};
use serde_json::{Value, json};

use crate::discovery::discover_kodi_devices;
use crate::error::{ApiError, ApiResult, json_response, not_found, ok_json};
use crate::events::{MAX_INBOUND_BYTES, serve_socket};
use crate::jsutil::{encode_uri_component, is_video_id, js_number, js_string, js_truthy};
use crate::kodi::{kodi_rpc, sanitize_kodi_config};
use crate::player::{InputAction, LibraryKind, SkipDirection};
use crate::playback::Core;
use crate::state::PlayerChoice;
use crate::youtube::{download_filenames, normalize_connector_items, normalize_video};

type Shared = State<Arc<Core>>;

const MAX_JSON_BODY: usize = 64 * 1024;

async fn read_json(body: Body) -> ApiResult<Value> {
    let bytes =
        axum::body::to_bytes(body, MAX_JSON_BODY).await.map_err(|_| ApiError::new("Request body is too large."))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| ApiError::new("Invalid JSON body."))
}

/// First value of a query parameter, like `URLSearchParams.get`.
fn query_param(uri: &Uri, name: &str) -> Option<String> {
    url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn ok() -> Response {
    ok_json(&json!({ "ok": true }))
}

async fn fallback() -> Response {
    not_found()
}

/// Unknown methods on known paths are 404 JSON, as in the Node server.
fn api(route: MethodRouter<Arc<Core>>) -> MethodRouter<Arc<Core>> {
    route.fallback(fallback)
}

pub(crate) fn router(core: Arc<Core>) -> Router {
    Router::new()
        .route("/api/status", any(status))
        .route("/api/stream/{token}", api(get(stream).head(stream)))
        .route("/api/account/session", api(get(account_session).delete(account_disconnect)))
        .route("/api/account/import", api(get(account_import_options).post(account_import)))
        .route("/api/account/browser", api(get(browser_status).delete(browser_stop)))
        .route("/api/account/browser/start", api(post(browser_start)))
        .route("/api/account/browser/complete", api(post(browser_complete)))
        .route("/api/catalog/home", any(catalog_home))
        .route("/api/catalog/search", any(catalog_search))
        .route("/api/catalog/video/{id}", api(get(catalog_video)))
        .route("/api/catalog/suggestions", api(get(catalog_suggestions)))
        .route("/api/catalog/download/{file}", api(get(catalog_download)))
        .route("/api/catalog/channel/{id}", any(catalog_channel))
        .route("/api/catalog/watch/{id}", api(get(watch_context)))
        .route("/api/catalog/watch/{id}/continuation", api(post(watch_continuation)))
        .route("/api/queue", api(get(queue_get).post(queue_add)))
        .route("/api/queue/{id}", api(delete(queue_remove)))
        .route("/api/queue/{id}/move", api(post(queue_move).delete(queue_remove)))
        .route("/api/playback/silent.wav", api(get(silent_audio).head(silent_audio)))
        .route("/api/playback/play", api(post(playback_play)))
        .route("/api/playback/preview", api(get(playback_preview)))
        .route("/api/playback/control", api(post(playback_control)))
        .route("/api/kodi/image", api(get(kodi_image)))
        .route("/api/settings/library", api(get(library_status)))
        .route("/api/kodi/scan", api(post(kodi_scan)))
        .route("/api/kodi/availability", api(post(kodi_availability)))
        .route("/api/kodi/library/{kind}", api(get(kodi_library)))
        .route("/api/kodi/library/{kind}/{id}", api(get(kodi_details)))
        .route("/api/kodi/play", api(post(kodi_play)))
        .route("/api/kodi/watched", api(post(kodi_watched)))
        .route("/api/kodi/input", api(post(kodi_input)))
        .route("/api/settings/languages", api(get(languages).put(update_languages)))
        .route("/api/settings/series-option", api(put(update_series_option)))
        .route("/api/settings/quality", api(put(update_quality)))
        .route("/api/player/options", api(get(player_options).put(update_options)))
        .route("/api/player", api(get(player_get).put(player_put)))
        .route("/api/settings/kodi", api(put(settings_kodi)))
        .route("/api/settings/kodi/test", api(post(settings_kodi_test)))
        .route("/api/devices/discover", api(get(devices_discover)))
        .route("/api/events", api(get(events)))
        .route("/api/{*rest}", any(fallback))
        .with_state(core)
}

// --- status / account -------------------------------------------------------

async fn media_backend_health(core: &Core) -> bool {
    if core.connector.embedded.get().is_some() {
        return true;
    }
    core.http
        .get(format!("{}/healthz", core.settings.media_base_url))
        .timeout(std::time::Duration::from_secs(1))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}

async fn status(State(core): Shared) -> Response {
    let (account, kodi, media) = tokio::join!(core.connector.session(), core.player.ping(), media_backend_health(&core));
    let mut payload = core.snapshot();
    payload["account"] = account.unwrap_or_else(|_| json!({ "connected": false }));
    // "The active player answers": the UI reads this as "player ready".
    payload["kodiConnected"] = json!(kodi.is_ok());
    payload["player"] = json!(core.player_choice().as_str());
    payload["mediaBackendConnected"] = json!(media);
    ok_json(&payload)
}

async fn account_session(State(core): Shared) -> ApiResult {
    Ok(ok_json(&core.connector.session().await?))
}

async fn account_disconnect(State(core): Shared) -> ApiResult {
    // The cookies for lookups go first, so they are gone even if the session service is not answering.
    core.forget_account();
    let (upstream_ok, payload) = core.connector.delete_session().await?;
    Ok(json_response(if upstream_ok { StatusCode::OK } else { StatusCode::BAD_REQUEST }, &payload))
}

async fn browser_status(State(core): Shared) -> Response {
    let (mut payload, account) = tokio::join!(core.browser.status(), core.connector.session());
    payload["account"] = account.unwrap_or_else(|_| json!({ "connected": false }));
    ok_json(&payload)
}

async fn browser_start(State(core): Shared) -> ApiResult {
    core.browser.start().await?;
    Ok(ok())
}

async fn browser_complete(State(core): Shared) -> ApiResult {
    let cookies = core.browser.read_cookies().await?;
    if cookies.is_empty() {
        return Err(ApiError::new("No YouTube cookies were found. Finish signing in, then try again."));
    }
    let payload = core.adopt_account(&cookies).await?;
    core.browser.stop().await;
    Ok(ok_json(&payload))
}

/// Browsers whose YouTube sign-in can be imported.
async fn account_import_options() -> Response {
    ok_json(&json!({ "browsers": crate::browser_import::installed() }))
}

/// Connects the account from a browser the user is already signed in with.
async fn account_import(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let browser = body["browser"].as_str().unwrap_or("");
    let cookies = crate::browser_import::read(browser).await?;
    Ok(ok_json(&core.adopt_account(&cookies).await?))
}

async fn browser_stop(State(core): Shared) -> Response {
    core.browser.stop().await;
    ok()
}

// --- catalog ----------------------------------------------------------------

async fn catalog_home(State(core): Shared, uri: Uri) -> ApiResult {
    let continuation = query_param(&uri, "continuation").unwrap_or_default();
    match core.connector.home(&continuation).await {
        Ok(home) => Ok(ok_json(&json!({
            "personalized": true,
            "items": normalize_connector_items(home.get("items")),
            "nextPageToken": home.get("nextPageToken").cloned().unwrap_or(Value::Null),
        }))),
        Err(_) if !continuation.is_empty() => Err(ApiError::new("Unable to load more Home recommendations.")),
        Err(_) => Ok(ok_json(&json!({
            "personalized": false,
            "items": core.ytdlp.search("popular videos", 24).await?,
            "nextPageToken": null,
        }))),
    }
}

async fn catalog_search(State(core): Shared, uri: Uri) -> ApiResult {
    let query = query_param(&uri, "q").unwrap_or_default();
    Ok(ok_json(&core.ytdlp.results(&query, offset(&uri)?).await?))
}

fn offset(uri: &Uri) -> ApiResult<usize> {
    query_param(uri, "offset")
        .as_deref()
        .unwrap_or("0")
        .parse()
        .ok()
        .filter(|n| *n <= 3000)
        .ok_or_else(|| ApiError::new("Invalid page."))
}

async fn catalog_video(State(core): Shared, Path(id): Path<String>) -> ApiResult {
    Ok(ok_json(&json!({"items":[core.ytdlp.video(&id).await?]})))
}

async fn catalog_suggestions(State(core): Shared, uri: Uri) -> Response {
    let query = query_param(&uri, "q").unwrap_or_default();
    let term = query.trim();
    let empty = || ok_json(&json!([]));
    if !(2..=100).contains(&term.chars().count()) || term.contains("://") {
        return empty();
    }
    // Public, unauthenticated predictions. An outage should never block submitting the search.
    let response = core
        .http
        .get("https://suggestqueries.google.com/complete/search")
        .query(&[("client", "firefox"), ("ds", "yt"), ("q", term), ("oe", "utf-8")])
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await;
    let Ok(response) = response else { return empty() };
    let Ok(data) = response.json::<Value>().await else { return empty() };
    let Some(list) = data[1].as_array() else { return empty() };
    let suggestions: Vec<_> =
        list.iter().filter_map(Value::as_str).filter(|s| !s.is_empty() && s.chars().count() <= 160).take(5).collect();
    ok_json(&json!(suggestions))
}

async fn catalog_download(State(core): Shared, Path(file): Path<String>, uri: Uri) -> ApiResult {
    let Some(video_id) = file.strip_suffix(".mp4").filter(|id| is_video_id(id)) else { return Ok(not_found()) };
    let (ascii, utf8) = download_filenames(query_param(&uri, "title").as_deref());
    let disposition = format!(
        "attachment; filename=\"{ascii}.mp4\"; filename*=UTF-8''{}",
        encode_uri_component(&format!("{utf8}.mp4"))
    );
    let mut response = Response::new(core.ytdlp.download(video_id)?);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).unwrap_or(HeaderValue::from_static("attachment; filename=\"video.mp4\"")),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

async fn catalog_channel(State(core): Shared, Path(id): Path<String>, uri: Uri) -> ApiResult {
    Ok(ok_json(&core.ytdlp.channel(&id, offset(&uri)?).await?))
}

async fn watch_context(State(core): Shared, Path(video_id): Path<String>) -> ApiResult {
    if !is_video_id(&video_id) {
        return Err(ApiError::new("Invalid video id."));
    }
    let mut context = core.connector.context(&video_id).await?;
    let recommendations = normalize_connector_items(context.get("recommendations"));
    if !context.is_object() {
        context = json!({});
    }
    context["recommendations"] = Value::Array(recommendations);
    Ok(ok_json(&context))
}

async fn watch_continuation(State(core): Shared, Path(video_id): Path<String>, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let continuation = body.get("continuation").filter(|value| !value.is_null()).map(js_string).unwrap_or_default();
    if continuation.is_empty() || continuation.encode_utf16().count() > 16_000 {
        return Err(ApiError::new("Invalid comments continuation."));
    }
    let request = json!({ "videoId": video_id, "continuation": continuation, "replies": body["replies"] == true });
    Ok(ok_json(&core.connector.comments(&request).await?))
}

// --- queue ------------------------------------------------------------------

async fn queue_get(State(core): Shared) -> Response {
    ok_json(&core.snapshot())
}

async fn queue_changed(core: &Core, status: StatusCode) -> ApiResult {
    core.persist().await?;
    core.broadcast_state();
    Ok(json_response(status, &core.snapshot()))
}

async fn queue_add(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let video = normalize_video(&body).ok_or_else(|| ApiError::new("Invalid video."))?;
    let inserted = {
        let queue = &mut core.runtime.lock().app.queue;
        if !crate::queue::has_room(queue, &video) {
            return Err(ApiError::new("The queue is full. Remove a video first."));
        }
        crate::queue::add(queue, video, body["playNext"] == true)
    };
    core.prepare_next();
    core.persist().await?;
    core.broadcast_state();
    let mut result = core.snapshot();
    let status = if inserted.is_some() { StatusCode::CREATED } else { StatusCode::OK };
    result["addedQueueId"] = json!(inserted);
    Ok(json_response(status, &result))
}

async fn queue_remove(State(core): Shared, Path(id): Path<String>) -> ApiResult {
    crate::queue::remove(&mut core.runtime.lock().app.queue, &id);
    core.prepare_next();
    queue_changed(&core, StatusCode::OK).await
}

async fn queue_move(State(core): Shared, Path(id): Path<String>, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let direction = body["direction"].as_str().unwrap_or("");
    if let Some(target) = body["target"].as_str() {
        crate::queue::move_to(&mut core.runtime.lock().app.queue, &id, target);
    } else {
        crate::queue::move_item(&mut core.runtime.lock().app.queue, &id, direction);
    }
    core.prepare_next();
    queue_changed(&core, StatusCode::OK).await
}

// --- playback ---------------------------------------------------------------

async fn silent_audio(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let range = headers.get(header::RANGE).and_then(|value| value.to_str().ok());
    crate::silent::respond(method == Method::HEAD, query_param(&uri, "duration").as_deref(), range)
}

async fn playback_play(State(core): Shared, body: Body) -> ApiResult {
    let video = read_json(body).await?;
    let started = core.play_video(video).await?;
    Ok(ok_json(&started))
}

async fn playback_preview(State(core): Shared, uri: Uri) -> ApiResult {
    let token = query_param(&uri, "token").and_then(|v| v.parse::<u64>().ok());
    let seconds = query_param(&uri, "seconds").and_then(|v| v.parse::<u32>().ok());
    let Some((token, seconds)) = token.zip(seconds) else { return Ok(not_found()) };
    let Some(bytes) = core.preview(token, seconds).await else { return Ok(not_found()) };
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

async fn playback_control(State(core): Shared, body: Body) -> ApiResult {
    core.control(&read_json(body).await?).await?;
    Ok(ok())
}

// --- player library / remote ------------------------------------------------

async fn kodi_image(State(core): Shared, uri: Uri) -> ApiResult {
    let Some(source) = query_param(&uri, "url").filter(|source| !source.is_empty()) else {
        return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "Artwork not found." })));
    };
    let image = core.player.fetch_image(&source).await?;
    // Only ever serve artwork as an image; anything else the player hands
    // back is downgraded so it cannot run as a document on this origin.
    let content_type = Some(image.content_type.as_str())
        .filter(|value| value.to_ascii_lowercase().starts_with("image/"))
        .and_then(|value| HeaderValue::from_str(value).ok())
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let mut response = Response::new(Body::from(image.bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    Ok(response)
}

async fn library_status(State(core): Shared) -> ApiResult {
    let Some(switch) = &core.switch else { return Ok(not_found()) };
    Ok(ok_json(&switch.local().folder_status(false).await?))
}

async fn kodi_scan(State(core): Shared) -> ApiResult {
    core.player.scan_library().await?;
    Ok(json_response(StatusCode::ACCEPTED, &json!({ "ok": true })))
}

async fn kodi_availability(State(core): Shared, body: Body) -> ApiResult {
    let task = read_json(body).await?;
    Ok(ok_json(&core.player.availability(&task).await?.to_json()))
}

fn library_kind(kind: &str) -> Option<LibraryKind> {
    match kind {
        "movies" => Some(LibraryKind::Movies),
        "tvshows" => Some(LibraryKind::TvShows),
        _ => None,
    }
}

async fn kodi_library(State(core): Shared, Path(kind): Path<String>) -> ApiResult {
    let items = match library_kind(&kind) {
        Some(LibraryKind::Movies) => core.player.library_movies().await?,
        Some(_) => core.player.library_tvshows().await?,
        None => return Ok(not_found()),
    };
    Ok(ok_json(&json!({ "items": items })))
}

async fn kodi_details(State(core): Shared, Path((kind, id)): Path<(String, String)>) -> ApiResult {
    let digits = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit());
    let (Some(kind), true) = (library_kind(&kind), digits) else { return Ok(not_found()) };
    let id: i64 = id.parse().map_err(|_| ApiError::new("Unknown Kodi library item."))?;
    let details = if kind == LibraryKind::Movies {
        core.player.movie_details(id).await?
    } else {
        core.player.tvshow_details(id).await?
    };
    Ok(ok_json(&details))
}

/// (kind, id) from `{ type, id }`: "movies" is a movie, anything else an episode.
fn library_target(body: &Value) -> ApiResult<(LibraryKind, i64)> {
    let kind = if body["type"] == "movies" { LibraryKind::Movies } else { LibraryKind::Episodes };
    let id = body.get("id").map(js_number).unwrap_or(f64::NAN);
    if !id.is_finite() || id.fract() != 0.0 || id.abs() > 9_007_199_254_740_991.0 {
        return Err(ApiError::new("Invalid library item."));
    }
    Ok((kind, id as i64))
}

async fn kodi_play(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let (kind, id) = library_target(&body)?;
    core.play_library(kind, id, js_truthy(body.get("resume"))).await?;
    core.poll_now.notify_one();
    Ok(ok())
}

async fn kodi_watched(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let (kind, id) = library_target(&body)?;
    core.player.set_watched(kind, id, js_truthy(body.get("watched"))).await?;
    Ok(ok())
}

async fn kodi_input(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    match body["action"].as_str().unwrap_or("") {
        "text" => {
            let text = body.get("value").filter(|value| js_truthy(Some(value))).map(js_string).unwrap_or_default();
            core.player.send_text(&text).await?;
        }
        "stop" => core.stop().await?,
        "next" => core.skip(SkipDirection::Next).await?,
        "previous" => core.skip(SkipDirection::Previous).await?,
        action => {
            let input = InputAction::parse(action).ok_or_else(|| ApiError::new("Unknown remote command."))?;
            core.player.input(input).await?;
        }
    }
    // The remote shows the effect right away instead of at the next regular observation.
    core.poll_now.notify_one();
    Ok(ok())
}

// --- player choice ------------------------------------------------------------

async fn player_options(State(core): Shared) -> ApiResult {
    Ok(ok_json(&core.options().await?))
}

async fn languages(State(core): Shared) -> ApiResult {
    Ok(ok_json(&json!({"preferences":core.languages(),"codes":crate::languages::codes().collect::<Vec<_>>()})))
}
async fn update_languages(State(core): Shared, body: Body) -> ApiResult {
    let prefs: crate::languages::Languages =
        serde_json::from_value(read_json(body).await?).map_err(|_| ApiError::new("Invalid playback preferences"))?;
    if (prefs.audio != "original" && !crate::languages::codes().any(|c| c == prefs.audio))
        || !crate::languages::codes().any(|c| c == prefs.subtitle_language)
    {
        return Err(ApiError::new("Unknown language"));
    }
    core.save_languages(prefs).await?;
    languages(State(core)).await
}

async fn update_series_option(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let identity = body["identity"].as_str().ok_or_else(|| ApiError::new("Missing episode"))?;
    let option = serde_json::from_value(body.clone()).map_err(|_| ApiError::new("Invalid player option"))?;
    core.set_option(option, true, Some(identity)).await?;
    player_options(State(core)).await
}

async fn update_quality(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let height = body["maxHeight"].as_u64().and_then(|v| u32::try_from(v).ok()).ok_or_else(|| ApiError::new("Invalid quality"))?;
    core.ytdlp.set_max_height(height)?;
    core.runtime.lock().app.extra.insert("maxHeight".into(), json!(height));
    core.persist().await?;
    core.prepare_next();
    player_options(State(core)).await
}

async fn update_options(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let option = serde_json::from_value(body.clone()).map_err(|_| ApiError::new("Invalid player option"))?;
    core.set_option(option, false, body["identity"].as_str()).await?;
    player_options(State(core)).await
}

async fn player_get(State(core): Shared) -> Response {
    ok_json(&core.player_info())
}

async fn player_put(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let choice = body["player"]
        .as_str()
        .and_then(PlayerChoice::parse)
        .ok_or_else(|| ApiError::new("Choose the \"builtin\" or the \"kodi\" player."))?;
    core.choose_player(choice).await?;
    Ok(ok_json(&core.player_info()))
}

// --- Kodi settings / discovery (Kodi-specific by nature) ----------------------

async fn settings_kodi(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let public = {
        let mut runtime = core.runtime.lock();
        let config = sanitize_kodi_config(&body, &runtime.app.kodi)?;
        core.kodi.set_config(config.clone());
        runtime.app.kodi = config;
        runtime.app.kodi_configured = true;
        runtime.app.kodi.public()
    };
    core.persist().await?;
    core.broadcast_state();
    Ok(ok_json(&json!({ "kodi": public })))
}

async fn settings_kodi_test(State(core): Shared, body: Body) -> ApiResult {
    let body = read_json(body).await?;
    let current = core.runtime.lock().app.kodi.clone();
    let config = sanitize_kodi_config(&body, &current)?;
    kodi_rpc(&core.http, &config, core.settings.kodi_timeout, "JSONRPC.Ping", None).await?;
    Ok(ok())
}

async fn devices_discover(State(core): Shared) -> Response {
    let stored = core.kodi.config();
    ok_json(&json!({ "devices": discover_kodi_devices(&core.http, &stored).await }))
}

// --- live events ------------------------------------------------------------

async fn events(
    State(core): Shared,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else { return not_found() };
    // Subscribe before the upgrade completes so no broadcast is missed
    // between the initial snapshot and the first live message.
    let receiver = core.events.subscribe();
    upgrade
        .max_message_size(MAX_INBOUND_BYTES)
        .on_upgrade(move |socket| async move { serve_socket(socket, receiver, move || core.snapshot()).await })
}

/// Network video for the built-in player, fetched upstream in pieces.
async fn stream(State(core): Shared, axum::extract::Path(token): axum::extract::Path<String>, request: axum::extract::Request) -> axum::response::Response {
    let head_only = request.method() == axum::http::Method::HEAD;
    core.streams.serve(&token, request.headers(), head_only).await
}
