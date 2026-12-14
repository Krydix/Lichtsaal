//! Shared, bounded resume points for unfinished YouTube videos.
//! The state file preserves this map even when no YouTube account is connected.
use super::Runtime;
use crate::state::AppState;
use serde_json::{Value, json};

const KEY: &str = "youtubeProgress";
const LIMIT: usize = 500;

pub(super) fn start(app: &AppState, video: &Value) -> f64 {
    let duration = video["duration"].as_f64().unwrap_or_default();
    let saved = || {
        let id = video["id"].as_str()?;
        app.extra.get(KEY)?.get(id)?.get(0)?.as_f64()
    };
    video["startSeconds"].as_f64().or_else(saved).filter(|s| *s > 0. && (duration <= 0. || *s < duration)).unwrap_or_default()
}

fn record(app: &mut AppState, id: &str, position: f64, duration: f64) -> bool {
    if duration <= 0. || !duration.is_finite() || !position.is_finite() {
        return false;
    }
    let finished = position >= duration * 0.95 || duration - position <= 10.;
    let progress = app.extra.entry(KEY).or_insert_with(|| json!({}));
    if !progress.is_object() {
        *progress = json!({});
    }
    let map = progress.as_object_mut().unwrap();
    if finished || position < 20. {
        return map.shift_remove(id).is_some();
    }
    let point = json!([position.floor(), duration]);
    if map.get(id) == Some(&point) {
        return false;
    }
    map.shift_remove(id);
    map.insert(id.to_owned(), point);
    while map.len() > LIMIT {
        let oldest = map.keys().next().unwrap().clone();
        map.shift_remove(&oldest);
    }
    true
}

impl Runtime {
    // Update memory as we play. Checkpoint about every 15 seconds, on pause and on completion.
    pub(super) fn record_progress(&mut self, now: u64) -> bool {
        let Some(video) = self.app.now_playing.as_ref().filter(|v| v["source"] == "youtube") else { return false };
        let Some(id) = video["id"].as_str().map(str::to_owned) else { return false };
        let p = &self.app.playback;
        if !self.youtube_started || p.buffering || !self.had_active_player || self.switching {
            return false;
        }
        let (position, duration, paused) = (p.current_time, p.duration, p.paused);
        if !record(&mut self.app, &id, position, duration) {
            return false;
        }
        if paused || now.saturating_sub(self.progress_saved_at) >= 15_000 || self.app.extra[KEY].get(&id).is_none() {
            self.progress_saved_at = now;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unfinished_videos_resume_and_link_times_take_precedence() {
        let mut app = AppState::default();
        let video = json!({"id":"abcdefghijk","duration":600});
        let id = "abcdefghijk";
        assert!(!record(&mut app, id, 8., 600.));
        assert!(record(&mut app, id, 126.6, 600.));
        let mut app = AppState::default().merge(app.to_file_value());
        assert_eq!(start(&app, &video), 126.);
        assert_eq!(start(&app, &json!({"id":id,"startSeconds":42})), 42.);
        assert_eq!(start(&app, &json!({"id":id,"startSeconds":0})), 0.);
        assert_eq!(start(&app, &json!({"id":id,"duration":60})), 0.);
        assert!(record(&mut app, id, 575., 600.));
        assert_eq!(start(&app, &video), 0.);
    }
}
