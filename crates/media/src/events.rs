//! Durable event envelope and the in-process bus that fans already-persisted
//! events out to live clients. Durable replay is provided by the store.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::sync::broadcast;

/// The durable envelope shared by HTTP, automation and future MCP adapters.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    #[serde(default)]
    pub sequence: i64,
    pub id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub aggregate_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub actor_id: String,
    pub occurred_at: DateTime<Utc>,
    pub payload: Box<RawValue>,
}

impl Event {
    pub fn new(
        id: String,
        event_type: &str,
        aggregate_id: &str,
        correlation_id: &str,
        actor_id: &str,
        occurred_at: DateTime<Utc>,
        payload: &impl Serialize,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            sequence: 0,
            id,
            event_type: event_type.to_string(),
            aggregate_id: aggregate_id.to_string(),
            correlation_id: correlation_id.trim().to_string(),
            actor_id: actor_id.trim().to_string(),
            occurred_at,
            payload: serde_json::value::to_raw_value(payload)?,
        })
    }
}

/// Distributes persisted events to live subscribers. Publishing never blocks
/// application work: a slow subscriber lags and replays what it missed from
/// durable storage.
#[derive(Clone)]
pub struct Bus {
    sender: broadcast::Sender<Event>,
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus {
    pub fn new() -> Self {
        Self::with_capacity(256)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.sender.subscribe()
    }

    pub fn publish(&self, event: Event) {
        // An event without a sequence was not persisted (idempotent replays).
        if event.sequence > 0 {
            let _ = self.sender.send(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(sequence: i64) -> Event {
        let mut event =
            Event::new(format!("event-{sequence}"), "request.created", "request", "", "user:1", Utc::now(), &serde_json::json!({"n": sequence}))
                .unwrap();
        event.sequence = sequence;
        event
    }

    #[tokio::test]
    async fn bus_delivers_to_every_subscriber_and_never_blocks() {
        let bus = Bus::with_capacity(2);
        bus.publish(event(1)); // no subscribers: dropped without error
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();
        bus.publish(event(2));
        assert_eq!(first.recv().await.unwrap().sequence, 2);
        assert_eq!(second.recv().await.unwrap().sequence, 2);

        for sequence in 3..10 {
            bus.publish(event(sequence));
        }
        // The slow subscriber is told it lagged instead of blocking publishers.
        assert!(matches!(first.recv().await, Err(broadcast::error::RecvError::Lagged(_))));
        drop(second);
        bus.publish(event(10));
    }

    #[test]
    fn event_json_uses_contract_field_names() {
        let encoded = serde_json::to_string(&event(7)).unwrap();
        assert!(encoded.contains("\"sequence\":7"));
        assert!(encoded.contains("\"type\":\"request.created\""));
        assert!(encoded.contains("\"aggregateId\":\"request\""));
        assert!(encoded.contains("\"actorId\":\"user:1\""));
        assert!(!encoded.contains("correlationId"));
        assert!(encoded.contains("\"payload\":{\"n\":7}"));
    }
}
