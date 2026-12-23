//! "Play this film": one watch session that takes a request from wherever it
//! is (not searched yet, downloading, or already on disk) to the screen.
//!
//! While the film downloads, the session steers the torrent into playing
//! order, reports how far the buffer is, and starts the player as soon as
//! playing should not pause any more. When the download is too slow for
//! that it says so, with the time from which the film plays in one go, and
//! leaves the choice to play anyway to the viewer.

use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{
    Supervisor,
    readiness::{StreamInputs, Verdict, about, plan},
    runtime::RuntimeTorrent,
    selection::is_video,
};
use crate::{
    app::{Clock, Download, DownloadState, MediaRequest, MediaType, RequestStatus, ScopeKind, Service, new_id, system_clock},
    error::{AppError, AppResult},
    ports::{ScreenPlayer, VpnGate},
};

/// The end of the file a player reads before it shows a picture.
const TAIL: u64 = 2 << 20;
/// How long the download rate is averaged.
const RATE_WINDOW: i64 = 30;
/// A rate measured for less than this is not held against the swarm.
const WARM_UP: i64 = 20;
const FEW_SEEDERS: i32 = 3;
const UNREACHABLE: &str = "The download sources are not answering. Trying again.";
/// Films that keep their stream after their session ended.
const KEPT_STREAMS: usize = 3;

/// Where a watch session is. `Slow` and `Stalled` wait for the viewer: the
/// film keeps downloading, and it plays when it is ready or when the viewer
/// asks to play anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchPhase {
    Searching,
    WaitingVpn,
    Preparing,
    Buffering,
    Slow,
    Stalled,
    Ready,
    Playing,
    Failed,
}

/// Everything a screen, a remote or a voice assistant needs to show or say.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStatus {
    pub request_id: String,
    pub title: String,
    pub phase: WatchPhase,
    /// One plain sentence describing the phase.
    pub message: String,
    /// Set when streaming now is a bad idea; says why and what to expect.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub warning: String,
    /// The player starts by itself once the film is ready.
    pub auto_play: bool,
    /// Asking to play now would start the player, ready or not.
    pub can_play_now: bool,
    /// Progress towards being able to start, `0.0..=1.0`.
    pub buffer_progress: f64,
    /// Progress of the whole download, `0.0..=1.0`.
    pub download_progress: f64,
    /// Bytes per second, averaged over the last half minute.
    pub download_rate: u64,
    /// Bytes per second the film needs while playing; zero when unknown.
    pub bitrate: u64,
    pub total_bytes: u64,
    pub completed_bytes: u64,
    /// Connected peers that have the whole film.
    pub seeders: i32,
    pub peers: i32,
    /// Seeders the indexer reported for the release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swarm_seeders: Option<i32>,
    pub low_seeders: bool,
    /// When the film can play in one go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<DateTime<Utc>>,
    /// When the whole film is on disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completes_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completes_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// What the stream route serves for a session.
#[derive(Clone)]
pub struct StreamSource {
    pub torrent: Arc<dyn RuntimeTorrent>,
    pub file_index: usize,
    pub length: u64,
    pub path: String,
}

struct State {
    status: WatchStatus,
    force: bool,
    playing: bool,
    source: Option<StreamSource>,
    samples: VecDeque<(DateTime<Utc>, i64)>,
    runtime_seconds: Option<u64>,
    swarm_seeders: Option<i32>,
    /// Sources that did not answer are not asked again before this time.
    search_after: Option<DateTime<Utc>>,
}

struct Session {
    token: String,
    request_id: String,
    cancel: CancellationToken,
    state: parking_lot::Mutex<State>,
    /// One step at a time: the loop and a request to play now must not both start the player.
    step: tokio::sync::Mutex<()>,
}

