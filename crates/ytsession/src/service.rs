//! The connector's behavior: session lifecycle, personalized pages and the
//! watch-history relay. HTTP framing lives in `routes.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::browser::BrowserAuth;
use crate::config::Settings;
use crate::cookies::{extract_cookie_names, parse_cookie_input};
use crate::innertube::{YOUTUBE_HOME_URL, YouTubeClient, watch_url};
use crate::js::{at, now_ms, to_js_string};
use crate::normalize::{
    InnertubeConfig, build_watch_context, extract_initial_data, extract_initial_player_response,
    extract_innertube_config, find_continuation_items, find_rich_grid_contents, is_valid_video_id,
    normalize_comments_payload, normalize_home_contents, parse_watch_page,
};
use crate::session_store::{SessionStore, StoredState, new_session};
use crate::tracking::{TrackingState, WatchEvent, mark_video_watched_with_yt_dlp};

const NO_SESSION: &str = "No YouTube session connected.";

const WATCH_CONFIG_TTL_MS: i64 = 30 * 60 * 1000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) struct Service {
    pub settings: Settings,
    store: SessionStore,
    state: Mutex<StoredState>,
    tracking: Mutex<HashMap<String, Arc<tokio::sync::Mutex<TrackingState>>>>,
    home_config: Mutex<Option<InnertubeConfig>>,
    /// What a watch page says about YouTube's own API, for the session it was read with.
    watch_config: Mutex<Option<(String, i64, InnertubeConfig)>>,
    youtube: YouTubeClient,
    browser: BrowserAuth,
}

impl Service {
    pub async fn new(settings: Settings) -> Result<Self> {
        let store = SessionStore::open(
            settings.session_file.clone(),
            &settings.data_dir,
            settings.encryption_key.clone(),
        )
        .await?;
        let state = store.load().await;
        Ok(Self {
            youtube: YouTubeClient::new(&settings.accept_language)?,
            browser: BrowserAuth::new(&settings)?,
            store,
            state: Mutex::new(state),
            tracking: Mutex::default(),
            home_config: Mutex::default(),
            watch_config: Mutex::default(),
            settings,
        })
    }

    pub(crate) fn cookie_header(&self) -> Option<String> {
        lock(&self.state).cookie_header().map(str::to_owned)
    }

