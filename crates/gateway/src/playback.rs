//! The playback engine: shared runtime state, playing videos on the
//! player, the one-second poller (queue auto-advance, SponsorBlock
//! skipping, watch-history reporting) and remote-control commands.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::browser::BrowserAuth;
use crate::config::Settings;
use crate::connector::Connector;
use crate::events::Events;
use crate::jsutil::{js_number, js_number_or_zero};
use crate::kodi::KodiPlayer;
use crate::local::SwitchPlayer;
use crate::player::{InputAction, LibraryNowPlaying, Player, image_url};
use crate::sponsorblock::{SponsorBlock, next_skip};
use crate::state::{self, AppState, PlayerChoice};
use crate::tracking::{Tracking, WatchEvent, watch_payload};
use crate::youtube::{ResolvedStream, YtDlp, normalize_video};
use crate::{GatewayConfig, LibraryKind};
use tokio_util::sync::CancellationToken;

/// The connected YouTube account's cookies for stream lookups, in the data folder.
pub(crate) const COOKIES_FILE: &str = "youtube-cookies.txt";

mod episodes;
mod progress;
mod preview;
mod segments;
pub use segments::Segments;
mod tracks;
pub use episodes::NextEpisode;

pub(crate) struct Runtime {
    pub(crate) system_audio: String,
    preview_proxy: Option<String>,
    analysis: Option<tokio::task::JoinHandle<()>>,
    pub(crate) segments: tokio::sync::watch::Sender<Segments>,
    next_cancelled: bool,
    next: tokio::sync::watch::Sender<Option<NextEpisode>>,
    /// The episode after the current one, known before the credits roll.
    following: tokio::sync::watch::Sender<Option<NextEpisode>>,
    pub(crate) loading_title: tokio::sync::watch::Sender<Option<String>>,
    pub app: AppState,
    tracking: Tracking,
    skipped_segments: HashSet<usize>,
    skip_timer: Option<tokio::task::JoinHandle<()>>,
    /// The last observation saw a video the gateway itself started (not a library item).
    had_active_player: bool,
    /// Counts every start and stop, so a slow lookup can tell it was overtaken.
    play_generation: u64,
    youtube_started: bool,
    progress_saved_at: u64,
    track_attempts: u8,
    options_revision: u64,
    cancel: CancellationToken,
    /// A video is being looked up and handed to the player. Until that is done the
    /// player still shows the previous item, which must not be taken for the new one.
    switching: bool,
    /// Set by Stop until the player is seen idle: a player that takes a moment to wind
    /// down must not count as something that ended by itself.
    stopped: bool,
    /// The connection was gone when the queue wanted to go on: try the same
    /// video again at this time, and how often that has happened.
    queue_waits: Option<(Instant, u32)>,
}

/// First pause before the queue tries again without a connection; doubles up to four minutes.
const QUEUE_RETRY: Duration = Duration::from_secs(15);

impl Runtime {
    fn set_loading_title(&self, title: Option<&str>) {
        self.loading_title.send_if_modified(|current| {
            if current.as_deref() == title {
                return false;
            }
            *current = title.map(str::to_owned);
            true
        });
    }

    fn clear_segments(&mut self) {
        if let Some(task) = self.analysis.take() {
            task.abort();
            self.segments.send_replace(Segments::default());
        }
    }

    fn supersede(&mut self, loading_title: Option<&str>) {
        self.clear_segments();
        if let Some(timer) = self.skip_timer.take() {
            timer.abort()
        }
        self.set_loading_title(loading_title);
        self.next_cancelled = false;
        self.next.send_if_modified(|item| item.take().is_some());
        self.following.send_if_modified(|item| item.take().is_some());
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.preview_proxy = None;
        self.play_generation += 1;
        self.youtube_started = false;
        self.queue_waits = None;
        self.track_attempts = 4;
        self.switching = false;
        self.app.playback.buffering = false;
        self.app.sponsor_segments.clear();
        self.skipped_segments.clear();
    }
}

fn video_title(raw: &str) -> Option<&str> {
    let name = raw.trim();
    (!name.is_empty() && name != "Untitled video" && !name.contains("://") && !name.contains('\0')).then_some(name)
}