struct Inner {
    service: Service,
    supervisor: Supervisor,
    gate: Arc<dyn VpnGate>,
    screen: parking_lot::Mutex<Option<Arc<dyn ScreenPlayer>>>,
    current: parking_lot::Mutex<Option<Arc<Session>>>,
    /// Streams of ended sessions whose film may still be on the screen; the
    /// player asks for them again with every seek. Newest last.
    ended: parking_lot::Mutex<VecDeque<(String, StreamSource)>>,
    clock: Clock,
    interval: Duration,
}

#[derive(Clone)]
pub struct Watcher {
    inner: Arc<Inner>,
}

enum Outcome {
    Wait(WatchPhase, String),
    Failed(String),
    Play { source: String, complete: bool },
    Download { download: Box<Download>, torrent: Arc<dyn RuntimeTorrent>, file_index: usize, path: String },
}

impl Watcher {
    pub fn new(service: Service, supervisor: Supervisor, gate: Arc<dyn VpnGate>) -> Self {
        Self {
            inner: Arc::new(Inner {
                service,
                supervisor,
                gate,
                screen: parking_lot::Mutex::new(None),
                current: parking_lot::Mutex::new(None),
                ended: parking_lot::Mutex::default(),
                clock: system_clock(),
                interval: Duration::from_secs(1),
            }),
        }
    }

    /// The screen films are played on. Without one a session reports
    /// `ready` and leaves starting the player to its caller.
    pub fn set_screen(&self, screen: Arc<dyn ScreenPlayer>) {
        *self.inner.screen.lock() = Some(screen);
    }

    fn now(&self) -> DateTime<Utc> {
        (self.inner.clock)()
    }

    pub fn status(&self) -> Option<WatchStatus> {
        self.inner.current.lock().as_ref().map(|session| session.state.lock().status.clone())
    }

    /// Starts watching a request, replacing any other session. Calling it
    /// again for the request being watched only updates `auto_play`.
    pub async fn start(&self, request_id: &str, auto_play: bool) -> AppResult<WatchStatus> {
        let request = self.inner.service.get_request(request_id).await?;
        if !matches!(request.scope.kind, ScopeKind::Movie | ScopeKind::Episode) {
            return Err(AppError::invalid("only a film or a single episode can be played while it downloads"));
        }
        let existing = self.inner.current.lock().clone().filter(|session| session.request_id == request.id && !session.cancel.is_cancelled());
        if let Some(session) = existing {
            let mut state = session.state.lock();
            if state.status.phase != WatchPhase::Failed {
                state.status.auto_play = auto_play;
                return Ok(state.status.clone());
            }
        }
        let session = Arc::new(Session {
            token: format!("{}{}", new_id(), new_id()),
            request_id: request.id.clone(),
            cancel: CancellationToken::new(),
            step: tokio::sync::Mutex::new(()),
            state: parking_lot::Mutex::new(State {
                status: WatchStatus {
                    request_id: request.id.clone(),
                    title: request.title.clone(),
                    phase: WatchPhase::Preparing,
                    message: "Getting the film ready.".to_string(),
                    warning: String::new(),
                    auto_play,
                    can_play_now: false,
                    buffer_progress: 0.0,
                    download_progress: 0.0,
                    download_rate: 0,
                    bitrate: 0,
                    total_bytes: 0,
                    completed_bytes: 0,
                    seeders: 0,
                    peers: 0,
                    swarm_seeders: None,
                    low_seeders: false,
                    starts_in_seconds: None,
                    starts_at: None,
                    completes_in_seconds: None,
                    completes_at: None,
                    updated_at: self.now(),
                },
                force: false,
                playing: false,
                source: None,
                samples: VecDeque::new(),
                runtime_seconds: None,
                swarm_seeders: None,
                search_after: None,
            }),
        });
        if let Some(previous) = self.inner.current.lock().replace(session.clone()) {
            self.release(&previous);
        }
        let watcher = self.clone();
        let looping = session.clone();
        tokio::spawn(async move {
            loop {
                if !watcher.step(&looping).await {
                    return;
                }
                tokio::select! {
                    _ = looping.cancel.cancelled() => return,
                    _ = tokio::time::sleep(watcher.inner.interval) => {}
                }
            }
        });
        // The search for a release can take a while; answer with what is known.
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(session.state.lock().status.clone())
    }

