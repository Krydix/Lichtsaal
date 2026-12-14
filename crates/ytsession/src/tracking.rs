//! Watch-history relay: playback stats pings built from the player response's
//! tracking URLs, plus the `yt-dlp --mark-watched` fallback.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use url::Url;

use crate::cookies::create_netscape_cookie_file;
use crate::innertube::{YOUTUBE_HOME_URL, YOUTUBE_WATCH_URL};
use crate::js::{at, number_to_json, to_js_number, truthy};
use crate::normalize::is_valid_video_id;

/// A validated watch event (`normalizeWatchEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct WatchEvent {
    pub event_type: String,
    pub video_id: String,
    pub current_time: f64,
    pub duration: f64,
    pub watched_seconds: f64,
    pub playback_rate: f64,
    pub paused: bool,
    pub buffering: bool,
    pub occurred_at: i64,
}

impl WatchEvent {
    pub fn from_body(body: &Value, now_ms: i64) -> Result<Self> {
        let video_id = body
            .get("videoId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !is_valid_video_id(video_id) {
            bail!("A valid YouTube video id is required.");
        }
        let number =
            |key: &str, default: f64| at(body, &[key]).map(to_js_number).unwrap_or(default);
        Ok(Self {
            event_type: body
                .get("eventType")
                .and_then(Value::as_str)
                .unwrap_or("progress")
                .to_owned(),
            video_id: video_id.to_owned(),
            current_time: number("currentTime", 0.0),
            duration: number("duration", 0.0),
            watched_seconds: number("watchedSeconds", 0.0),
            playback_rate: number("playbackRate", 1.0),
            paused: body.get("paused").is_some_and(truthy),
            buffering: body.get("buffering").is_some_and(truthy),
            occurred_at: now_ms,
        })
    }

    /// The record appended to `watchEvents` in the session file.
    pub fn to_record(&self, delivered_count: usize, delivered_at: i64) -> Value {
        json!({
            "eventType": self.event_type,
            "videoId": self.video_id,
            "currentTime": number_to_json(self.current_time),
            "duration": number_to_json(self.duration),
            "watchedSeconds": number_to_json(self.watched_seconds),
            "playbackRate": number_to_json(self.playback_rate),
            "paused": self.paused,
            "buffering": self.buffering,
            "occurredAt": self.occurred_at,
            "deliveredCount": delivered_count,
            "deliveredAt": delivered_at,
        })
    }

    /// `event.duration` when usable, else `null`.
    pub fn known_duration(&self) -> Option<f64> {
        (self.duration.is_finite() && self.duration > 0.0).then_some(self.duration)
    }
}

/// Per-video tracking session (`watchTrackingCache` entries).
#[derive(Debug, Clone)]
pub struct TrackingState {
    pub fetched_at: i64,
    pub cpn: String,
    pub session_started_at: i64,
    pub playback: Option<Url>,
    pub watchtime: Option<Url>,
    pub ptracking: Option<Url>,
    pub atr: Option<Url>,
    pub last_current_time: f64,
    pub history_marked: bool,
    pub history_mark_attempted_at: i64,
}

fn normalize_tracking_url(raw: Option<&Value>) -> Option<Url> {
    let raw = raw?.as_str().filter(|raw| !raw.is_empty())?;
    Url::parse(YOUTUBE_HOME_URL).ok()?.join(raw).ok()
}