pub(crate) struct Core {
    // Serialize output transitions, never network resolution.
    commands: tokio::sync::Mutex<()>,
    observing: tokio::sync::Mutex<()>,
    previews: tokio::sync::Mutex<preview::Cache>,
    pub config: GatewayConfig,
    pub settings: Settings,
    pub http: reqwest::Client,
    pub runtime: Mutex<Runtime>,
    pub events: Events,
    pub player: Arc<dyn Player>,
    /// The concrete Kodi player, for the Kodi-specific settings routes.
    pub kodi: Arc<KodiPlayer>,
    /// Present when the host provides the built-in player; `player` is
    /// then this switch.
    pub switch: Option<Arc<SwitchPlayer>>,
    pub connector: Connector,
    pub ytdlp: Arc<YtDlp>,
    pub sponsorblock: SponsorBlock,
    pub streams: Arc<crate::stream_proxy::StreamProxy>,
    pub browser: BrowserAuth,
    pub poll_now: Arc<Notify>,
    advancing_queue: AtomicBool,
    watch_events: mpsc::UnboundedSender<Value>,
    persist_lock: tokio::sync::Mutex<()>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as u64).unwrap_or(0)
}

/// `nowPlaying` for a library item the player is playing on its own.
pub(crate) fn library_now_playing_value(source: &str, item: &LibraryNowPlaying) -> Value {
    let id_text = match &item.id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut value = json!({
        "id": item.id,
        "identity": format!("{}:{}", item.media_type, id_text),
        "source": source,
        "mediaType": item.media_type,
        "title": item.title,
        "channelName": item.subtitle,
        "thumbnail": image_url(&item.thumbnail),
        "poster": image_url(&item.poster),
        "libraryId": item.id,
    });
    if let Some(id) = item.series_id {
        value["seriesId"] = json!(id);
    }
    value
}

impl Core {
    pub fn new(
        config: GatewayConfig,
        settings: Settings,
        app: AppState,
        http: reqwest::Client,
        kodi: Arc<KodiPlayer>,
        player: Arc<dyn Player>,
        switch: Option<Arc<SwitchPlayer>>,
    ) -> Arc<Self> {
        let connector = Connector::new(http.clone(), &config.yt_sync_base_url);
        let (watch_events, mut watch_receiver) = mpsc::unbounded_channel::<Value>();
        // Watch events are delivered one at a time, in order.
        let watch_connector = connector.clone();
        tokio::spawn(async move {
            while let Some(payload) = watch_receiver.recv().await {
                if let Err(error) = watch_connector.watch(&payload).await {
                    let kind = payload["eventType"].as_str().unwrap_or("watch");
                    tracing::warn!("Unable to send YouTube {kind} event: {error}");
                }
            }
        });
        let ytdlp = YtDlp::new(settings.yt_dlp_bin.clone(), settings.ffmpeg_bin.clone(), settings.resolve_timeout)
            .with_cookies_file(config.data_dir.join(COOKIES_FILE));
        if let Some(height) = app.extra.get("maxHeight").and_then(Value::as_u64) {
            let _ = ytdlp.set_max_height(height as u32);
        }
        Arc::new(Self {
            previews: Default::default(),
            ytdlp: Arc::new(ytdlp),
            sponsorblock: SponsorBlock::new(http.clone(), settings.sponsorblock_api_url.clone()),
            streams: Arc::new(crate::stream_proxy::StreamProxy::new()),
            browser: BrowserAuth::new(
                http.clone(),
                settings.browser_debug_port,
                settings.browser_profile_dir.clone(),
                settings.browser_executable.clone(),
            ),
            runtime: Mutex::new(Runtime {
                system_audio: String::new(),
                preview_proxy: None,
                app,
                next_cancelled: false,
                next: tokio::sync::watch::channel(None).0,
                following: tokio::sync::watch::channel(None).0,
                analysis: None,
                segments: tokio::sync::watch::channel(Segments::default()).0,
                loading_title: tokio::sync::watch::channel(None).0,
                tracking: Tracking::default(),
                skipped_segments: HashSet::new(),
                skip_timer: None,
                had_active_player: false,
                youtube_started: false,
                progress_saved_at: 0,
                play_generation: 0,
                track_attempts: 4,
                options_revision: 0,
                cancel: CancellationToken::new(),
                switching: false,
                stopped: false,
                queue_waits: None,
            }),
            commands: Default::default(),
            observing: Default::default(),
            events: Events::new(),
            poll_now: Arc::new(Notify::new()),
            advancing_queue: AtomicBool::new(false),
            persist_lock: tokio::sync::Mutex::new(()),
            connector,
            watch_events,
            config,
            settings,
            http,
            kodi,
            switch,
            player,
        })
    }

