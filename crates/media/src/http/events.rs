//! Server-sent events: a durable replay followed by live events.
//!
//! Wire format per event: `id: <sequence>`, `event: <type>`, `data: <JSON
//! envelope>`, blank line. A comment line `: keepalive` is sent every 20 s.

use std::{convert::Infallible, time::Duration};

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use tokio::sync::{broadcast::error::RecvError, mpsc};

use super::*;
use crate::events::Event;

const KEEPALIVE: Duration = Duration::from_secs(20);
const REPLAY_PAGE: i64 = 1000;

fn frame(event: &Event) -> Option<Bytes> {
    let data = serde_json::to_string(event).ok()?;
    Some(Bytes::from(format!("id: {}\nevent: {}\ndata: {}\n\n", event.sequence, event.event_type, data)))
}

pub(super) async fn stream(State(state): State<SharedState>, headers: HeaderMap, axum::extract::Query(query): QueryMap) -> Response {
    let mut after = headers.get("last-event-id").and_then(|value| value.to_str().ok()).and_then(|value| value.trim().parse::<i64>().ok()).unwrap_or(0);
    if let Some(value) = query.get("after").filter(|value| !value.is_empty()) {
        after = value.trim().parse().unwrap_or(0);
    }
    let monitors = query.get("live").is_some_and(|v| v == "monitors");
    let live_only = monitors || query.get("live").is_some_and(|v| v == "1");
    let (sender, mut receiver) = mpsc::channel::<Bytes>(64);
    // Subscribe before the replay so nothing published in between is lost.
    let mut live = state.service.bus().subscribe();
    let state = state.clone();
    tokio::spawn(async move {
        // Replays everything persisted after `after`; false when the client left.
        async fn replay(state: &HttpState, sender: &mpsc::Sender<Bytes>, after: &mut i64) -> bool {
            loop {
                let Ok(events) = state.service.list_events(*after, REPLAY_PAGE).await else { return false };
                let page = events.len();
                for event in events {
                    *after = event.sequence;
                    if let Some(bytes) = frame(&event)
                        && sender.send(bytes).await.is_err()
                    {
                        return false;
                    }
                }
                if (page as i64) < REPLAY_PAGE {
                    return true;
                }
            }
        }
        if !live_only && !replay(&state, &sender, &mut after).await {
            return;
        }
        let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => return,
                _ = sender.closed() => return,
                _ = keepalive.tick() => {
                    if sender.send(Bytes::from_static(b": keepalive\n\n")).await.is_err() {
                        return;
                    }
                }
                received = live.recv() => match received {
                    Ok(event) if event.sequence <= after => {}
                    Ok(event) => {
                        after = event.sequence;
                        if monitors {
                            if event.event_type == "request.created" && event.actor_id == "system:release-monitor"
                                && let Some(bytes) = frame(&event) && sender.send(bytes).await.is_err() { return; }
                        } else if live_only {
                            if sender.send(Bytes::from_static(b"data: changed\n\n")).await.is_err(){return;}
                        } else if let Some(bytes) = frame(&event) && sender.send(bytes).await.is_err() {
                            return;
                        }
                    }
                    // This subscriber fell behind: catch up from the store.
                    Err(RecvError::Lagged(_)) if live_only => {
                        if sender.send(Bytes::from_static(b"data: changed\n\n")).await.is_err(){return;}
                    }
                    Err(RecvError::Lagged(_)) => {
                        if !replay(&state, &sender, &mut after).await {
                            return;
                        }
                    }
                    Err(RecvError::Closed) => return,
                },
            }
        }
    });
    let body = Body::from_stream(futures::stream::poll_fn(move |context| receiver.poll_recv(context).map(|bytes| bytes.map(Ok::<_, Infallible>))));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