impl TrackingState {
    pub fn from_player_response(player_response: &Value, now_ms: i64) -> Self {
        let tracking_url = |key: &str| {
            normalize_tracking_url(at(player_response, &["playbackTracking", key, "baseUrl"]))
        };
        let cpn_bytes: [u8; 12] = rand::random();
        Self {
            fetched_at: now_ms,
            cpn: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cpn_bytes),
            session_started_at: now_ms,
            playback: tracking_url("videostatsPlaybackUrl"),
            watchtime: tracking_url("videostatsWatchtimeUrl"),
            ptracking: tracking_url("ptrackingUrl"),
            atr: tracking_url("atrUrl"),
            last_current_time: 0.0,
            history_marked: false,
            history_mark_attempted_at: 0,
        }
    }

    /// The stats URLs to ping for `event`, in dispatch order (`forwardWatchEventToYouTube`).
    pub fn build_requests(&self, event: &WatchEvent, now_ms: i64) -> Vec<Url> {
        let duration = event.known_duration();
        let current_time = clamp_time(event.current_time, duration);
        let previous_time = clamp_time(self.last_current_time, duration);
        let runtime = ((now_ms - self.session_started_at) as f64 / 1000.0).max(0.0);
        let state = match event.event_type.as_str() {
            "pause" => "paused",
            "ended" => "ended",
            _ => "playing",
        };

        let mut common: Vec<(&str, String)> = vec![
            ("cmt", fixed3(current_time)),
            ("rt", fixed3(runtime)),
            ("rtn", format!("{:.0}", (runtime + 10.0).ceil())),
            ("cpn", self.cpn.clone()),
        ];
        if let Some(duration) = duration {
            common.push(("len", fixed3(duration)));
        }
        common.push(("lact", "0".to_owned()));

        let is_start = event.event_type == "start";
        let mut requests = Vec::new();
        if matches!(
            event.event_type.as_str(),
            "start" | "progress" | "pause" | "resume" | "ended"
        ) {
            if is_start {
                requests.push(set_tracking_params(self.playback.as_ref(), &common));
            }
            let mut watchtime = common.clone();
            watchtime.push(("st", fixed3(previous_time.min(current_time))));
            watchtime.push(("et", fixed3(previous_time.max(current_time))));
            watchtime.push((
                "final",
                if event.event_type == "ended" {
                    "1"
                } else {
                    "0"
                }
                .to_owned(),
            ));
            watchtime.push(("state", state.to_owned()));
            requests.push(set_tracking_params(self.watchtime.as_ref(), &watchtime));
        }
        if is_start {
            requests.push(set_tracking_params(self.ptracking.as_ref(), &common));
            requests.push(set_tracking_params(self.atr.as_ref(), &common));
        }
        requests.into_iter().flatten().collect()
    }

    /// Whether the yt-dlp history fallback should run now (`maybeMarkVideoWatched` guards).
    pub fn should_mark_watched(&self, event: &WatchEvent, now_ms: i64, retry_ms: i64) -> bool {
        let duration = event.known_duration();
        let current_time = clamp_time(event.current_time, duration);
        let threshold = match duration {
            Some(duration) => (duration - 1.0).clamp(0.0, 30.0),
            None => 30.0,
        };
        !self.history_marked
            && current_time >= threshold
            && now_ms - self.history_mark_attempted_at >= retry_ms
    }
}

fn fixed3(value: f64) -> String {
    format!("{value:.3}")
}

pub fn clamp_time(value: f64, duration: Option<f64>) -> f64 {
    if !value.is_finite() || value < 0.0 {
        return 0.0;
    }
    match duration {
        Some(duration) if duration.is_finite() && duration >= 0.0 => value.min(duration),
        _ => value,
    }
}