    /// Starts the player now, even though the film may pause while it
    /// catches up. Fails when there is nothing to play yet.
    pub async fn play_now(&self) -> AppResult<WatchStatus> {
        let session = self.inner.current.lock().clone().ok_or(AppError::NotFound)?;
        {
            let mut state = session.state.lock();
            if state.playing {
                return Ok(state.status.clone());
            }
            if !state.status.can_play_now {
                return Err(AppError::conflict("nothing of this film can be played yet"));
            }
            state.force = true;
        }
        self.step(&session).await;
        Ok(session.state.lock().status.clone())
    }

    /// Ends the session. The download goes on; a film that is already
    /// playing keeps playing from what is on disk.
    pub fn stop(&self) -> Option<WatchStatus> {
        let session = self.inner.current.lock().take()?;
        self.release(&session);
        Some(session.state.lock().status.clone())
    }

    /// The file behind a stream token. A film that was playing when its
    /// session ended keeps its stream.
    pub fn stream(&self, token: &str) -> Option<StreamSource> {
        if let Some(session) = self.inner.current.lock().clone().filter(|session| session.token == token) {
            return session.state.lock().source.clone();
        }
        self.inner.ended.lock().iter().find(|(ended, _)| ended == token).map(|(_, source)| source.clone())
    }

    fn release(&self, session: &Session) {
        session.cancel.cancel();
        let state = session.state.lock();
        let Some(source) = state.source.clone() else { return };
        if state.playing {
            // The player still reads through this torrent; leave its order alone.
            let mut ended = self.inner.ended.lock();
            ended.push_back((session.token.clone(), source));
            while ended.len() > KEPT_STREAMS {
                ended.pop_front();
            }
        } else {
            source.torrent.stop_streaming();
        }
    }

    /// One look at the request. Returns whether the session needs another.
    async fn step(&self, session: &Arc<Session>) -> bool {
        let _step = session.step.lock().await;
        if session.cancel.is_cancelled() {
            return false;
        }
        let outcome = match self.inner.service.get_request(&session.request_id).await {
            Ok(request) => {
                session.state.lock().status.title = request.title.clone();
                self.examine(session, &request).await
            }
            Err(error) => Outcome::Failed(error.to_string()),
        };
        if session.cancel.is_cancelled() {
            return false;
        }
        let now = self.now();
        match outcome {
            Outcome::Wait(phase, message) => {
                let mut state = session.state.lock();
                if !state.playing {
                    state.status.phase = phase;
                    state.status.message = message;
                    state.status.can_play_now = false;
                }
                state.status.updated_at = now;
                true
            }
            Outcome::Failed(message) => {
                let mut state = session.state.lock();
                // A film that already plays from disk is not failed by what happens to its request.
                if !state.playing {
                    state.status.phase = WatchPhase::Failed;
                    state.status.message = message;
                    state.status.can_play_now = false;
                }
                state.status.updated_at = now;
                false
            }
            Outcome::Play { source, complete } => {
                {
                    let mut state = session.state.lock();
                    if complete {
                        state.status.buffer_progress = 1.0;
                        state.status.download_progress = 1.0;
                        state.status.download_rate = 0;
                        state.status.warning.clear();
                        (state.status.starts_in_seconds, state.status.starts_at) = (None, None);
                        (state.status.completes_in_seconds, state.status.completes_at) = (None, None);
                    }
                }
                self.play(session, &source).await;
                !complete && !session.state.lock().playing
            }
            Outcome::Download { download, torrent, file_index, path } => self.follow(session, *download, torrent, file_index, path).await,
        }
    }

