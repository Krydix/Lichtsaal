//! The playback engine: shared runtime state, playing videos on the
//! player, the one-second poller (queue auto-advance, SponsorBlock
//! skipping, watch-history reporting) and remote-control commands.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::GatewayConfig;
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
use crate::youtube::{YtDlp, normalize_video};

/// The connected YouTube account's cookies for stream lookups, in the data folder.
pub(crate) const COOKIES_FILE: &str = "youtube-cookies.txt";

pub(crate) struct Runtime {
    pub app: AppState,
    tracking: Tracking,
    skipped_segments: HashSet<usize>,
    /// The last observation saw a video the gateway itself started (not a library item).
    had_active_player: bool,
    /// Counts every start and stop, so a slow lookup can tell it was overtaken.
    play_generation: u64,
    /// A video is being looked up and handed to the player. Until that is done the
    /// player still shows the previous item, which must not be taken for the new one.
    switching: bool,
    /// Set by Stop until the player is seen idle: a player that takes a moment to wind
    /// down must not count as something that ended by itself.
    stopped: bool,
}

pub(crate) struct Core {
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
    pub ytdlp: YtDlp,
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
    json!({
        "id": item.id,
        "identity": format!("{}:{}", item.media_type, id_text),
        "source": source,
        "mediaType": item.media_type,
        "title": item.title,
        "channelName": item.subtitle,
        "thumbnail": image_url(&item.thumbnail),
        "poster": image_url(&item.poster),
        "libraryId": item.id,
    })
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
                if let Err(error) = watch_connector.post("/api/ytsync/watch", &payload).await {
                    let kind = payload["eventType"].as_str().unwrap_or("watch");
                    tracing::warn!("Unable to send YouTube {kind} event: {error}");
                }
            }
        });
        Arc::new(Self {
            ytdlp: YtDlp::new(settings.yt_dlp_bin.clone(), settings.ffmpeg_bin.clone(), settings.resolve_timeout)
                .with_cookies_file(config.data_dir.join(COOKIES_FILE)),
            sponsorblock: SponsorBlock::new(http.clone(), settings.sponsorblock_api_url.clone()),
            streams: Arc::new(crate::stream_proxy::StreamProxy::new()),
            browser: BrowserAuth::new(
                http.clone(),
                settings.browser_debug_port,
                settings.browser_profile_dir.clone(),
                settings.browser_executable.clone(),
            ),
            runtime: Mutex::new(Runtime {
                app,
                tracking: Tracking::default(),
                skipped_segments: HashSet::new(),
                had_active_player: false,
                play_generation: 0,
                switching: false,
                stopped: false,
            }),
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
                // Polls may overlap (a slow player must not stall the UI
                // clock); all shared state is updated under short locks.
                tokio::spawn(async move { core.poll().await });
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

    pub fn snapshot(&self) -> Value {
        self.runtime.lock().app.snapshot()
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
            "screenAttached": self.switch.as_ref().is_some_and(|switch| switch.local().screen_attached()),
        })
    }

    /// `PUT /api/player`
    pub async fn choose_player(&self, choice: PlayerChoice) -> Result<()> {
        if choice == PlayerChoice::Builtin && self.switch.is_none() {
            bail!("The built-in player is not available on this server.");
        }
        let changed = self.player_choice() != choice;
        if changed {
            // The queue must not start on the new player just because the old one went quiet.
            self.runtime.lock().had_active_player = false;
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
            let library_item =
                runtime.app.now_playing.as_ref().is_some_and(|now_playing| now_playing["source"] == self.player.name());
            if changed && library_item {
                runtime.app.now_playing = None;
                runtime.app.sponsor_segments.clear();
            }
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
        let playback = self.runtime.lock().app.playback_value();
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
        let duration =
            if playback.duration != 0.0 { playback.duration } else { js_number_or_zero(now_playing.get("duration")) };
        let (current_time, paused) = (playback.current_time, playback.paused);
        let events = runtime.tracking.sync(now_ms(), &video_id, current_time, duration, paused, player_active);
        self.queue_watch_events(runtime, &events);
    }

    /// Resolve a YouTube video and start it on the player.
    pub async fn play_video(&self, video: Value) -> Result<Value> {
        let normalized = normalize_video(&video).ok_or_else(|| anyhow!("A valid YouTube video is required."))?;
        let video_id = normalized["id"].as_str().unwrap_or_default().to_string();
        let generation = {
            let mut runtime = self.runtime.lock();
            runtime.play_generation += 1;
            runtime.switching = true;
            runtime.stopped = false;
            crate::queue::take_for_playback(&mut runtime.app.queue, &video);
            let playback = &mut runtime.app.playback;
            playback.buffering = true;
            playback.paused = false;
            playback.current_time = 0.0;
            playback.duration = js_number_or_zero(normalized.get("duration"));
            runtime.app.playback.error = Some(None);
            runtime.app.now_playing = Some(normalized);
            runtime.app.sponsor_segments.clear();
            runtime.skipped_segments.clear();
            runtime.tracking = Tracking::for_video(&video_id);
            runtime.play_generation
        };
        let current = || self.runtime.lock().play_generation == generation;
        self.broadcast_state();

        let started: Result<bool> = async {
            let (stream_url, segments) =
                tokio::join!(
                self.ytdlp.resolve_streams(&video_id, self.player.separate_audio()),
                self.sponsorblock.fetch(&video_id)
            );
            let (stream_url, audio_url) = stream_url?;
            let segments = segments.unwrap_or_else(|error| {
                tracing::warn!("Unable to fetch SponsorBlock segments: {error}");
                Vec::new()
            });
            // Another video was started, or Stop was pressed, while this one was looked up.
            if !current() {
                return Ok(false);
            }
            if self.player.separate_audio() {
                // The built-in player reads through this server, which fetches upstream in
                // pieces and so gets far ahead of playback.
                let local = |url: &str| format!("{}{}", self.config.public_base_url, self.streams.register(url));
                let audio = audio_url.as_deref().map(local);
                self.player.play_stream(&local(&stream_url), audio.as_deref()).await?;
            } else {
                self.player.play_stream(&stream_url, audio_url.as_deref()).await?;
            }
            {
                let mut runtime = self.runtime.lock();
                if runtime.play_generation != generation {
                    return Ok(false);
                }
                // Only now is the player on this video, so only now do its segments apply.
                runtime.app.sponsor_segments = segments;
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
                self.poll_now.notify_one();
                self.broadcast_state();
                Ok(self.snapshot())
            }
            // Overtaken: whatever replaced this video reports its own state.
            Ok(false) => Ok(self.snapshot()),
            Err(error) => {
                if current() {
                    let mut runtime = self.runtime.lock();
                    runtime.switching = false;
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
        let stopped = self.player.stop().await;
        {
            let mut runtime = self.runtime.lock();
            // Also cancels a lookup that is still on its way to the player.
            runtime.play_generation += 1;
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
        self.broadcast_state();
        self.persist().await?;
        stopped
    }

    /// Next and Previous. For a YouTube video Next starts the first queued video and
    /// Previous starts the video over; library items are left to the player.
    pub async fn skip(&self, direction: crate::player::SkipDirection) -> Result<()> {
        let (youtube, next) = {
            let runtime = self.runtime.lock();
            let youtube = runtime.app.now_playing.as_ref().is_some_and(|now_playing| now_playing["source"] == "youtube");
            (youtube, runtime.app.queue.first().cloned())
        };
        if !youtube {
            return self.player.skip(direction).await;
        }
        match (direction, next) {
            (crate::player::SkipDirection::Next, Some(video)) => self.play_video(video).await.map(drop),
            (crate::player::SkipDirection::Next, None) => Ok(()),
            (crate::player::SkipDirection::Previous, _) => self.player.seek(0.0).await,
        }
    }

    /// Play/pause. A YouTube video that has ended starts over instead of doing nothing.
    async fn play_pause(&self) -> Result<()> {
        let replay = {
            let runtime = self.runtime.lock();
            let ended = !runtime.had_active_player && !runtime.switching;
            runtime.app.now_playing.clone().filter(|now_playing| ended && now_playing["source"] == "youtube")
        };
        match replay {
            Some(video) => self.play_video(video).await.map(drop),
            None => self.player.play_pause().await,
        }
    }

    /// One observation of the player. Errors land in `playback.error`.
    pub async fn poll(&self) {
        if let Err(error) = self.poll_inner().await {
            self.runtime.lock().app.playback.error = Some(Some(error.to_string()));
        }
        self.broadcast_playback();
    }

    async fn poll_inner(&self) -> Result<()> {
        let status = self.player.playback_state().await?;
        {
            let mut runtime = self.runtime.lock();
            if runtime.switching {
                // The player is between two videos; what it shows belongs to neither.
                if let Some(volume) = status.volume {
                    runtime.app.playback.volume = volume;
                }
                return Ok(());
            }
        }
        let Some(active) = status.active else {
            let next = {
                let mut runtime = self.runtime.lock();
                let playback = &mut runtime.app.playback;
                playback.paused = true;
                playback.buffering = false;
                if let Some(volume) = status.volume {
                    playback.volume = volume;
                }
                runtime.stopped = false;
                let wants_next = runtime.had_active_player && !runtime.app.queue.is_empty();
                if wants_next && self.advancing_queue.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err()
                {
                    // Another observation is already starting the next video.
                    return Ok(());
                }
                wants_next.then(|| runtime.app.queue[0].clone())
            };
            if let Some(next) = next {
                // The player went idle after playing something: advance.
                // On failure `had_active_player` stays set, so the next
                // poll tries the following queue item.
                let result = self.play_video(next).await;
                if result.is_ok() {
                    // Cleared before releasing the guard so an overlapping
                    // poll cannot advance a second time.
                    self.runtime.lock().had_active_player = false;
                }
                self.advancing_queue.store(false, Ordering::SeqCst);
                result?;
            }
            let state_changed = {
                let mut runtime = self.runtime.lock();
                runtime.had_active_player = false;
                self.sync_tracking(&mut runtime, false);
                let library_item_ended = runtime
                    .app
                    .now_playing
                    .as_ref()
                    .is_some_and(|now_playing| now_playing["source"] == self.player.name());
                if library_item_ended {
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

        let (media_changed, skip_to) = {
            let mut runtime = self.runtime.lock();
            if runtime.switching {
                return Ok(());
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
                    runtime.app.sponsor_segments.clear();
                    runtime.skipped_segments.clear();
                }
            }
            let runtime = &mut *runtime;
            let skip_to = next_skip(&runtime.app.sponsor_segments, &mut runtime.skipped_segments, active.position);
            // A segment that starts before the next observation is skipped right on time
            // instead of up to a second late.
            let upcoming = match skip_to {
                None if !active.paused => crate::sponsorblock::upcoming_skip(
                    &runtime.app.sponsor_segments,
                    &mut runtime.skipped_segments,
                    active.position,
                    self.settings.poll_interval.as_secs_f64() + 0.2,
                ),
                _ => None,
            };
            if let Some((start, end)) = upcoming {
                let player = self.player.clone();
                let wait = std::time::Duration::from_secs_f64((start - active.position).max(0.0));
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    // Skip only if playback really arrived at the segment: the viewer may have
                    // paused, moved elsewhere or started another video in the meantime.
                    let arrived = player.playback_state().await.ok().and_then(|state| state.active).is_some_and(|now| {
                        !now.paused && now.library_item.is_none() && now.position >= start - 1.0 && now.position < end
                    });
                    if arrived && let Err(error) = player.seek(end).await {
                        tracing::warn!("Unable to skip a sponsor segment: {error}");
                    }
                });
            }
            (media_changed, skip_to)
        };
        let mut current_time = active.position;
        if let Some(end) = skip_to {
            self.player.seek(end).await?;
            current_time = end;
        }
        {
            let mut runtime = self.runtime.lock();
            let playback = &mut runtime.app.playback;
            playback.paused = active.paused;
            playback.buffering = false;
            playback.current_time = current_time;
            if active.duration != 0.0 {
                playback.duration = active.duration;
            }
            if let Some(volume) = status.volume {
                playback.volume = volume;
            }
            playback.error = Some(None);
            self.sync_tracking(&mut runtime, true);
        }
        if media_changed {
            self.broadcast_state();
        }
        Ok(())
    }

    /// `/api/playback/control`
    pub async fn control(&self, body: &Value) -> Result<()> {
        let seconds = || body.get("seconds").map(js_number).unwrap_or(f64::NAN);
        let or_zero = |value: f64| if value.is_finite() { value } else { 0.0 };
        match body["action"].as_str().unwrap_or("") {
            "playpause" => self.play_pause().await?,
            "seek" => self.player.seek(or_zero(seconds())).await?,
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
        self.poll().await;
        Ok(())
    }
}
