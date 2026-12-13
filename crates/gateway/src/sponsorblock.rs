//! SponsorBlock segment lookup (privacy-preserving hash-prefix API) and the
//! pure skip decision used by the playback poller.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::jsutil::{hex, js_number};

pub const CATEGORIES: [&str; 4] = ["sponsor", "interaction", "selfpromo", "music_offtopic"];

/// First four hex characters of sha256(videoId); the full id is never sent.
pub fn hash_prefix(video_id: &str) -> String {
    hex(&Sha256::digest(video_id.as_bytes()))[..4].to_string()
}

pub fn request_url(base: &str, video_id: &str) -> Result<Url> {
    let base = Url::parse(base).map_err(|_| anyhow!("SponsorBlock API URL is invalid."))?;
    let mut url = base
        .join(&format!("/api/skipSegments/{}", hash_prefix(video_id)))
        .map_err(|_| anyhow!("SponsorBlock API URL is invalid."))?;
    let categories = serde_json::to_string(&CATEGORIES).unwrap_or_else(|_| "[]".into());
    url.query_pairs_mut().append_pair("categories", &categories);
    Ok(url)
}

/// `[start, end]` of a segment when it is well-formed and non-empty.
pub fn segment_range(segment: &Value) -> Option<(f64, f64)> {
    let range = segment.get("segment")?.as_array()?;
    if range.len() < 2 {
        return None;
    }
    let (start, end) = (js_number(&range[0]), js_number(&range[1]));
    (start.is_finite() && end.is_finite() && end > start).then_some((start, end))
}

/// Pick this video's valid segments out of a hash-prefix response (which
/// contains other videos sharing the prefix).
pub fn select_segments(payload: &Value, video_id: &str) -> Vec<Value> {
    payload
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["videoID"] == video_id))
        .and_then(|entry| entry["segments"].as_array())
        .map(|segments| segments.iter().filter(|segment| segment_range(segment).is_some()).cloned().collect())
        .unwrap_or_default()
}

/// Decide whether playback at `current_time` sits inside a segment that has
/// not been handled yet. Returns the position to seek to. Segments that are
/// already behind the playhead are marked handled so seeking back into one
/// (deliberately) does not skip again.
pub fn next_skip(segments: &[Value], skipped: &mut HashSet<usize>, current_time: f64) -> Option<f64> {
    for (index, segment) in segments.iter().enumerate() {
        if skipped.contains(&index) {
            continue;
        }
        let Some((start, end)) = segment_range(segment) else { continue };
        if current_time > end + 1.0 {
            skipped.insert(index);
        } else if current_time >= start && current_time < end {
            skipped.insert(index);
            return Some(end);
        }
    }
    None
}

/// The next segment is only marked handled by next_skip once the player
/// actually reaches it. A pause, speed change or seek can invalidate the timer.
pub fn upcoming_skip(segments: &[Value], skipped: &HashSet<usize>, current_time: f64, horizon: f64) -> Option<f64> {
    segments
        .iter()
        .enumerate()
        .filter(|(index, _)| !skipped.contains(index))
        .filter_map(|(_, item)| segment_range(item).map(|range| range.0))
        .filter(|start| *start > current_time && *start <= current_time + horizon)
        .min_by(f64::total_cmp)
}

#[derive(Clone)]
pub struct SponsorBlock {
    http: reqwest::Client,
    base: String,
}

impl SponsorBlock {
    pub fn new(http: reqwest::Client, base: String) -> Self {
        Self { http, base }
    }

