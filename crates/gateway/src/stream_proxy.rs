//! Feeds network video to the built-in player in ranged pieces.
//!
//! YouTube throttles one long download to about playback speed, but serves
//! bounded ranges at full speed. The player asks this proxy for a stream and
//! the proxy fetches it upstream piece by piece, so the player can buffer far
//! ahead and seeks land in data it already has.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use parking_lot::Mutex;

/// Size of one upstream request.
const PIECE: u64 = 10 * 1024 * 1024;
const TOKEN_LIFETIME: Duration = Duration::from_secs(6 * 60 * 60);

pub struct StreamProxy {
    http: reqwest::Client,
    streams: Mutex<HashMap<String, (String, Instant)>>,
}

fn plain(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

/// `bytes=a-` or `bytes=a-b`; anything else is treated as the whole stream.
fn requested_range(headers: &HeaderMap) -> (u64, Option<u64>) {
    let Some(range) = headers.get(header::RANGE).and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("bytes=")) else {
        return (0, None);
    };
    let Some((start, end)) = range.split_once('-') else { return (0, None) };
    match start.trim().parse::<u64>() {
        Ok(start) => (start, end.trim().parse::<u64>().ok().filter(|end| *end >= start)),
        Err(_) => (0, None),
    }
}

/// Total size from `Content-Range: bytes a-b/total`.
fn total_size(response: &reqwest::Response) -> Option<u64> {
    response.headers().get(header::CONTENT_RANGE)?.to_str().ok()?.rsplit('/').next()?.parse().ok()
}

impl StreamProxy {
    pub fn new() -> Self {
        // No overall timeout: a piece is read for as long as the player keeps pulling.
        let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build().unwrap_or_default();
        Self { http, streams: Mutex::new(HashMap::new()) }
    }

    /// Returns the path under which `url` can now be fetched from this server.
    pub fn register(&self, url: &str) -> String {
        let token: String = rand::random::<[u8; 16]>().iter().map(|byte| format!("{byte:02x}")).collect();
        let now = Instant::now();
        let mut streams = self.streams.lock();
        streams.retain(|_, (_, expires)| *expires > now);
        streams.insert(token.clone(), (url.to_string(), now + TOKEN_LIFETIME));
        format!("/api/stream/{token}")
    }

    async fn piece(&self, url: &str, start: u64, last: u64) -> reqwest::Result<reqwest::Response> {
        let end = last.min(start.saturating_add(PIECE - 1));
        self.http.get(url).header(header::RANGE, format!("bytes={start}-{end}")).send().await?.error_for_status()
    }

    pub async fn serve(self: &std::sync::Arc<Self>, token: &str, headers: &HeaderMap, head_only: bool) -> Response {
        let Some(url) = self.streams.lock().get(token).filter(|(_, expires)| *expires > Instant::now()).map(|(url, _)| url.clone()) else {
            return plain(StatusCode::NOT_FOUND);
        };
        let (start, wanted_end) = requested_range(headers);
        let ranged = headers.contains_key(header::RANGE);
        let first = match self.piece(&url, start, wanted_end.unwrap_or(u64::MAX - PIECE)).await {
            Ok(response) => response,
            Err(error) if error.status() == Some(reqwest::StatusCode::RANGE_NOT_SATISFIABLE) => return plain(StatusCode::RANGE_NOT_SATISFIABLE),
            Err(_) => return plain(StatusCode::BAD_GATEWAY),
        };
        let Some(total) = total_size(&first).filter(|total| *total > 0) else { return plain(StatusCode::BAD_GATEWAY) };
        if start >= total {
            return plain(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        let last = wanted_end.unwrap_or(total - 1).min(total - 1);
        let content_type = first.headers().get(header::CONTENT_TYPE).cloned().unwrap_or(HeaderValue::from_static("application/octet-stream"));

        let mut response = Response::new(if head_only { Body::empty() } else { Body::from_stream(self.clone().pieces(url, first, start, last)) });
        *response.status_mut() = if ranged { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
        let out = response.headers_mut();
        out.insert(header::CONTENT_TYPE, content_type);
        out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        out.insert(header::CONTENT_LENGTH, HeaderValue::from(last + 1 - start));
        out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if ranged && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{last}/{total}")) {
            out.insert(header::CONTENT_RANGE, value);
        }
        response
    }

    /// The bytes `start..=last`, fetched upstream one piece after another.
    fn pieces(self: std::sync::Arc<Self>, url: String, first: reqwest::Response, start: u64, last: u64) -> impl Stream<Item = std::io::Result<Bytes>> {
        struct State {
            proxy: std::sync::Arc<StreamProxy>,
            url: String,
            position: u64,
            last: u64,
            /// Bytes the current piece has delivered; a piece with none means upstream has stopped.
            delivered: u64,
            current: Option<futures::stream::BoxStream<'static, reqwest::Result<Bytes>>>,
        }
        let state =
            State { proxy: self, url, position: start, last, delivered: 0, current: Some(first.bytes_stream().boxed()) };
        stream::unfold(state, |mut state| async move {
            loop {
                if state.position > state.last {
                    return None;
                }
                if state.current.is_none() {
                    match state.proxy.piece(&state.url, state.position, state.last).await {
                        Ok(response) => state.current = Some(response.bytes_stream().boxed()),
                        Err(error) => {
                            state.position = u64::MAX;
                            return Some((Err(std::io::Error::other(error)), state));
                        }
                    }
                }
                match state.current.as_mut()?.next().await {
                    Some(Ok(mut bytes)) => {
                        let remaining = state.last + 1 - state.position;
                        if bytes.len() as u64 > remaining {
                            bytes.truncate(remaining as usize);
                        }
                        if bytes.is_empty() {
                            continue;
                        }
                        state.position += bytes.len() as u64;
                        state.delivered += bytes.len() as u64;
                        return Some((Ok(bytes), state));
                    }
                    Some(Err(error)) => {
                        state.position = u64::MAX;
                        return Some((Err(std::io::Error::other(error)), state));
                    }
                    None if state.delivered == 0 => {
                        // An empty piece would be asked for again and again.
                        state.position = u64::MAX;
                        return Some((Err(std::io::Error::other("the video server sent no data")), state));
                    }
                    // This piece is done; the loop fetches the next one.
                    None => {
                        state.current = None;
                        state.delivered = 0;
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_parsed() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::RANGE, HeaderValue::from_str(value).unwrap());
            requested_range(&headers)
        };
        assert_eq!(requested_range(&HeaderMap::new()), (0, None));
        assert_eq!(with("bytes=100-"), (100, None));
        assert_eq!(with("bytes=100-199"), (100, Some(199)));
        assert_eq!(with("bytes=-500"), (0, None));
        assert_eq!(with("bytes=9-3"), (9, None));
    }
}