    async fn examine(&self, session: &Arc<Session>, request: &MediaRequest) -> Outcome {
        let service = &self.inner.service;
        let vpn = || {
            let reason = self.inner.gate.closed_reason();
            Outcome::Wait(WatchPhase::WaitingVpn, if reason.trim().is_empty() { "Waiting for the VPN.".to_string() } else { reason })
        };
        match request.status {
            RequestStatus::Requested | RequestStatus::Searching => {
                if self.inner.gate.net().is_none() {
                    return vpn();
                }
                {
                    let mut state = session.state.lock();
                    if state.search_after.is_some_and(|after| self.now() < after) {
                        return Outcome::Wait(WatchPhase::Searching, UNREACHABLE.to_string());
                    }
                    state.status.phase = WatchPhase::Searching;
                    state.status.message = "Looking for the best release.".to_string();
                }
                return match service.acquire_best_release(&request.id, "system:watch", true).await {
                    Ok(_) => Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string()),
                    Err(AppError::VpnClosed(_)) => vpn(),
                    // The session looks again by itself.
                    Err(AppError::Unreachable(_)) => {
                        session.state.lock().search_after = Some(self.now() + chrono::Duration::seconds(15));
                        Outcome::Wait(WatchPhase::Searching, UNREACHABLE.to_string())
                    }
                    Err(AppError::NotConfigured) => Outcome::Failed("No download sources are set up.".to_string()),
                    Err(error) => Outcome::Failed(sentence(&error.to_string())),
                };
            }
            RequestStatus::Failed => return Outcome::Failed(if request.error.is_empty() { "The download failed.".to_string() } else { sentence(&request.error) }),
            RequestStatus::Cancelled => return Outcome::Failed("The request was cancelled.".to_string()),
            RequestStatus::ReleaseSelected => return Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string()),
            RequestStatus::AwaitingVpn if self.inner.gate.net().is_none() => return vpn(),
            _ => {}
        }
        let download = match service.store().get_download_for_request(request.id.clone()).await {
            Ok(download) => download,
            Err(AppError::NotFound) => return Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string()),
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        if session.state.lock().swarm_seeders.is_none() {
            let seeders = service.torrent_source(&download.candidate_id).await.map_or(-1, |candidate| candidate.seeders);
            let mut state = session.state.lock();
            state.swarm_seeders = Some(seeders);
            state.status.swarm_seeders = (seeders >= 0).then_some(seeders);
        }
        let main = download.files.iter().filter(|file| file.selected && is_video(&file.path)).max_by_key(|file| file.length);
        match download.state {
            DownloadState::Failed | DownloadState::Cancelled => {
                Outcome::Failed(if download.error.is_empty() { "The download failed.".to_string() } else { sentence(&download.error) })
            }
            DownloadState::PausedVpn => vpn(),
            DownloadState::FetchingMetadata => Outcome::Wait(WatchPhase::Preparing, "Finding people who share this film.".to_string()),
            DownloadState::Completed | DownloadState::SeedStopped => match main {
                Some(file) if !download.download_path.is_empty() => {
                    let path = file.path.split('/').fold(PathBuf::from(&download.download_path), |path, part| path.join(part));
                    // After seeding only the copy in the library is left.
                    let library = match service.store().get_media_import_for_download(download.id.clone()).await {
                        Ok(import) => import.files.into_iter().find(|linked| linked.linked && linked.download_file_id == file.id).map(|linked| PathBuf::from(linked.destination_path)),
                        Err(_) => None,
                    };
                    if let Some(path) = [Some(path), library].into_iter().flatten().find(|path| path.is_file()) {
                        Outcome::Play { source: path.to_string_lossy().into_owned(), complete: true }
                    } else {
                        Outcome::Failed("The film is in the library; play it from there.".to_string())
                    }
                }
                _ => Outcome::Failed("The downloaded film could not be found.".to_string()),
            },
            DownloadState::Downloading => {
                let Some(torrent) = self.inner.supervisor.torrent(&download.id).await else {
                    return Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string());
                };
                let Some(path) = main.map(|file| file.path.clone()) else {
                    return Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string());
                };
                match torrent.files().into_iter().find(|file| file.path == path) {
                    Some(file) => Outcome::Download { download: Box::new(download), torrent, file_index: file.index, path },
                    None => Outcome::Wait(WatchPhase::Preparing, "Starting the download.".to_string()),
                }
            }
        }
    }

    /// The film is downloading: steer it, measure it and play it when it is time.
    async fn follow(&self, session: &Arc<Session>, download: Download, torrent: Arc<dyn RuntimeTorrent>, file_index: usize, path: String) -> bool {
        let now = self.now();
        if session.state.lock().runtime_seconds.is_none() {
            let seconds = self.runtime_seconds(&download).await;
            session.state.lock().runtime_seconds = Some(seconds);
        }
        let Some(file) = torrent.files().into_iter().find(|file| file.index == file_index) else { return true };
        let length = file.length.max(0) as u64;
        let have = (file.bytes_completed.max(0) as u64).min(length);
        let stats = torrent.stats();
        let play = {
            let mut state = session.state.lock();
            // Until the player reads, the session keeps the download at the start of the film.
            if !state.playing {
                torrent.stream_from(file_index, 0);
            }
            state.source = Some(StreamSource { torrent: torrent.clone(), file_index, length, path });
            state.samples.push_back((now, stats.bytes_read));
            // The oldest sample kept is the last one before the window, so a pause between looks does not empty it.
            while state.samples.get(1).is_some_and(|(at, _)| (now - *at).num_seconds() >= RATE_WINDOW) {
                state.samples.pop_front();
            }
            let (since, bytes) = *state.samples.front().expect("a sample was just added");
            let span = (now - since).num_milliseconds();
            let rate = if span >= 3_000 { ((stats.bytes_read - bytes).max(0) as f64 * 1000.0 / span as f64) as u64 } else { download.download_rate.max(0) as u64 };
            let warming_up = span < WARM_UP * 1000;
            let tail = TAIL.min(length);
            let buffered = torrent.available_from(file_index, 0);
            let plan = plan(StreamInputs {
                file_bytes: length,
                have_bytes: have,
                buffered_bytes: buffered,
                tail_ready: torrent.available_from(file_index, length - tail) >= tail,
                rate,
                runtime_seconds: state.runtime_seconds.unwrap_or(0),
                warming_up,
            });
            let swarm = state.swarm_seeders.filter(|seeders| *seeders >= 0);
            let low_seeders = if warming_up { swarm.is_some_and(|seeders| seeders < FEW_SEEDERS) } else { stats.connected_seeders < FEW_SEEDERS };
            let playing = state.playing;
            let status = &mut state.status;
            status.total_bytes = length;
            status.completed_bytes = have;
            status.download_progress = if length > 0 { have as f64 / length as f64 } else { 0.0 };
            status.buffer_progress = plan.buffer_progress;
            status.download_rate = rate;
            status.bitrate = plan.bitrate;
            status.seeders = stats.connected_seeders;
            status.peers = stats.active_peers;
            status.low_seeders = low_seeders;
            let at = |seconds: Option<u64>| seconds.filter(|seconds| *seconds > 0).map(|seconds| now + chrono::Duration::seconds(seconds.min(i32::MAX as u64) as i64));
            (status.starts_in_seconds, status.starts_at) = (plan.starts_in, at(plan.starts_in));
            (status.completes_in_seconds, status.completes_at) = (plan.completes_in, at(plan.completes_in));
            status.updated_at = now;
            status.can_play_now = !playing && buffered > 0;
            let sharing = match stats.connected_seeders {
                0 => "Nobody with the whole film is connected".to_string(),
                1 => "Only one person is sharing this film".to_string(),
                few if few < FEW_SEEDERS => format!("Only {few} people are sharing this film"),
                _ => "The download is slower than the film plays".to_string(),
            };
            let (phase, message, warning) = match plan.verdict {
                Verdict::Complete | Verdict::Ready => (WatchPhase::Ready, "Ready to play.".to_string(), String::new()),
                Verdict::Buffering => {
                    let message = match plan.starts_in.filter(|_| !warming_up) {
                        Some(seconds) => format!("Getting ready to play, {} to go.", about(seconds)),
                        None => "Getting ready to play.".to_string(),
                    };
                    (WatchPhase::Buffering, message, String::new())
                }
                Verdict::Slow => {
                    let wait = plan.starts_in.unwrap_or(0);
                    let whole = plan.completes_in.map(|seconds| format!(" The whole film arrives in {}.", about(seconds))).unwrap_or_default();
                    (
                        WatchPhase::Slow,
                        format!("It is better to wait: the film can play in one go in {}.", about(wait)),
                        format!("{sharing}, so streaming now would keep pausing. It can play in one go in {}.{whole}", about(wait)),
                    )
                }
                Verdict::Stalled => (
                    WatchPhase::Stalled,
                    "Nothing is arriving right now.".to_string(),
                    format!("{sharing}, and nothing is arriving right now. There is no telling yet when the film can play."),
                ),
            };
            let ready = matches!(plan.verdict, Verdict::Complete | Verdict::Ready);
            let screen = self.inner.screen.lock().is_some();
            if state.playing {
                state.status.phase = WatchPhase::Playing;
                state.status.message = "Playing.".to_string();
                // The viewer chose to play; a warning now would only repeat what they were told.
                state.status.warning = if state.force && !ready { warning } else { String::new() };
                false
            } else {
                state.status.phase = phase;
                state.status.message = message;
                state.status.warning = warning;
                screen && (state.force || (ready && state.status.auto_play))
            }
        };
        if play {
            let screen = self.inner.screen.lock().clone();
            if let Some(screen) = screen {
                self.play(session, &screen.stream_url(&session.token)).await;
            }
        }
        // Keep reporting until the file is whole; after that the status no longer changes.
        session.state.lock().status.phase != WatchPhase::Failed && have < length
    }

    async fn play(&self, session: &Arc<Session>, source: &str) {
        let Some(screen) = self.inner.screen.lock().clone() else {
            let mut state = session.state.lock();
            state.status.phase = WatchPhase::Ready;
            state.status.message = "Ready to play.".to_string();
            return;
        };
        let title = session.state.lock().status.title.clone();
        let played = screen.play(source, &title).await;
        let mut state = session.state.lock();
        state.status.can_play_now = false;
        state.status.updated_at = self.now();
        match played {
            Ok(()) => {
                state.playing = true;
                state.status.phase = WatchPhase::Playing;
                state.status.message = "Playing.".to_string();
            }
            Err(error) => {
                state.force = false;
                state.status.phase = WatchPhase::Failed;
                state.status.message = format!("The player could not start: {error}");
            }
        }
    }

    /// Running time from the catalog; zero when it is not known.
    async fn runtime_seconds(&self, download: &Download) -> u64 {
        let Ok(request) = self.inner.service.get_request(&download.request_id).await else { return 0 };
        if request.media.media_type != MediaType::Movie {
            // Episode lengths are not in the catalog; most are well under an hour.
            return 50 * 60;
        }
        let details = tokio::time::timeout(Duration::from_secs(4), self.inner.service.catalog_details(request.media.media_type, &request.media.id)).await;
        details.ok().and_then(Result::ok).map_or(0, |details| details.runtime_minutes.max(0) as u64 * 60)
    }

    /// Looks at the request once more, as the session's own loop does every second.
    #[cfg(test)]
    pub(crate) async fn step_now(&self) -> WatchStatus {
        let session = self.inner.current.lock().clone().expect("a watch session");
        self.step(&session).await;
        session.state.lock().status.clone()
    }

    #[cfg(test)]
    pub(crate) fn token(&self) -> String {
        self.inner.current.lock().as_ref().expect("a watch session").token.clone()
    }

    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: Clock, interval: Duration) -> Self {
        let inner = Arc::get_mut(&mut self.inner).expect("watcher is not shared yet");
        inner.clock = clock;
        inner.interval = interval;
        self
    }
}

/// Engine and store reasons are lower-case fragments; show them as a sentence.
fn sentence(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    let mut chars = reason.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => "The download failed.".to_string(),
    }
}
