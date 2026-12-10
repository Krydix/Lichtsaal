//! Watch-history reporting state machine. Decides which YouTube watch
//! events (start / pause / resume / progress / ended) to send to the
//! session connector as playback is observed.

use serde_json::{Value, json};

use crate::jsutil::{is_video_id, num};
use crate::state::Playback;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tracking {
    pub video_id: Option<String>,
    pub started: bool,
    pub ended: bool,
    pub last_paused: bool,
    pub last_sent_at: u64,
    pub last_sent_time: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchEvent {
    pub kind: &'static str,
    /// Report the event as paused regardless of the live playback flag.
    pub force_paused: bool,
}

impl WatchEvent {
    fn live(kind: &'static str) -> Self {
        Self { kind, force_paused: false }
    }
}

impl Tracking {
    pub fn for_video(video_id: &str) -> Self {
        Self { video_id: Some(video_id.to_string()), last_paused: true, ..Self::default() }
    }

    /// Advance the state machine with the latest observation.
    pub fn sync(
        &mut self,
        now_ms: u64,
        video_id: &str,
        current_time: f64,
        duration: f64,
        paused: bool,
        player_active: bool,
    ) -> Vec<WatchEvent> {
        if self.video_id.as_deref() != Some(video_id) {
            *self = Self::for_video(video_id);
        }
        let mut events = Vec::new();
        if !self.started && player_active {
            self.started = true;
            self.last_paused = paused;
            self.last_sent_at = now_ms;
            self.last_sent_time = current_time;
            events.push(WatchEvent::live("start"));
            return events;
        }
        if !self.started || self.ended {
            return events;
        }
        if !player_active {
            let completed = duration > 0.0 && current_time >= (duration - 3.0).max(duration * 0.9);
            if completed {
                self.ended = true;
                events.push(WatchEvent { kind: "ended", force_paused: true });
            } else if !self.last_paused {
                self.last_paused = true;
                events.push(WatchEvent { kind: "pause", force_paused: true });
            }
            return events;
        }
        if paused != self.last_paused {
            self.last_paused = paused;
            events.push(WatchEvent::live(if paused { "pause" } else { "resume" }));
        }
        if !paused
            && (now_ms.saturating_sub(self.last_sent_at) >= 15_000 || (current_time - self.last_sent_time).abs() >= 30.0)
        {
            self.last_sent_at = now_ms;
            self.last_sent_time = current_time;
            events.push(WatchEvent::live("progress"));
        }
        events
    }
}

/// The body posted to the connector's `/api/ytsync/watch`.
pub fn watch_payload(event: WatchEvent, video_id: &str, playback: &Playback, fallback_duration: f64) -> Option<Value> {
    if !is_video_id(video_id) {
        return None;
    }
    let current_time = if playback.current_time.is_finite() { playback.current_time.max(0.0) } else { 0.0 };
    let duration = if playback.duration != 0.0 && playback.duration.is_finite() { playback.duration } else { fallback_duration };
    let duration = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
    Some(json!({
        "eventType": event.kind,
        "videoId": video_id,
        "currentTime": num(current_time),
        "duration": num(duration),
        "watchedSeconds": num(current_time),
        "playbackRate": 1,
        "paused": event.force_paused || playback.paused,
        "buffering": playback.buffering,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    fn kinds(events: Vec<WatchEvent>) -> Vec<&'static str> {
        events.into_iter().map(|event| event.kind).collect()
    }

    #[test]
    fn full_watch_lifecycle() {
        let mut tracking = Tracking::default();
        // Nothing until the player is actually active.
        assert!(tracking.sync(1_000, ID, 0.0, 100.0, false, false).is_empty());
        assert_eq!(kinds(tracking.sync(2_000, ID, 0.0, 100.0, false, true)), ["start"]);
        assert!(tracking.sync(3_000, ID, 1.0, 100.0, false, true).is_empty());
        assert_eq!(kinds(tracking.sync(4_000, ID, 2.0, 100.0, true, true)), ["pause"]);
        assert!(tracking.sync(30_000, ID, 2.0, 100.0, true, true).is_empty());
        assert_eq!(kinds(tracking.sync(31_000, ID, 2.0, 100.0, false, true)), ["resume", "progress"]);
        assert!(tracking.sync(32_000, ID, 3.0, 100.0, false, true).is_empty());
        // A seek of 30s or more reports progress immediately.
        assert_eq!(kinds(tracking.sync(33_000, ID, 40.0, 100.0, false, true)), ["progress"]);
        // 15 seconds of wall clock reports progress.
        assert_eq!(kinds(tracking.sync(48_000, ID, 55.0, 100.0, false, true)), ["progress"]);
        // Player stops near the end: ended, exactly once.
        let ended = tracking.sync(49_000, ID, 98.0, 100.0, false, false);
        assert_eq!(ended, [WatchEvent { kind: "ended", force_paused: true }]);
        assert!(tracking.sync(50_000, ID, 98.0, 100.0, false, false).is_empty());
        assert!(tracking.sync(51_000, ID, 98.0, 100.0, false, true).is_empty());
    }

    #[test]
    fn stopping_midway_is_a_pause_and_a_new_video_resets() {
        let mut tracking = Tracking::for_video(ID);
        assert_eq!(kinds(tracking.sync(0, ID, 0.0, 100.0, false, true)), ["start"]);
        assert_eq!(tracking.sync(1_000, ID, 50.0, 100.0, false, false), [WatchEvent { kind: "pause", force_paused: true }]);
        assert!(tracking.sync(2_000, ID, 50.0, 100.0, false, false).is_empty());
        assert_eq!(kinds(tracking.sync(3_000, "abcdefghijk", 0.0, 10.0, false, true)), ["start"]);
        assert_eq!(tracking.video_id.as_deref(), Some("abcdefghijk"));
    }

    #[test]
    fn payload_shape() {
        let playback = Playback { paused: false, buffering: false, current_time: 12.5, duration: 0.0, volume: 50.0, error: None };
        let payload = watch_payload(WatchEvent { kind: "ended", force_paused: true }, ID, &playback, 200.0).unwrap();
        assert_eq!(
            payload,
            json!({
                "eventType": "ended", "videoId": ID, "currentTime": 12.5, "duration": 200, "watchedSeconds": 12.5,
                "playbackRate": 1, "paused": true, "buffering": false
            })
        );
        assert!(watch_payload(WatchEvent::live("start"), "not-an-id", &playback, 0.0).is_none());
    }
}