    pub async fn fetch(&self, video_id: &str) -> Result<Vec<Value>> {
        let url = request_url(&self.base, video_id)?;
        let response = self
            .http
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|error| anyhow!("SponsorBlock request failed: {}", error.without_url()))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        if !response.status().is_success() {
            bail!("SponsorBlock request failed with HTTP {}.", response.status().as_u16());
        }
        let payload: Value =
            response.json().await.map_err(|_| anyhow!("SponsorBlock returned an invalid response."))?;
        Ok(select_segments(&payload, video_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upcoming_timer_is_only_a_hint() {
        let segments = [json!({"segment":[12,15]}), json!({"segment":[10,11]})];
        let mut skipped = HashSet::new();
        assert_eq!(upcoming_skip(&segments, &skipped, 9.0, 4.0), Some(10.));
        assert_eq!(upcoming_skip(&segments, &skipped, 9.5, 1.0), Some(10.));
        assert_eq!(next_skip(&segments, &mut skipped, 10.1), Some(11.));
        assert_eq!(upcoming_skip(&segments, &skipped, 9., 4.), Some(12.));
    }

    #[test]
    fn hash_prefix_and_url() {
        let prefix = hash_prefix("dQw4w9WgXcQ");
        assert_eq!(prefix.len(), 4);
        assert!(prefix.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        // Known vector: sha256("abc") = ba7816bf...
        assert_eq!(hash_prefix("abc"), "ba78");
        let url = request_url("https://sponsor.ajay.app/ignored/path", "dQw4w9WgXcQ").unwrap();
        assert_eq!(url.path(), format!("/api/skipSegments/{prefix}"));
        assert!(!url.as_str().contains("dQw4w9WgXcQ"));
        let (key, value) = url.query_pairs().next().unwrap();
        assert_eq!(key, "categories");
        assert_eq!(value, r#"["sponsor","interaction","selfpromo","music_offtopic"]"#);
    }

    #[test]
    fn selects_only_valid_segments_of_the_requested_video() {
        let payload = json!([
            { "videoID": "otherVideo11", "segments": [{ "segment": [1, 2] }] },
            { "videoID": "dQw4w9WgXcQ", "segments": [
                { "segment": [10.5, 20.0], "category": "sponsor" },
                { "segment": [30, 30] },
                { "segment": [50, 40] },
                { "segment": ["60", "70"] },
                { "segment": [1] },
                { "segment": "bad" },
                { "category": "sponsor" }
            ] }
        ]);
        let segments = select_segments(&payload, "dQw4w9WgXcQ");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0]["category"], json!("sponsor"));
        assert_eq!(segment_range(&segments[1]), Some((60.0, 70.0)));
        assert!(select_segments(&payload, "missing").is_empty());
        assert!(select_segments(&json!({ "error": "x" }), "dQw4w9WgXcQ").is_empty());
    }

    #[test]
    fn skip_decisions() {
        let segments = vec![json!({ "segment": [10, 20] }), json!({ "segment": [40, 50] }), json!({ "segment": "bad" })];
        let mut skipped = HashSet::new();
        assert_eq!(next_skip(&segments, &mut skipped, 5.0), None);
        assert_eq!(next_skip(&segments, &mut skipped, 10.0), Some(20.0));
        // Seeking back into a handled segment plays it.
        assert_eq!(next_skip(&segments, &mut skipped, 12.0), None);
        // Jumping past a segment marks it handled without seeking.
        assert_eq!(next_skip(&segments, &mut skipped, 55.0), None);
        assert!(skipped.contains(&1));
        assert_eq!(next_skip(&segments, &mut skipped, 45.0), None);
        // The end boundary is exclusive.
        let mut fresh = HashSet::new();
        assert_eq!(next_skip(&segments, &mut fresh, 20.0), None);
        assert_eq!(next_skip(&segments, &mut fresh, 20.5), None);
        assert!(!fresh.contains(&0));
    }

    #[tokio::test]
    async fn fetches_from_a_local_server() {
        use axum::extract::Path;
        use axum::routing::get;
        let prefix = hash_prefix("dQw4w9WgXcQ");
        let expected = prefix.clone();
        let router = axum::Router::new().route(
            "/api/skipSegments/{prefix}",
            get(move |Path(requested): Path<String>| {
                let expected = expected.clone();
                async move {
                    if requested == expected {
                        axum::Json(json!([{ "videoID": "dQw4w9WgXcQ", "segments": [{ "segment": [1, 5] }] }]))
                            .into_response()
                    } else if requested == "5000" {
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    } else {
                        axum::http::StatusCode::NOT_FOUND.into_response()
                    }
                }
            }),
        );
        use axum::response::IntoResponse;
        let base = crate::testutil::serve(router).await;
        let client = SponsorBlock::new(reqwest::Client::new(), base);
        assert_eq!(client.fetch("dQw4w9WgXcQ").await.unwrap().len(), 1);
        assert!(client.fetch("abcdefghijk").await.unwrap().is_empty());
        let _ = prefix;
    }
}
