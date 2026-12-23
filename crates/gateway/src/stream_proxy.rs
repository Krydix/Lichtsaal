//! Feeds network video to the built-in player in ranged pieces.
//!
//! YouTube throttles one long download to about playback speed, but serves
//! bounded ranges at full speed. The player asks this proxy for a stream and
//! the proxy fetches it upstream piece by piece, so the player can buffer far
//! ahead and seeks land in data it already has.
//!
//! Links expire and connections drop. The proxy asks for a new link when the
//! old one is refused and picks up a broken piece where it stopped, so neither
//! ends the video.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use futures::{Stream, StreamExt, future::BoxFuture, stream};
use parking_lot::Mutex;

/// Size of one upstream request.
const PIECE: u64 = 10 * 1024 * 1024;
const TOKEN_LIFETIME: Duration = Duration::from_secs(6 * 60 * 60);
/// A server that sends nothing for this long is asked again.
const SILENCE: Duration = Duration::from_secs(15);
/// Attempts in a row without a single byte before the player is told.
const ATTEMPTS: u32 = 6;

/// Looks up a new link for the one that was refused.
pub type Renew = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

struct Source {
    url: Mutex<String>,
    renew: Option<Renew>,
    /// Only one lookup at a time, for all requests of the player.
    renewing: tokio::sync::Mutex<()>,
}

pub struct StreamProxy {
    http: reqwest::Client,
    streams: Mutex<HashMap<String, (Arc<Source>, Instant)>>,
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
    pub fn register(&self, url: &str, renew: Option<Renew>) -> String {
        let token: String = rand::random::<[u8; 16]>().iter().map(|byte| format!("{byte:02x}")).collect();
        let now = Instant::now();
        let source = Arc::new(Source { url: Mutex::new(url.to_string()), renew, renewing: Default::default() });
        let mut streams = self.streams.lock();
        streams.retain(|_, (_, expires)| *expires > now);
        streams.insert(token.clone(), (source, now + TOKEN_LIFETIME));
        format!("/api/stream/{token}")
    }

    /// One piece, with a new link when the current one is refused.
    async fn piece(&self, source: &Source, start: u64, last: u64) -> reqwest::Result<reqwest::Response> {
        let end = last.min(start.saturating_add(PIECE - 1));
        let ask = |url: String| async move {
            self.http.get(url).header(header::RANGE, format!("bytes={start}-{end}")).send().await?.error_for_status()
        };
        let url = source.url.lock().clone();
        let refused = match ask(url.clone()).await {
            Err(error) if matches!(error.status().map(|status| status.as_u16()), Some(401 | 403 | 404 | 410)) => error,
            other => return other,
        };
        let Some(renew) = &source.renew else { return Err(refused) };
        {
            let _single = source.renewing.lock().await;
            if *source.url.lock() == url {
                let Some(new) = renew(url).await else { return Err(refused) };
                *source.url.lock() = new;
            }
        }
        let url = source.url.lock().clone();
        ask(url).await
    }