/// `URLSearchParams.set` for each parameter: replace the first occurrence, drop later ones, else append.
fn set_tracking_params(target: Option<&Url>, params: &[(&str, String)]) -> Option<Url> {
    let mut url = target?.clone();
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    for (key, value) in params {
        match pairs.iter().position(|(existing, _)| existing == key) {
            Some(first) => {
                pairs[first].1 = value.clone();
                let mut index = 0;
                pairs.retain(|(existing, _)| {
                    let keep = index <= first || existing != key;
                    index += 1;
                    keep
                });
            }
            None => pairs.push(((*key).to_owned(), value.clone())),
        }
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
    Some(url)
}

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn create() -> Result<Self> {
        let suffix: [u8; 6] = rand::random();
        let suffix: String = suffix.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = std::env::temp_dir().join(format!("lichtsaal-ytdlp-{suffix}"));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(false).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        // The directory holds the plaintext cookie file; always remove it.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `markVideoWatchedWithYtDlp`: runs the external `yt-dlp` with a short-lived cookie file.
pub async fn mark_video_watched_with_yt_dlp(
    yt_dlp_bin: &str,
    timeout_ms: u64,
    cookie_header: &str,
    video_id: &str,
) -> Result<()> {
    let cookie_file_contents = create_netscape_cookie_file(cookie_header)?;
    let directory = TemporaryDirectory::create()?;
    let cookie_file = directory.0.join("cookies.txt");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::io::Write::write_all(
            &mut options.open(&cookie_file)?,
            cookie_file_contents.as_bytes(),
        )?;
    }

    let mut command = crate::media_command(yt_dlp_bin);
    command
        .args([
            "--ignore-config",
            "--no-warnings",
            "--simulate",
            "--mark-watched",
            "--cookies",
        ])
        .arg(&cookie_file)
        .arg("--no-playlist")
        .arg(format!("{YOUTUBE_WATCH_URL}?v={video_id}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_millis(timeout_ms), command.output())
        .await
        .map_err(|_| anyhow!("yt-dlp timed out after {timeout_ms} ms."))?
        .map_err(|error| anyhow!("Unable to run {yt_dlp_bin}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let summary: String = stderr.trim().chars().take(400).collect();
        bail!("yt-dlp exited with {}: {summary}", output.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> TrackingState {
        let player = json!({"playbackTracking": {
            "videostatsPlaybackUrl": {"baseUrl": "https://s.youtube.com/api/stats/playback?docid=dQw4w9WgXcQ&cpn=OLD&ei=x"},
            "videostatsWatchtimeUrl": {"baseUrl": "https://s.youtube.com/api/stats/watchtime?docid=dQw4w9WgXcQ&state=a&state=b"},
            "ptrackingUrl": {"baseUrl": "/ptracking?ei=1"},
            "atrUrl": {"baseUrl": ""}
        }});
        let mut state = TrackingState::from_player_response(&player, 1_000);
        state.cpn = "CPNCPNCPNCPNCPN1".to_owned();
        state
    }

    fn event(event_type: &str, current_time: f64, duration: f64) -> WatchEvent {
        let body = json!({"eventType": event_type, "videoId": "dQw4w9WgXcQ", "currentTime": current_time, "duration": duration});
        WatchEvent::from_body(&body, 5_000).unwrap()
    }

    #[test]
    fn tracking_urls_are_resolved_against_youtube() {
        let state = state();
        assert_eq!(state.cpn.len(), 16);
        assert_eq!(
            state.ptracking.as_ref().unwrap().as_str(),
            "https://www.youtube.com/ptracking?ei=1"
        );
        assert!(state.atr.is_none());
        assert_eq!(
            TrackingState::from_player_response(&json!({}), 0).cpn.len(),
            16
        );
    }

    #[test]
    fn start_event_pings_playback_watchtime_and_ptracking() {
        let urls = state().build_requests(&event("start", 0.0, 100.0), 3_500);
        let urls: Vec<&str> = urls.iter().map(Url::as_str).collect();
        assert_eq!(
            urls,
            [
                "https://s.youtube.com/api/stats/playback?docid=dQw4w9WgXcQ&cpn=CPNCPNCPNCPNCPN1&ei=x&cmt=0.000&rt=2.500&rtn=13&len=100.000&lact=0",
                "https://s.youtube.com/api/stats/watchtime?docid=dQw4w9WgXcQ&state=playing&cmt=0.000&rt=2.500&rtn=13&cpn=CPNCPNCPNCPNCPN1&len=100.000&lact=0&st=0.000&et=0.000&final=0",
                "https://www.youtube.com/ptracking?ei=1&cmt=0.000&rt=2.500&rtn=13&cpn=CPNCPNCPNCPNCPN1&len=100.000&lact=0",
            ]
        );
    }

    #[test]
    fn progress_and_ended_events_report_the_watched_segment() {
        let mut state = state();
        state.last_current_time = 12.5;
        let urls = state.build_requests(&event("ended", 250.0, 100.0), 1_000);
        assert_eq!(urls.len(), 1);
        let query = urls[0].query().unwrap();
        assert!(query.contains("st=12.500&et=100.000&final=1"));
        assert!(query.contains("state=ended"));
        assert!(query.contains("cmt=100.000"));

        let unknown_duration = state.build_requests(&event("pause", 20.0, 0.0), 1_000);
        let query = unknown_duration[0].query().unwrap();
        assert!(!query.contains("len="));
        assert!(query.contains("state=paused"));
        assert!(
            state
                .build_requests(&event("seek", 20.0, 0.0), 1_000)
                .is_empty()
        );
    }

    #[test]
    fn history_fallback_respects_threshold_and_retry_window() {
        let mut state = state();
        assert!(!state.should_mark_watched(&event("progress", 29.0, 100.0), 10_000_000, 300_000));
        assert!(state.should_mark_watched(&event("progress", 30.0, 100.0), 10_000_000, 300_000));
        assert!(state.should_mark_watched(&event("progress", 9.0, 10.0), 10_000_000, 300_000));
        assert!(!state.should_mark_watched(&event("progress", 29.0, 0.0), 10_000_000, 300_000));
        state.history_mark_attempted_at = 9_900_000;
        assert!(!state.should_mark_watched(&event("progress", 60.0, 100.0), 10_000_000, 300_000));
        state.history_mark_attempted_at = 0;
        state.history_marked = true;
        assert!(!state.should_mark_watched(&event("progress", 60.0, 100.0), 10_000_000, 300_000));
    }

    #[test]
    fn watch_events_are_validated_and_coerced() {
        let error = WatchEvent::from_body(&json!({"videoId": "nope"}), 0).unwrap_err();
        assert_eq!(error.to_string(), "A valid YouTube video id is required.");

        let event = WatchEvent::from_body(
            &json!({"videoId": "dQw4w9WgXcQ", "currentTime": "12.5", "duration": "x", "paused": 1}),
            7,
        )
        .unwrap();
        assert_eq!(event.event_type, "progress");
        assert_eq!(event.current_time, 12.5);
        assert!(event.duration.is_nan());
        assert_eq!(event.playback_rate, 1.0);
        assert!(event.paused);
        assert_eq!(
            event.to_record(2, 9),
            json!({
                "eventType": "progress", "videoId": "dQw4w9WgXcQ", "currentTime": 12.5, "duration": null,
                "watchedSeconds": 0, "playbackRate": 1, "paused": true, "buffering": false, "occurredAt": 7,
                "deliveredCount": 2, "deliveredAt": 9
            })
        );
    }

    #[test]
    fn clamp_time_handles_bad_input() {
        assert_eq!(clamp_time(f64::NAN, None), 0.0);
        assert_eq!(clamp_time(-1.0, Some(10.0)), 0.0);
        assert_eq!(clamp_time(11.0, Some(10.0)), 10.0);
        assert_eq!(clamp_time(11.0, None), 11.0);
    }

    #[tokio::test]
    async fn yt_dlp_failures_are_reported_without_running_anything_real() {
        let missing = mark_video_watched_with_yt_dlp(
            "/nonexistent/yt-dlp-binary",
            1_000,
            "SID=abc",
            "dQw4w9WgXcQ",
        )
        .await;
        assert!(
            missing
                .unwrap_err()
                .to_string()
                .starts_with("Unable to run")
        );
        let unusable =
            mark_video_watched_with_yt_dlp("/nonexistent/yt-dlp-binary", 1_000, "=", "dQw4w9WgXcQ")
                .await;
        assert_eq!(
            unusable.unwrap_err().to_string(),
            "The YouTube session contains no usable cookies."
        );
    }
}
