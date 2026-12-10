//! Live state push: a broadcast hub and the `/api/events` WebSocket.

use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Largest inbound frame accepted from a client (they never need to send).
pub const MAX_INBOUND_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct Events {
    sender: broadcast::Sender<String>,
}

impl Default for Events {
    fn default() -> Self {
        Self::new()
    }
}

impl Events {
    pub fn new() -> Self {
        Self { sender: broadcast::channel(256).0 }
    }

    pub fn message(kind: &str, payload: &Value) -> String {
        json!({ "type": kind, "payload": payload }).to_string()
    }

    /// Send `{ type, payload }` to every connected client.
    pub fn broadcast(&self, kind: &str, payload: &Value) {
        // No receivers is fine.
        let _ = self.sender.send(Self::message(kind, payload));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.sender.subscribe()
    }
}

/// Serve one client: an initial `state` message, then every broadcast.
/// `snapshot` is called for the initial message and again if this client
/// fell so far behind that broadcasts were dropped.
pub async fn serve_socket<F>(mut socket: WebSocket, mut receiver: broadcast::Receiver<String>, snapshot: F)
where
    F: Fn() -> Value + Send,
{
    if socket.send(Message::Text(Events::message("state", &snapshot()).into())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            outbound = receiver.recv() => {
                let text = match outbound {
                    Ok(text) => text,
                    Err(broadcast::error::RecvError::Lagged(_)) => Events::message("state", &snapshot()),
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            inbound = socket.recv() => {
                match inbound {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn broadcast_reaches_subscribers_in_the_wire_format() {
        let events = Events::new();
        events.broadcast("state", &json!({ "ignored": true }));
        let mut receiver = events.subscribe();
        events.broadcast("playback", &json!({ "paused": true }));
        let message: Value = serde_json::from_str(&receiver.recv().await.unwrap()).unwrap();
        assert_eq!(message, json!({ "type": "playback", "payload": { "paused": true } }));
    }
}
