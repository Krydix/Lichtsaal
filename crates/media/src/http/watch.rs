//! "Play this film" sessions and the stream of a film that is still downloading.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, Method},
};
use futures::stream;
use serde::Deserialize;

use super::*;
use crate::downloads::Watcher;

/// Large enough to be efficient, small enough that a seek is not held up behind a read.
const CHUNK: usize = 256 * 1024;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartWatch {
    /// Start the player by itself once the film is ready (the default).
    auto_play: Option<bool>,
}

fn watcher(state: &SharedState) -> Result<&Watcher, ApiError> {
    state.watch.as_ref().ok_or(ApiError(AppError::NotConfigured))
}

pub(super) async fn start(State(state): State<SharedState>, Path(id): Path<String>, body: Bytes) -> ApiResult {
    let options: StartWatch = if body.iter().all(u8::is_ascii_whitespace) {
        StartWatch::default()
    } else {
        serde_json::from_slice(&body).map_err(|error| AppError::invalid(format!("invalid JSON: {error}")))?
    };
    ok(&json!({"watch": watcher(&state)?.start(&id, options.auto_play.unwrap_or(true)).await?}))
}

pub(super) async fn status(State(state): State<SharedState>) -> ApiResult {
    ok(&json!({"watch": watcher(&state)?.status()}))
}

pub(super) async fn play_now(State(state): State<SharedState>) -> ApiResult {
    ok(&json!({"watch": watcher(&state)?.play_now().await?}))
}

pub(super) async fn stop(State(state): State<SharedState>) -> ApiResult {
    ok(&json!({"watch": watcher(&state)?.stop()}))
}

/// `bytes=a-` or `bytes=a-b`; anything else is the whole file.
fn requested_range(headers: &HeaderMap, length: u64) -> Option<(u64, u64)> {
    let last = length.checked_sub(1)?;
    let Some(range) = headers.get(header::RANGE).and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("bytes=")) else {
        return Some((0, last));
    };
    let Some((start, end)) = range.split_once('-') else { return Some((0, last)) };
    let Ok(start) = start.trim().parse::<u64>() else { return Some((0, last)) };
    let end = end.trim().parse::<u64>().map_or(last, |end| end.min(last));
    (start <= end).then_some((start, end))
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).as_deref() {
        Some("mkv") => "video/x-matroska",
        Some("mp4" | "m4v") => "video/mp4",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("ts") => "video/mp2t",
        _ => "application/octet-stream",
    }
}

/// Serves the film of the watch session that owns `token`. A read of a part
/// that is not downloaded yet waits for it, and moves the download there.
pub(super) async fn stream(State(state): State<SharedState>, Path(token): Path<String>, method: Method, headers: HeaderMap) -> Response {
    let Some(source) = state.watch.as_ref().and_then(|watch| watch.stream(&token)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ranged = headers.contains_key(header::RANGE);
    let Some((start, end)) = requested_range(&headers, source.length) else {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{}", source.length))
            .body(Body::empty())
            .unwrap_or_default();
    };
    let response = Response::builder()
        .status(if ranged { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, content_type(&source.path))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, end - start + 1);
    let response = if ranged { response.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{}", source.length)) } else { response };
    if method == Method::HEAD {
        return response.body(Body::empty()).unwrap_or_default();
    }
    let body = stream::try_unfold(start, move |offset| {
        let source = source.clone();
        async move {
            if offset > end {
                return Ok(None);
            }
            // Read ahead of this position first, also while the data here is already on disk.
            source.torrent.stream_from(source.file_index, offset);
            let wanted = ((end - offset + 1).min(CHUNK as u64)) as usize;
            let data = source.torrent.read_file(source.file_index, offset, wanted).await.map_err(std::io::Error::other)?;
            if data.is_empty() {
                return Err(std::io::Error::other("the film ended early"));
            }
            let next = offset + data.len() as u64;
            Ok(Some((Bytes::from(data), next)))
        }
    });
    response.body(Body::from_stream(body)).unwrap_or_default()
}

#[cfg(test)]
#[test]
fn ranges() {
    let range = |value: &str, length| {
        let mut headers = HeaderMap::new();
        if !value.is_empty() {
            headers.insert(header::RANGE, value.parse().unwrap());
        }
        requested_range(&headers, length)
    };
    assert_eq!(range("", 100), Some((0, 99)));
    assert_eq!(range("bytes=10-", 100), Some((10, 99)));
    assert_eq!(range("bytes=10-19", 100), Some((10, 19)));
    assert_eq!(range("bytes=90-500", 100), Some((90, 99)));
    assert_eq!(range("bytes=100-", 100), None);
    assert_eq!(range("bytes=-5", 100), Some((0, 99)));
    assert_eq!(range("", 0), None);
    assert_eq!((content_type("Film/Film.MKV"), content_type("a.mp4"), content_type("a")), ("video/x-matroska", "video/mp4", "application/octet-stream"));
}