    fn source(&self) -> &'static str {
        if lock(&self.state).session.is_some() {
            "youtube-auth"
        } else {
            "youtube"
        }
    }

    async fn persist(&self) -> Result<()> {
        self.store.persist(|| lock(&self.state).clone()).await
    }

    /// `GET /health`.
    pub fn health(&self) -> Value {
        let state = lock(&self.state);
        json!({ "ok": true, "connected": state.session.is_some(), "queuedWatchEvents": state.watch_events.len() })
    }

    /// `getSessionInfo`: never contains cookie values, only names.
    pub fn session_info(&self) -> Value {
        let state = lock(&self.state);
        let Some(session) = &state.session else {
            return json!({
                "connected": false,
                "label": null,
                "updatedAt": null,
                "cookieNames": [],
                "capabilities": { "personalizedHome": false, "watchFeedbackRelay": false },
            });
        };
        let mut info = json!({ "connected": true });
        for key in ["label", "updatedAt", "cookieNames"] {
            if let Some(value) = session.get(key) {
                info[key] = value.clone();
            }
        }
        info["capabilities"] = json!({ "personalizedHome": true, "watchFeedbackRelay": true });
        info
    }

    /// `saveImportedSession`: validates the cookies against the Home page before storing them.
    pub async fn import_session(&self, body: &Value) -> Result<Value> {
        let raw = ["cookieHeader", "cookies", "cookiesNetscape"]
            .iter()
            .find_map(|key| at(body, &[key]));
        let cookie_header = parse_cookie_input(
            raw.and_then(Value::as_str).unwrap_or_default(),
            self.settings.max_cookie_header_length,
        )?;
        let label = body
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or("YouTube session");
        let cookie_names = extract_cookie_names(&cookie_header);

        if let Err(error) = self.fetch_home(&cookie_header, "").await {
            // Names only; cookie values must never reach the logs.
            tracing::error!(cookie_names = ?cookie_names, "Imported YouTube cookies were rejected.");
            return Err(error);
        }

        lock(&self.state).session =
            Some(new_session(label, now_ms(), &cookie_header, &cookie_names));
        lock(&self.tracking).clear();
        self.persist().await?;
        Ok(self.session_info())
    }

    /// `clearSession`.
    pub async fn clear_session(&self) -> Result<()> {
        {
            let mut state = lock(&self.state);
            state.session = None;
            state.watch_events.clear();
        }
        lock(&self.tracking).clear();
        self.persist().await
    }

    /// `GET /api/ytsync/home`.
    pub async fn home(&self, continuation: &str) -> Result<Value> {
        let cookie_header = self.cookie_header().ok_or_else(|| anyhow!(NO_SESSION))?;
        self.fetch_home(&cookie_header, continuation).await
    }

    /// `fetchYouTubeHome`.
    async fn fetch_home(&self, cookie_header: &str, continuation: &str) -> Result<Value> {
        let contents = if continuation.is_empty() {
            let html = self
                .youtube
                .fetch_page(YOUTUBE_HOME_URL.parse()?, cookie_header)
                .await?;
            *lock(&self.home_config) = Some(extract_innertube_config(&html)?);
            find_rich_grid_contents(&extract_initial_data(&html)?)
        } else {
            let config = lock(&self.home_config).clone().ok_or_else(|| {
                anyhow!("The Home continuation has expired. Refresh Home and try again.")
            })?;
            let payload = self
                .youtube
                .browse_continuation(cookie_header, &config, continuation)
                .await?;
            find_continuation_items(&payload)
        };

        let (items, next_page_token) = normalize_home_contents(&contents);
        Ok(json!({
            "items": items,
            "nextPageToken": next_page_token,
            "fetchedAt": now_ms(),
            "source": "youtube-sync",
        }))
    }

    /// `fetchYouTubeWatchContext`: works signed out too (source `youtube`).
    pub async fn watch_context(&self, video_id: Option<&str>) -> Result<Value> {
        let video_id = video_id
            .filter(|id| is_valid_video_id(id))
            .ok_or_else(|| anyhow!("A valid YouTube video id is required."))?;
        let cookie_header = self.cookie_header().unwrap_or_default();
        let html = self
            .youtube
            .fetch_page(watch_url(video_id), &cookie_header)
            .await?;
        let page = parse_watch_page(&html)?;
        let config = extract_innertube_config(&html)?;
        *lock(&self.watch_config) = Some((cookie_header.clone(), now_ms(), config.clone()));

        let fetched_comments = match &page.comments_continuation {
            Some(continuation) if !page.has_inline_comments => Some(
                self.youtube
                    .next_continuation(
                        &cookie_header,
                        video_id,
                        Some(continuation.as_str()),
                        &config,
                    )
                    .await?,
            ),
            _ => None,
        };
        let comment_payload = fetched_comments.as_ref().unwrap_or(&page.initial_data);
        Ok(build_watch_context(
            self.source(),
            video_id,
            &page.initial_data,
            comment_payload,
            page.comments_continuation.is_some(),
        ))
    }

    /// `fetchYouTubeCommentsContinuation`.
    pub async fn comments_continuation(&self, body: &Value) -> Result<Value> {
        let video_id = at(body, &["videoId"]).map(to_js_string).unwrap_or_default();
        if !is_valid_video_id(&video_id) {
            bail!("A valid YouTube video id is required.");
        }
        let continuation = body.get("continuation").and_then(Value::as_str);
        let replies = body.get("replies") == Some(&Value::Bool(true));

        let cookie_header = self.cookie_header().unwrap_or_default();
        // Further pages only need the API's address, not the whole watch page again.
        let known = lock(&self.watch_config)
            .as_ref()
            .filter(|(session, read, _)| {
                *session == cookie_header && now_ms() - read < WATCH_CONFIG_TTL_MS
            })
            .map(|(.., config)| config.clone());
        let mut payload = None;
        if let Some(config) = &known {
            payload = self
                .youtube
                .next_continuation(&cookie_header, &video_id, continuation, config)
                .await
                .ok();
        }
        let payload = match payload {
            Some(payload) => payload,
            None => {
                let html = self
                    .youtube
                    .fetch_page(watch_url(&video_id), &cookie_header)
                    .await?;
                let config = extract_innertube_config(&html)?;
                *lock(&self.watch_config) =
                    Some((cookie_header.clone(), now_ms(), config.clone()));
                self.youtube
                    .next_continuation(&cookie_header, &video_id, continuation, &config)
                    .await?
            }
        };
        let (comments, next_page_token) = normalize_comments_payload(&payload, replies);
        Ok(
            json!({ "source": self.source(), "comments": comments, "nextPageToken": next_page_token }),
        )
    }

    /// `getWatchTracking`: cached per video for the configured TTL.
    async fn watch_tracking(
        &self,
        video_id: &str,
    ) -> Result<Arc<tokio::sync::Mutex<TrackingState>>> {
        let cached = lock(&self.tracking).get(video_id).cloned();
        if let Some(cached) = &cached
            && now_ms() - cached.lock().await.fetched_at < self.settings.tracking_cache_ttl_ms
        {
            return Ok(cached.clone());
        }

        let cookie_header = self.cookie_header().ok_or_else(|| anyhow!(NO_SESSION))?;
        let mut url = watch_url(video_id);
        url.query_pairs_mut()
            .append_pair("bpctr", "9999999999")
            .append_pair("has_verified", "1");
        let html = self.youtube.fetch_page(url, &cookie_header).await?;
        let player_response = extract_initial_player_response(&html)?;

        let mut fresh = TrackingState::from_player_response(&player_response, now_ms());
        if let Some(cached) = cached {
            // Only the stats links expire. The viewing itself goes on, so a long video keeps
            // its identity, its position and its place in the watch history.
            let mut previous = cached.lock().await;
            fresh.cpn = std::mem::take(&mut previous.cpn);
            fresh.session_started_at = previous.session_started_at;
            fresh.last_current_time = previous.last_current_time;
            fresh.history_marked = previous.history_marked;
            fresh.history_mark_attempted_at = previous.history_mark_attempted_at;
            *previous = fresh;
            drop(previous);
            return Ok(cached);
        }
        let state = Arc::new(tokio::sync::Mutex::new(fresh));
        lock(&self.tracking).insert(video_id.to_owned(), state.clone());
        Ok(state)
    }

    /// `forwardWatchEventToYouTube`: returns how many deliveries succeeded.
    async fn forward_watch_event(&self, event: &WatchEvent) -> Result<usize> {
        let tracking = self.watch_tracking(&event.video_id).await?;
        // Events for one video are handled one at a time, which also de-duplicates the yt-dlp run.
        let mut tracking = tracking.lock().await;
        let requests = tracking.build_requests(event, now_ms());

        let cookie_header = self.cookie_header();
        let delivered = match &cookie_header {
            Some(cookie_header) => {
                futures::future::join_all(
                    requests
                        .into_iter()
                        .map(|url| self.youtube.dispatch_tracking(url, cookie_header)),
                )
                .await
            }
            None => Vec::new(),
        };

        let mut history_marked = false;
        if tracking.should_mark_watched(event, now_ms(), self.settings.history_mark_retry_ms) {
            tracking.history_mark_attempted_at = now_ms();
            let result = match &cookie_header {
                Some(cookie_header) => {
                    mark_video_watched_with_yt_dlp(
                        &self.settings.yt_dlp_bin,
                        self.settings.yt_dlp_timeout_ms,
                        cookie_header,
                        &event.video_id,
                    )
                    .await
                }
                None => Err(anyhow!(NO_SESSION)),
            };
            match result {
                Ok(()) => {
                    tracking.history_marked = true;
                    history_marked = true;
                }
                Err(error) => {
                    tracing::error!(video_id = %event.video_id, %error, "yt-dlp could not mark the video as watched.");
                }
            }
        }

        tracking.last_current_time =
            crate::tracking::clamp_time(event.current_time, event.known_duration());
        Ok(delivered.into_iter().filter(|delivered| *delivered).count()
            + usize::from(history_marked))
    }

    /// `POST /api/ytsync/watch`.
    pub async fn watch(&self, body: &Value) -> Result<Value> {
        let event = WatchEvent::from_body(body, now_ms())?;
        let delivered_count = self.forward_watch_event(&event).await?;

        {
            let mut state = lock(&self.state);
            state
                .watch_events
                .push(event.to_record(delivered_count, now_ms()));
            let limit = self.settings.watch_event_limit;
            if state.watch_events.len() > limit {
                let excess = state.watch_events.len() - limit;
                state.watch_events.drain(..excess);
            }
        }
        self.persist().await?;

        Ok(json!({
            "queued": false,
            "deliveredToYouTube": delivered_count > 0,
            "deliveredCount": delivered_count,
            "bestEffort": true,
        }))
    }

    /// `browserAuthStatus`.
    pub async fn browser_status(&self) -> Value {
        let (supported, ready, browser) = self.browser.status().await;
        json!({ "supported": supported, "ready": ready, "browser": browser, "account": self.session_info() })
    }

    pub async fn browser_start(&self) -> Result<()> {
        self.browser.start().await
    }

    /// `completeBrowserAuth`: import the sign-in browser's cookies, then close it.
    pub async fn browser_complete(&self) -> Result<Value> {
        let cookies = self.browser.read_cookies().await?;
        if cookies.is_empty() {
            bail!("No YouTube cookies were found. Finish signing in, then try again.");
        }
        let body = json!({ "label": "Local browser session", "cookieHeader": Value::Array(cookies).to_string() });
        let session = self.import_session(&body).await?;
        self.browser.stop().await;
        Ok(session)
    }

    pub async fn browser_cancel(&self) {
        self.browser.stop().await;
    }
}