    /// Run the poller until the core is dropped: once per interval, and
    /// immediately whenever `poll_now` is notified.
    pub fn start_polling(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let notify = self.poll_now.clone();
        let period = self.settings.poll_interval;
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = interval.tick() => {}
                    _ = notify.notified() => {}
                }
                let Some(core) = weak.upgrade() else { break };
                core.poll().await;
            }
        });
    }

    /// Connects a YouTube account from browser cookies: the session store gets
    /// them for the Home feed, and stream lookups run as that account.
    pub async fn adopt_account(&self, cookies: &[Value]) -> anyhow::Result<Value> {
        if !self.connector.health().await {
            anyhow::bail!("The local YouTube account service could not be started.");
        }
        let payload = self.connector.import_session(cookies).await?;
        if let Err(error) = crate::browser_import::write_cookie_file(&self.config.data_dir.join(COOKIES_FILE), cookies) {
            tracing::warn!("Unable to store the YouTube cookies for lookups: {error}");
        }
        self.ytdlp.clear_cache();
        Ok(payload)
    }

    /// Removes the account's cookie file for lookups.
    pub fn forget_account(&self) {
        let _ = std::fs::remove_file(self.config.data_dir.join(COOKIES_FILE));
        self.ytdlp.clear_cache();
    }

    /// Looks up the streams of the next queued video ahead of time, so that
    /// starting it does not wait for the lookup.
    pub fn prepare_next(self: &Arc<Self>) {
        let next = self.runtime.lock().app.queue.first().and_then(|video| video["id"].as_str().map(str::to_string));
        let Some(video_id) = next else { return };
        let core = self.clone();
        tokio::spawn(async move {
            let _ = core.ytdlp.resolve_streams(&video_id, core.player.separate_audio()).await;
        });
    }

    fn builtin_speed(&self) -> Option<f64> {
        self.switch.as_ref().filter(|s| s.choice() == PlayerChoice::Builtin).map(|s| s.local().speed().clamp(0.25, 3.0))
    }

    pub fn snapshot(&self) -> Value {
        let mut state = self.runtime.lock().app.snapshot();
        if self.switch.is_some() {
            state["playerInfo"] = self.player_info();
        }
        if let Some(speed) = self.builtin_speed() {
            state["playback"]["speed"] = json!(speed);
        }
        self.decorate(&mut state["playback"]);
        state
    }

    /// The player commands currently go to. Without a built-in player
    /// that is always Kodi, whatever the state file says.
    pub fn player_choice(&self) -> PlayerChoice {
        self.switch.as_ref().map_or(PlayerChoice::Kodi, |switch| switch.choice())
    }

    /// `GET /api/player`
    pub fn player_info(&self) -> Value {
        json!({
            "player": self.player_choice().as_str(),
            "builtinAvailable": self.switch.is_some(),
            "kodiConfigured": self.runtime.lock().app.kodi_configured,
            "screenAttached": self.switch.as_ref().is_some_and(|switch| switch.local().screen_attached()),
        })
    }

    fn decorate(&self, playback: &mut Value) {
        let rt = self.runtime.lock();
        if self.switch.is_some() {
            playback["nextEpisode"] = json!(*rt.next.borrow());
            let cues = rt.segments.borrow();
            playback["intro"] = json!(cues.intro.map(|(start,end)| json!({"start":start,"end":end,"token":cues.token})));
            playback["credits"] = json!(cues.credits);
            playback["playToken"] = json!(rt.play_generation);
            let preview = self.player_choice() == PlayerChoice::Builtin
                && rt.app.now_playing.is_some() && rt.app.playback.duration > 0.
                && (rt.preview_proxy.is_some() || cues.token != 0 && cues.token == rt.play_generation);
            playback["previewToken"] = json!(preview.then_some(rt.play_generation));
            playback["creditNext"] = json!(cues.credit_next(rt.app.playback.current_time));
            playback["creditsToken"] = json!(cues.in_credits(rt.app.playback.current_time).then_some(cues.token));
        }
        if rt.options_revision > 0 {
            playback["optionsRevision"] = json!(rt.options_revision);
        }
    }

    /// `PUT /api/player`
    pub async fn choose_player(&self, choice: PlayerChoice) -> Result<()> {
        if choice == PlayerChoice::Builtin && self.switch.is_none() {
            bail!("The built-in player is not available on this server.");
        }
        if choice == PlayerChoice::Kodi && self.switch.is_some() && !self.runtime.lock().app.kodi_configured {
            bail!("Configure Kodi before choosing it as the player.");
        }
        let _command = self.commands.lock().await;
        let changed = self.player_choice() != choice;
        if changed {
            // The queue must not start on the new player just because the old one went quiet.
            let mut rt = self.runtime.lock();
            rt.supersede(None);
            rt.had_active_player = false;
            rt.app.now_playing = None;
            rt.app.playback = Default::default();
        }
        if changed && let Some(switch) = &self.switch {
            if choice == PlayerChoice::Kodi {
                // Nothing could control the built-in video once commands go to Kodi.
                let _ = switch.local().stop().await;
            }
            switch.set_choice(choice);
        }
        {
            let mut runtime = self.runtime.lock();
            runtime.app.player = Some(choice);
        }
        self.persist().await?;
        if changed {
            self.broadcast_state();
            self.poll_now.notify_one();
        }
        Ok(())
    }

    pub fn broadcast_state(&self) {
        let snapshot = self.snapshot();
        self.events.broadcast("state", &snapshot);
    }

    fn broadcast_playback(&self) {
        let mut playback = self.runtime.lock().app.playback_value();
        if let Some(speed) = self.builtin_speed() {
            playback["speed"] = json!(speed);
        }
        self.decorate(&mut playback);
        self.events.broadcast("playback", &playback);
    }

    pub async fn persist(&self) -> Result<()> {
        let _order = self.persist_lock.lock().await;
        let serialized = state::serialize(&self.runtime.lock().app);
        state::save(&self.config.data_dir, serialized).await
    }

    fn queue_watch_events(&self, runtime: &Runtime, events: &[WatchEvent]) {
        let Some(now_playing) = runtime.app.now_playing.as_ref() else { return };
        let Some(video_id) = now_playing["id"].as_str() else { return };
        let fallback_duration = js_number_or_zero(now_playing.get("duration"));
        for event in events {
            if let Some(payload) = watch_payload(*event, video_id, &runtime.app.playback, fallback_duration) {
                let _ = self.watch_events.send(payload);
            }
        }
    }

    fn sync_tracking(&self, runtime: &mut Runtime, player_active: bool) {
        let Some(now_playing) = runtime.app.now_playing.as_ref() else { return };
        if now_playing["source"] != "youtube" {
            return;
        }
        let Some(video_id) = now_playing["id"].as_str().filter(|id| !id.is_empty()).map(str::to_string) else {
            return;
        };
        let playback = &runtime.app.playback;
        let duration = if playback.duration != 0.0 { playback.duration } else { js_number_or_zero(now_playing.get("duration")) };
        let (current_time, paused) = (playback.current_time, playback.paused);
        let events = runtime.tracking.sync(now_ms(), &video_id, current_time, duration, paused, player_active);
        self.queue_watch_events(runtime, &events);
    }

    pub async fn play_library(&self, kind: LibraryKind, id: i64, resume: bool) -> Result<()> {
        let _command = self.commands.lock().await;
        self.play_library_locked(kind, id, resume, None).await
    }

    /// Play a film that is not a library item or a YouTube video, such as
    /// one that is still downloading. `source` is a file path or an http URL.
    pub async fn play_source(&self, source: &str, title: &str) -> Result<()> {
        let _command = self.commands.lock().await;
        {
            let mut rt = self.runtime.lock();
            rt.supersede(None);
            rt.had_active_player = false;
            rt.stopped = false;
            rt.app.now_playing = None;
            rt.app.playback.error = Some(None);
        }
        let result = self.player.play_stream(source, None, 0.0, Some(title)).await;
        self.poll_now.notify_one();
        self.broadcast_state();
        self.persist().await?;
        result
    }

    async fn play_library_locked(&self, kind: LibraryKind, id: i64, resume: bool, loading: Option<&str>) -> Result<()> {
        {
            let mut rt = self.runtime.lock();
            rt.supersede(loading);
            rt.had_active_player = false;
            rt.stopped = false;
            rt.app.now_playing = None;
            rt.app.playback.error = Some(None);
        }
        let result = self.player.play_library_item(kind, id, resume).await;
        if result.is_err() {
            self.runtime.lock().set_loading_title(None);
        }
        self.poll_now.notify_one();
        self.broadcast_state();
        self.persist().await?;
        result
    }

    /// Resolve a YouTube video and start it on the player.
    pub async fn play_video(self: &Arc<Self>, video: Value) -> Result<Value> {
        self.start_video(video, None).await
    }

    async fn start_video(self: &Arc<Self>, video: Value, expected: Option<u64>) -> Result<Value> {
        let mut normalized = normalize_video(&video).ok_or_else(|| anyhow!("A valid YouTube video is required."))?;
        let video_id = normalized["id"].as_str().unwrap_or_default().to_string();
        let (generation, cancel, separate_audio, start) = {
            let _command = self.commands.lock().await;
            let mut runtime = self.runtime.lock();
            if expected.is_some_and(|id| id != runtime.play_generation) {
                return Ok(runtime.app.snapshot());
            }
            // Publish the remote's title before yt-dlp starts. Replacing a
            // pending selection must not flash the pairing screen in between.
            let loading_title = (self.player_choice() == PlayerChoice::Builtin)
                .then(|| normalized["title"].as_str().and_then(video_title).unwrap_or_default());
            runtime.supersede(loading_title);
            runtime.switching = true;
            runtime.stopped = false;
            crate::queue::take_for_playback(&mut runtime.app.queue, &video);
            let start = progress::start(&runtime.app, &normalized);
            // A link timestamp belongs to this play only.
            normalized.as_object_mut().unwrap().remove("startSeconds");
            if start > 0. {
                normalized["startedFrom"] = json!(start);
                normalized["startToken"] = json!(runtime.play_generation);
            }
            let playback = &mut runtime.app.playback;
            playback.buffering = true;
            playback.paused = false;
            playback.current_time = start;
            playback.duration = js_number_or_zero(normalized.get("duration"));
            runtime.app.playback.error = Some(None);
            runtime.app.now_playing = Some(normalized);
            runtime.app.sponsor_segments.clear();
            runtime.skipped_segments.clear();
            runtime.tracking = Tracking::for_video(&video_id);
            (runtime.play_generation, runtime.cancel.clone(), self.player.separate_audio(), start)
        };
        self.broadcast_state();
        // Keep resolving after a client disconnects, including Next and replay.
        // Register the intent above before dispatching any background work.
        let core = self.clone();
        tokio::spawn(async move {
            let result = core.resolve_video(video_id, generation, cancel, separate_audio, start).await;
            if let Err(error) = &result && crate::youtube::is_offline(error) {
                core.put_back(video, generation).await;
            }
            result
        })
        .await?
    }

    /// Without a connection a queued video was not played, so it stays next.
    async fn put_back(&self, video: Value, generation: u64) {
        {
            let mut runtime = self.runtime.lock();
            let queued = |item: &Value| item["queueId"] == video["queueId"];
            if runtime.play_generation != generation || !video["queueId"].is_string() || runtime.app.queue.iter().any(queued) {
                return;
            }
            runtime.app.queue.insert(0, video);
        }
        self.broadcast_state();
        if let Err(error) = self.persist().await {
            tracing::warn!("Unable to save the queue: {error}");
        }
    }

    async fn resolve_video(
        self: &Arc<Self>,
        video_id: String,
        generation: u64,
        cancel: CancellationToken,
        separate_audio: bool,
        start: f64,
    ) -> Result<Value> {
        let current = || self.runtime.lock().play_generation == generation;

        // Optional metadata never holds up the first frame.
        let weak = Arc::downgrade(self);
        let sponsor = self.sponsorblock.clone();
        let id = video_id.clone();
        let cancelled = cancel.clone();
        tokio::spawn(async move {
            let segments = tokio::select! {
                _ = cancelled.cancelled() => return,
                result = sponsor.fetch(&id) => match result { Ok(items) if !items.is_empty() => items, _ => return },
            };
            let Some(core) = weak.upgrade() else { return };
            {
                let mut rt = core.runtime.lock();
                if rt.play_generation != generation || rt.app.now_playing.as_ref().is_none_or(|v| v["id"] != id) {
                    return;
                }
                rt.app.sponsor_segments = segments;
            }
            core.broadcast_state();
            core.poll_now.notify_one();
        });
        let started: Result<bool> = async {
            let ResolvedStream { url: stream_url, audio: audio_url, chapters, title } = tokio::select! {
                _ = cancel.cancelled() => return Ok(false),
                result = self.ytdlp.resolve_streams(&video_id, separate_audio) => result?,
            };
            let _command = self.commands.lock().await;
            // Another video was started, or Stop was pressed, while this one was looked up.
            if !current() {
                return Ok(false);
            }
            let selected = self.runtime.lock().app.now_playing.as_ref()
                .and_then(|item| item["title"].as_str()).map(str::to_owned);
            let name = selected.as_deref().and_then(video_title).or_else(|| title.as_deref().and_then(video_title));
            if self.player.separate_audio() {
                // The built-in player reads through this server, which fetches upstream in
                // pieces and so gets far ahead of playback.
                let local = |url: &str, sound: bool| {
                    if crate::youtube::is_live_playlist(url) {
                        return url.to_owned();
                    }
                    let (ytdlp, id) = (self.ytdlp.clone(), video_id.clone());
                    let renew: crate::stream_proxy::Renew = Arc::new(move |refused| {
                        let (ytdlp, id) = (ytdlp.clone(), id.clone());
                        Box::pin(async move {
                            match ytdlp.renew(&id, separate_audio, &refused).await {
                                Ok(stream) if sound => stream.audio,
                                Ok(stream) => Some(stream.url),
                                Err(error) => {
                                    tracing::warn!("Could not renew a video link: {error}");
                                    None
                                }
                            }
                        })
                    });
                    format!("{}{}", self.config.public_base_url, self.streams.register(url, Some(renew)))
                };
                let audio = audio_url.as_deref().map(|url| local(url, true));
                let video = local(&stream_url, false);
                self.player.play_stream(&video, audio.as_deref(), start, name).await?;
                self.runtime.lock().preview_proxy = Some(video);
            } else {
                self.player.play_stream(&stream_url, audio_url.as_deref(), start, name).await?;
            }
            {
                let mut runtime = self.runtime.lock();
                if runtime.play_generation != generation {
                    return Ok(false);
                }
                if let Some(item) = &mut runtime.app.now_playing {
                    if !chapters.is_empty() {
                        item["chapters"] = Value::Array(chapters);
                    }
                    if let Some(name) = name {
                        item["title"] = json!(name);
                    }
                }
                runtime.youtube_started = true;
                if self.player_choice() == PlayerChoice::Builtin && name.is_some() {
                    runtime.set_loading_title(name);
                }
                // Only now is the player on this video, so only now do its segments apply.
                runtime.skipped_segments.clear();
                runtime.app.playback.buffering = false;
                runtime.switching = false;
            }
            self.persist().await?;
            Ok(true)
        }
        .await;

        match started {
            Ok(true) => {
                self.prepare_next();
                self.poll_now.notify_one();
                self.broadcast_state();
                Ok(self.snapshot())
            }
            // Overtaken: whatever replaced this video reports its own state.
            Ok(false) => Ok(self.snapshot()),
            Err(error) => {
                {
                    let mut runtime = self.runtime.lock();
                    if runtime.play_generation != generation {
                        return Ok(runtime.app.snapshot());
                    }
                    runtime.switching = false;
                    runtime.set_loading_title(None);
                    let playback = &mut runtime.app.playback;
                    playback.buffering = false;
                    playback.paused = true;
                    playback.error = Some(Some(error.to_string()));
                    drop(runtime);
                    self.broadcast_state();
                }
                Err(error)
            }
        }
    }

    /// Stops playback for good: nothing is left "now playing" and the queue stays put.
    pub async fn stop(&self) -> Result<()> {
        let _command = self.commands.lock().await;
        {
            let mut runtime = self.runtime.lock();
            // Also cancels a lookup that is still on its way to the player.
            runtime.supersede(None);
            runtime.switching = false;
            runtime.had_active_player = false;
            runtime.stopped = true;
            self.sync_tracking(&mut runtime, false);
            runtime.app.now_playing = None;
            runtime.app.sponsor_segments.clear();
            runtime.skipped_segments.clear();
            let playback = &mut runtime.app.playback;
            playback.paused = true;
            playback.buffering = false;
            playback.current_time = 0.0;
            playback.duration = 0.0;
            playback.error = Some(None);
        }
        let stopped = self.player.stop().await;
        self.broadcast_state();
        self.persist().await?;
        stopped
    }

    /// Next and Previous. For a YouTube video Next starts the first queued video and
    /// Previous starts the video over; library items are left to the player.
    pub async fn skip(self: &Arc<Self>, direction: crate::player::SkipDirection) -> Result<()> {
        let (youtube, next) = {
            let runtime = self.runtime.lock();
            let youtube = runtime.app.now_playing.as_ref().is_some_and(|now_playing| now_playing["source"] == "youtube");
            (youtube, runtime.app.queue.first().cloned())
        };
        if !youtube {
            let _command = self.commands.lock().await;
            self.runtime.lock().supersede(None);
            let result = self.player.skip(direction).await;
            self.poll_now.notify_one();
            return result;
        }
        match (direction, next) {
            (crate::player::SkipDirection::Next, Some(video)) => self.play_video(video).await.map(drop),
            (crate::player::SkipDirection::Next, None) => Ok(()),
            (crate::player::SkipDirection::Previous, _) => self.player.seek(0.0).await,
        }
    }

    /// Play/pause. A YouTube video that has ended starts over instead of doing nothing.
    async fn play_pause(self: &Arc<Self>) -> Result<()> {
        let replay = {
            let runtime = self.runtime.lock();
            let ended = !runtime.had_active_player && !runtime.switching;
            runtime.app.now_playing.clone().filter(|now_playing| ended && now_playing["source"] == "youtube")
        };
        match replay {
            Some(mut video) => {
                video["startSeconds"] = json!(0);
                self.play_video(video).await.map(drop)
            }
            None => self.player.play_pause().await,
        }
    }

    /// One observation of the player. Errors land in `playback.error`.
    pub async fn poll(self: &Arc<Self>) {
        let _observe = self.observing.lock().await;
        if let Err(error) = self.poll_inner().await {
            self.runtime.lock().app.playback.error = Some(Some(error.to_string()));
        }
        self.broadcast_playback();
    }

    #[cfg(test)]
    pub fn retry_queue_now(&self) {
        self.runtime.lock().queue_waits = None;
    }

    async fn poll_inner(self: &Arc<Self>) -> Result<()> {
        let generation = {
            let runtime = self.runtime.lock();
            if runtime.switching {
                return Ok(());
            }
            runtime.play_generation
        };
        let observed = self.player.playback_state().await;
        let command = self.commands.lock().await;
        if self.runtime.lock().play_generation != generation {
            return Ok(());
        }
        let status = observed?;
        let Some(active) = status.active else {
            let failure = self.switch.as_ref().filter(|s| s.choice() == PlayerChoice::Builtin).and_then(|s| s.local().take_failure());
            let next = {
                let mut runtime = self.runtime.lock();
                if let Some(reason) = failure {
                    tracing::warn!("Playback failed: {reason}");
                    runtime.app.playback.error = Some(Some(format!("This video could not be played ({reason}).")));
                    // It may have failed before anyone saw it play. The queue goes on after it.
                    runtime.had_active_player |= runtime.youtube_started && !runtime.stopped;
                }
                runtime.set_loading_title(None);
                let playback = &mut runtime.app.playback;
                playback.paused = true;
                playback.buffering = false;
                if let Some(volume) = status.volume {
                    playback.volume = volume;
                }
                runtime.stopped = false;
                let wants_next = runtime.had_active_player && !runtime.app.queue.is_empty();
                if wants_next && runtime.queue_waits.is_some_and(|(until, _)| Instant::now() < until) {
                    return Ok(());
                }
                if wants_next && self.advancing_queue.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                    // Another observation is already starting the next video.
                    return Ok(());
                }
                wants_next.then(|| runtime.app.queue[0].clone())
            };
            if let Some(next) = next {
                // The player went idle after playing something: advance.
                // On failure `had_active_player` stays set, so the next
                // poll tries the following queue item, or later the same
                // one when there was no connection.
                drop(command);
                let waits = self.runtime.lock().queue_waits.map_or(0, |(_, times)| times);
                let result = self.start_video(next, Some(generation)).await;
                let _command = self.commands.lock().await;
                if self.runtime.lock().play_generation != generation + 1 {
                    self.advancing_queue.store(false, Ordering::SeqCst);
                    return Ok(());
                }
                if result.is_ok() {
                    // Cleared before releasing the guard so an overlapping
                    // poll cannot advance a second time.
                    self.runtime.lock().had_active_player = false;
                }
                self.runtime.lock().queue_waits = result
                    .as_ref()
                    .is_err_and(crate::youtube::is_offline)
                    .then(|| (Instant::now() + QUEUE_RETRY * (1 << waits.min(4)), waits + 1));
                self.advancing_queue.store(false, Ordering::SeqCst);
                result?;
                return Ok(());
            }
            let episode = {
                let rt = self.runtime.lock();
                rt.app
                    .now_playing
                    .as_ref()
                    .filter(|v| v["mediaType"] == "episode")
                    .and_then(|v| v["libraryId"].as_i64())
            };
            if let Some(id) = episode && self.finish_episode(id).await? {
                // Starting the successor superseded the old generation.
                return Ok(());
            }
            let state_changed = {
                let mut runtime = self.runtime.lock();
                runtime.had_active_player = false;
                self.sync_tracking(&mut runtime, false);
                let library_item_ended =
                    runtime.app.now_playing.as_ref().is_some_and(|now_playing| now_playing["source"] == self.player.name());
                if library_item_ended {
                    runtime.clear_segments();
                    runtime.app.now_playing = None;
                    runtime.app.sponsor_segments.clear();
                }
                library_item_ended
            };
            if state_changed {
                self.broadcast_state();
            }
            return Ok(());
        };

        if let Some(item) = &active.library_item && active.duration > 0. {
            self.analyse(item, active.duration);
            if item.media_type == "episode" && let Some(id) = item.id.as_i64() {
                self.preview_next(id, active.position, active.duration).await;
            }
        }
        let (media_changed, skip_to) = {
            let mut runtime = self.runtime.lock();
            if runtime.switching {
                return Ok(());
            }
            // loadfile returns before mpv has metadata or a picture. Keep the
            // card across that gap, including streams without a known duration.
            if active.duration > 0. || active.position > 0. {
                runtime.set_loading_title(None);
            }
            // Only a video the gateway started is followed by the queue; a film that ends is not.
            runtime.had_active_player = active.library_item.is_none() && !runtime.stopped;
            let mut media_changed = false;
            if let Some(item) = &active.library_item {
                let now_playing = library_now_playing_value(self.player.name(), item);
                let previous_identity = runtime.app.now_playing.as_ref().and_then(|current| current.get("identity"));
                media_changed = previous_identity != now_playing.get("identity");
                runtime.app.now_playing = Some(now_playing);
                if media_changed {
                    runtime.track_attempts = 4;
                    runtime.app.sponsor_segments.clear();
                    runtime.skipped_segments.clear();
                }
            }
            let runtime = &mut *runtime;
            let skip_to = next_skip(&runtime.app.sponsor_segments, &mut runtime.skipped_segments, active.position);
            // Schedule another observation at the boundary. All seeks still
            // pass through the same command lock and generation check.
            if let Some(timer) = runtime.skip_timer.take() {
                timer.abort()
            }
            let rate = self.builtin_speed().unwrap_or(1.);
            if skip_to.is_none()
                && !active.paused
                && let Some(start) = crate::sponsorblock::upcoming_skip(
                    &runtime.app.sponsor_segments,
                    &runtime.skipped_segments,
                    active.position,
                    (self.settings.poll_interval.as_secs_f64() + 0.2) * rate,
                )
            {
                let notify = self.poll_now.clone();
                let wait = std::time::Duration::from_secs_f64(((start - active.position) / rate).max(0.05));
                runtime.skip_timer = Some(tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    notify.notify_one();
                }));
            }
            (media_changed, skip_to)
        };
        let mut current_time = active.position;
        if let Some(end) = skip_to {
            self.player.seek(end).await?;
            current_time = end;
        }
        let checkpoint = {
            let mut runtime = self.runtime.lock();
            let playback = &mut runtime.app.playback;
            playback.paused = active.paused;
            playback.buffering = self.switch.as_ref().is_some_and(|s| s.choice() == PlayerChoice::Builtin && s.local().buffering());
            playback.current_time = current_time;
            if active.duration != 0.0 {
                playback.duration = active.duration;
            }
            if let Some(volume) = status.volume {
                playback.volume = volume;
            }
            playback.error = Some(None);
            self.sync_tracking(&mut runtime, true);
            // The output may report zero time and no duration while loading a new stream.
            active.duration > 0. && runtime.record_progress(now_ms())
        };
        if checkpoint {
            self.persist().await?;
        }
        if active.library_item.is_some()
            && self.runtime.lock().track_attempts > 0
            && let Err(error) = self.apply_languages().await
        {
            tracing::warn!("Track selection unavailable: {error}");
            self.runtime.lock().track_attempts = 0;
        }
        if media_changed || checkpoint {
            self.broadcast_state();
        }
        Ok(())
    }

    /// `/api/playback/control`
    pub async fn control(self: &Arc<Self>, body: &Value) -> Result<()> {
        let seconds = || body.get("seconds").map(js_number).unwrap_or(f64::NAN);
        let or_zero = |value: f64| if value.is_finite() { value } else { 0.0 };
        match body["action"].as_str().unwrap_or("") {
            action @ ("playNextEpisode" | "cancelNextEpisode") => {
                let token = body["token"].as_u64().ok_or_else(|| anyhow!("Missing episode token."))?;
                return self.answer_next(token, action == "playNextEpisode").await;
            }
            "watchCredits" => {
                let rt = self.runtime.lock();
                rt.segments.send_if_modified(|cues| {
                    if Some(cues.token) != body["token"].as_u64() || cues.credits.is_empty() || cues.full_screen {
                        return false;
                    }
                    cues.full_screen = true;
                    true
                });
            }
            "playpause" => self.play_pause().await?,
            "seek" => {
                let _command = self.commands.lock().await;
                if let Some(token) = body["startToken"].as_u64() && self.runtime.lock().play_generation != token {
                    return Ok(());
                }
                self.player.seek(or_zero(seconds())).await?;
            }
            "seekBy" => {
                let current = self.runtime.lock().app.playback.current_time;
                self.player.seek(or_zero(current) + or_zero(seconds())).await?;
            }
            "volume" => self.player.set_volume(or_zero(body.get("volume").map(js_number).unwrap_or(0.0))).await?,
            action @ ("up" | "down" | "left" | "right" | "select" | "back" | "home") => {
                let input = InputAction::parse(action).ok_or_else(|| anyhow!("Unknown playback command."))?;
                self.player.input(input).await?;
            }
            _ => bail!("Unknown playback command."),
        }
        if self.observing.try_lock().is_err() {
            self.poll_now.notify_one();
        } else {
            self.poll().await;
        }
        Ok(())
    }
}