    pub async fn serve(self: &Arc<Self>, token: &str, headers: &HeaderMap, head_only: bool) -> Response {
        let now = Instant::now();
        // A video that is still being played keeps its address.
        let source = self.streams.lock().get_mut(token).filter(|(_, expires)| *expires > now).map(|(source, expires)| {
            *expires = now + TOKEN_LIFETIME;
            source.clone()
        });
        let Some(source) = source else { return plain(StatusCode::NOT_FOUND) };
        let (start, wanted_end) = requested_range(headers);
        let ranged = headers.contains_key(header::RANGE);
        let first = match self.piece(&source, start, wanted_end.unwrap_or(u64::MAX - PIECE)).await {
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

        let mut response = Response::new(if head_only { Body::empty() } else { Body::from_stream(self.clone().pieces(source, first, start, last, total)) });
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
    fn pieces(self: Arc<Self>, source: Arc<Source>, first: reqwest::Response, start: u64, last: u64, total: u64) -> impl Stream<Item = std::io::Result<Bytes>> {
        struct State {
            proxy: Arc<StreamProxy>,
            source: Arc<Source>,
            position: u64,
            last: u64,
            total: u64,
            /// Attempts since the last byte arrived.
            failures: u32,
            /// The current piece has sent something.
            delivered: bool,
            current: Option<stream::BoxStream<'static, reqwest::Result<Bytes>>>,
        }
        impl State {
            /// What went wrong, once trying again no longer helps.
            async fn failed(&mut self, error: String) -> Option<std::io::Error> {
                self.current = None;
                self.failures += 1;
                if self.failures >= ATTEMPTS {
                    self.position = u64::MAX;
                    return Some(std::io::Error::other(error));
                }
                tokio::time::sleep(Duration::from_millis(250 << self.failures)).await;
                None
            }
        }
        let state = State { proxy: self, source, position: start, last, total, failures: 0, delivered: false, current: Some(first.bytes_stream().boxed()) };
        stream::unfold(state, |mut state| async move {
            loop {
                if state.position > state.last {
                    return None;
                }
                let Some(current) = &mut state.current else {
                    let piece = tokio::time::timeout(SILENCE, state.proxy.piece(&state.source, state.position, state.last)).await;
                    let problem = match piece {
                        // Another size is another file; its bytes would not fit.
                        Ok(Ok(response)) if total_size(&response) != Some(state.total) => {
                            state.failures = ATTEMPTS;
                            "the video changed".to_string()
                        }
                        Ok(Ok(response)) => {
                            state.current = Some(response.bytes_stream().boxed());
                            state.delivered = false;
                            continue;
                        }
                        Ok(Err(error)) => error.to_string(),
                        Err(_) => "the video server does not answer".to_string(),
                    };
                    match state.failed(problem).await {
                        Some(error) => return Some((Err(error), state)),
                        None => continue,
                    }
                };
                let problem = match tokio::time::timeout(SILENCE, current.next()).await {
                    Ok(Some(Ok(mut bytes))) => {
                        let remaining = state.last + 1 - state.position;
                        if bytes.len() as u64 > remaining {
                            bytes.truncate(remaining as usize);
                        }
                        if bytes.is_empty() {
                            continue;
                        }
                        state.position += bytes.len() as u64;
                        state.failures = 0;
                        state.delivered = true;
                        return Some((Ok(bytes), state));
                    }
                    // This piece is done and the loop fetches the next one.
                    // An empty one counts as a failure, or it would be asked for forever.
                    Ok(None) if state.delivered => {
                        state.current = None;
                        continue;
                    }
                    Ok(None) => "the video server sent no data".to_string(),
                    Ok(Some(Err(error))) => error.to_string(),
                    Err(_) => "the video server stopped sending".to_string(),
                };
                if let Some(error) = state.failed(problem).await {
                    return Some((Err(error), state));
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_refused_link_is_renewed_and_a_broken_piece_continues() {
        use axum::{Router, extract::Path, routing::get};
        const TOTAL: usize = 300_000;
        let data = |at: usize| (at % 251) as u8;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let upstream = crate::testutil::serve(Router::new().route("/{link}", get(move |Path(link): Path<String>, headers: HeaderMap| {
            let log = log.clone();
            async move {
                let (start, _) = requested_range(&headers);
                let start = start as usize;
                log.lock().push((link.clone(), start));
                if link == "old" {
                    return plain(StatusCode::FORBIDDEN);
                }
                // Every answer breaks off after 100 KB.
                let part: Vec<u8> = (start..TOTAL.min(start + 100_000)).map(data).collect();
                let body = stream::iter([Ok(Bytes::from(part))]).chain(stream::once(async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Err(std::io::Error::other("connection lost"))
                }));
                let mut response = Response::new(Body::from_stream(body));
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                response.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {start}-{}/{TOTAL}", TOTAL - 1)).unwrap());
                response
            }
        }))).await;
        let proxy = Arc::new(StreamProxy::new());
        let new = format!("{upstream}/new");
        let renewed = new.clone();
        let renew: Renew = Arc::new(move |old| {
            assert!(old.ends_with("/old"));
            let new = renewed.clone();
            Box::pin(async move { Some(new) })
        });
        let path = proxy.register(&format!("{upstream}/old"), Some(renew));
        let token = path.rsplit('/').next().unwrap();
        let response = proxy.serve(token, &HeaderMap::new(), false).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), TOTAL * 2).await.unwrap();
        assert!(body.len() == TOTAL && body.iter().enumerate().all(|(at, byte)| *byte == data(at)));
        let links: Vec<String> = asked.lock().iter().map(|(link, _)| link.clone()).collect();
        assert_eq!(links.iter().filter(|link| *link == "old").count(), 1);

        // Without a way to get a new link the player learns at once.
        let path = proxy.register(&format!("{upstream}/old"), None);
        let refused = proxy.serve(path.rsplit('/').next().unwrap(), &HeaderMap::new(), false).await;
        assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    }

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
