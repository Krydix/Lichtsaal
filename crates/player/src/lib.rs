//! Built-in player.
//!
//! libmpv does demuxing, decoding (hardware-accelerated where possible),
//! audio output, sync, subtitles and network streams. This crate exposes the
//! handful of operations the app needs and hands decoded frames to the UI as
//! plain BGRA buffers, so the UI toolkit never talks to libmpv itself.

mod ffi;

use std::{
    ffi::{CStr, CString, c_void},
    os::raw::c_int,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde::Serialize;

struct Handle(*mut ffi::mpv_handle);
// libmpv's client API is thread-safe for a single handle.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

struct RenderCtx(*mut ffi::mpv_render_context);
// Rendering is serialized by the mutex that owns this value.
unsafe impl Send for RenderCtx {}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: i64,
    /// "audio" or "sub".
    pub kind: String,
    pub title: String,
    pub language: String,
    pub selected: bool,
    pub forced: bool,
    pub default: bool,
    pub hearing_impaired: bool,
    pub visual_impaired: bool,
    pub channels: i64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    /// False when nothing is loaded.
    pub active: bool,
    pub paused: bool,
    pub buffering: bool,
    pub title: String,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub width: i64,
    pub height: i64,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    Loaded,
    /// Playback reached the end of the file on its own.
    Finished,
    Failed(String),
}

type EventListener = Box<dyn Fn(PlayerEvent) + Send + Sync>;

struct Inner {
    handle: Handle,
    wait_for_presentation: bool,
    render: Mutex<Option<RenderCtx>>,
    frame_ready: Arc<AtomicBool>,
    redraw: AtomicBool,
    on_frame: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    listeners: Mutex<Vec<EventListener>>,
    finished: AtomicBool,
    failure: Mutex<Option<String>>,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

fn check(code: c_int, what: &str) -> Result<()> {
    if code >= 0 {
        return Ok(());
    }
    let message = unsafe { CStr::from_ptr(ffi::mpv_error_string(code)) }.to_string_lossy().into_owned();
    Err(anyhow!("{what}: {message}"))
}

fn cstr(value: &str) -> Result<CString> {
    CString::new(value).map_err(|_| anyhow!("text contains a NUL byte"))
}

// mpv 0.38 inserted a playlist index before the per-file options.
// Ubuntu 24.04 still ships 0.37. Keep the options as a single argument.
fn loadfile_args<'a>(version: &str, source: &'a str, options: &'a str) -> Vec<&'a str> {
    let version = version.trim().trim_start_matches("mpv ").trim_start_matches('v');
    let legacy = version.strip_prefix("0.")
        .and_then(|v| v.split('.').next()?.parse::<u32>().ok())
        .is_some_and(|minor| minor < 38);
    if legacy {
        vec!["loadfile", source, "replace", options]
    } else {
        vec!["loadfile", source, "replace", "-1", options]
    }
}

#[test]
fn loadfile_preserves_options_across_mpv_versions() {
    let source = "/Movies/Film 01.mkv";
    let options = "start=15.000,force-media-title=%4%a, b,audio-file=%13%https://a/b,c";
    for version in ["mpv 0.37.0", "mpv v0.37.0-1ubuntu4", "0.36.0"] {
        assert_eq!(loadfile_args(version, source, options), ["loadfile", source, "replace", options]);
    }
    for version in ["mpv 0.38.0", "mpv v0.42.0", "mpv 1.0.0", "mpv git-HEAD", ""] {
        assert_eq!(loadfile_args(version, source, options), ["loadfile", source, "replace", "-1", options]);
    }
}

impl Player {
    pub fn new() -> Result<Self> {
        Self::create(true)
    }

    /// Headless measurements must exclude mpv's wait for the presentation
    /// timestamp. Never use this for A/V playback.
    pub fn for_render_benchmark() -> Result<Self> {
        Self::create(false)
    }

    fn create(wait_for_presentation: bool) -> Result<Self> {
        let raw = unsafe { ffi::mpv_create() };
        if raw.is_null() {
            bail!("libmpv could not be started");
        }
        let handle = Handle(raw);
        let option = |name: &str, value: &str| -> Result<()> {
            let (name_c, value_c) = (cstr(name)?, cstr(value)?);
            check(unsafe { ffi::mpv_set_option_string(handle.0, name_c.as_ptr(), value_c.as_ptr()) }, name)
        };
        // Frames go to the app's own surface; mpv never opens a window.
        option("vo", "libmpv")?;
        option("hwdec", "auto-copy")?;
        option("idle", "yes")?;
        option("keep-open", "no")?;
        option("input-default-bindings", "no")?;
        option("input-vo-keyboard", "no")?;
        option("osc", "no")?;
        option("terminal", "no")?;
        option("ytdl", "no")?;
        option("audio-display", "no")?;
        if wait_for_presentation {
            option("sub-auto", "fuzzy")?;
        } else {
            option("audio", "no")?;
            option("sub-auto", "no")?;
        }
        option("cache", "yes")?;
        // Buffer far ahead on network streams so skips land in data already here.
        option("demuxer-max-bytes", "400MiB")?;
        option("demuxer-max-back-bytes", "100MiB")?;
        option("demuxer-seekable-cache", "yes")?;
        check(unsafe { ffi::mpv_initialize(handle.0) }, "initialize libmpv")?;

        let inner = Arc::new(Inner {
            handle,
            wait_for_presentation,
            render: Mutex::new(None),
            frame_ready: Arc::new(AtomicBool::new(false)),
            redraw: AtomicBool::new(false),
            on_frame: Mutex::new(None),
            listeners: Mutex::new(Vec::new()),
            finished: AtomicBool::new(false),
            failure: Mutex::new(None),
            closed: AtomicBool::new(false),
        });
        // A weak reference lets the player shut down when its last owner goes away.
        let events = Arc::downgrade(&inner);
        thread::Builder::new().name("player-events".into()).spawn(move || event_loop(events))?;
        Ok(Self { inner })
    }

    fn command(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|arg| cstr(arg)).collect::<Result<_>>()?;
        let mut pointers: Vec<*const std::os::raw::c_char> = owned.iter().map(|arg| arg.as_ptr()).collect();
        pointers.push(ptr::null());
        check(unsafe { ffi::mpv_command(self.inner.handle.0, pointers.as_mut_ptr()) }, args[0])
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        let (name_c, value_c) = (cstr(name)?, cstr(value)?);
        check(unsafe { ffi::mpv_set_property_string(self.inner.handle.0, name_c.as_ptr(), value_c.as_ptr()) }, name)
    }

    fn text(&self, name: &str) -> Option<String> {
        let name = cstr(name).ok()?;
        let raw = unsafe { ffi::mpv_get_property_string(self.inner.handle.0, name.as_ptr()) };
        if raw.is_null() {
            return None;
        }
        let value = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { ffi::mpv_free(raw as *mut c_void) };
        Some(value)
    }

    fn number(&self, name: &str) -> Option<f64> {
        let name = cstr(name).ok()?;
        let mut value = 0f64;
        let code = unsafe { ffi::mpv_get_property(self.inner.handle.0, name.as_ptr(), ffi::FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void) };
        (code >= 0).then_some(value)
    }

    fn integer(&self, name: &str) -> Option<i64> {
        let name = cstr(name).ok()?;
        let mut value = 0i64;
        let code = unsafe { ffi::mpv_get_property(self.inner.handle.0, name.as_ptr(), ffi::FORMAT_INT64, &mut value as *mut i64 as *mut c_void) };
        (code >= 0).then_some(value)
    }

    fn flag(&self, name: &str) -> Option<bool> {
        let name = cstr(name).ok()?;
        let mut value: c_int = 0;
        let code = unsafe { ffi::mpv_get_property(self.inner.handle.0, name.as_ptr(), ffi::FORMAT_FLAG, &mut value as *mut c_int as *mut c_void) };
        (code >= 0).then_some(value != 0)
    }

    /// Starts playing a local file path or an http(s) URL. `audio_url` adds a
    /// separate audio stream, which YouTube uses for its higher qualities.
    pub fn play(&self, source: &str, title: Option<&str>, start_seconds: f64, audio_url: Option<&str>) -> Result<()> {
        let local = std::path::Path::new(source).is_absolute();
        if !local && !source.starts_with("http://") && !source.starts_with("https://") {
            bail!("only local files and http(s) streams can be played");
        }
        // Do not carry a manually selected numeric track into a different file.
        let tracks = if self.inner.wait_for_presentation {
            "aid=auto,sid=auto,sub-scale=1,sub-delay=0"
        } else {
            // Per-file selection overrides mpv's initialization options.
            "aid=no,sid=no"
        };
        let mut options = vec![tracks.to_string()];
        self.inner.finished.store(false, Ordering::Release);
        self.inner.failure.lock().take();
        if start_seconds > 0.0 {
            options.push(format!("start={start_seconds:.3}"));
        }
        if let Some(title) = title {
            // %n% length prefix keeps commas and quotes in titles from being parsed as options.
            options.push(format!("force-media-title=%{}%{title}", title.len()));
        }
        if let Some(audio) = audio_url {
            if !audio.starts_with("http://") && !audio.starts_with("https://") {
                bail!("the audio stream must be an http(s) URL");
            }
            options.push(format!("audio-file=%{}%{audio}", audio.len()));
        }
        self.set("pause", "no")?;
        let version = self.text("mpv-version").unwrap_or_default();
        self.command(&loadfile_args(&version, source, &options.join(",")))
    }

    pub fn stop(&self) -> Result<()> {
        self.command(&["stop"])
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.set("pause", if paused { "yes" } else { "no" })
    }

    pub fn seek_to(&self, seconds: f64) -> Result<()> {
        self.command(&["seek", &format!("{:.3}", seconds.max(0.0)), "absolute"])
    }

    /// A quick seek to the nearest keyframe, for previews while the position is dragged.
    pub fn scrub_to(&self, seconds: f64) -> Result<()> {
        self.command(&["seek", &format!("{:.3}", seconds.max(0.0)), "absolute+keyframes"])
    }

    pub fn seek_by(&self, seconds: f64) -> Result<()> {
        self.command(&["seek", &format!("{seconds:.3}"), "relative"])
    }

    pub fn set_volume(&self, percent: f64) -> Result<()> {
        self.set("volume", &format!("{:.0}", percent.clamp(0.0, 130.0)))
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.set("mute", if muted { "yes" } else { "no" })
    }

    /// `None` turns the track type off (only meaningful for subtitles).
    /// Initial choice while the library reads the track list and applies
    /// any explicit per-series, preferred or known original language.
    pub fn prefer_audio(&self, locale: &str) -> Result<()> {
        self.set("alang", locale.split(['-', '_']).next().unwrap_or("en"))
    }

    pub fn select_track(&self, kind: &str, id: Option<i64>) -> Result<()> {
        let property = match kind {
            "audio" => "aid",
            "sub" => "sid",
            _ => bail!("unknown track type"),
        };
        self.set(property, &id.map(|id| id.to_string()).unwrap_or_else(|| "no".into()))
    }

    pub fn take_finished(&self) -> bool {
        self.inner.finished.swap(false, Ordering::AcqRel)
    }
    /// Why the last video could not be played (on), once.
    pub fn take_failure(&self) -> Option<String> {
        self.inner.failure.lock().take()
    }
    pub fn subtitle_size(&self) -> f64 {
        self.number("sub-scale").unwrap_or(1.)
    }
    pub fn subtitle_delay(&self) -> f64 {
        self.number("sub-delay").unwrap_or(0.)
    }
    pub fn set_subtitle_size(&self, scale: f64) -> Result<()> {
        if ![0.8, 1., 1.3].contains(&scale) {
            bail!("Invalid subtitle size");
        }
        self.set("sub-scale", &scale.to_string())
    }
    pub fn set_subtitle_delay(&self, seconds: f64) -> Result<()> {
        if !(-10.0..=10.0).contains(&seconds) {
            bail!("Subtitle delay must be within ten seconds");
        }
        self.set("sub-delay", &seconds.to_string())
    }

    pub fn set_speed(&self, speed: f64) -> Result<()> {
        if !(0.25..=3.0).contains(&speed) {
            bail!("Choose a speed between 0.25 and 3.");
        }
        self.set("speed", &speed.to_string())
    }

    pub fn speed(&self) -> f64 {
        self.number("speed").unwrap_or(1.0)
    }

    pub fn state(&self) -> PlayerState {
        self.read_state(true)
    }

    /// Track metadata is read on demand by the options panel, never per frame.
    pub fn playback(&self) -> PlayerState {
        self.read_state(false)
    }

    fn read_state(&self, include_tracks: bool) -> PlayerState {
        let active = self.flag("idle-active").map(|idle| !idle).unwrap_or(false);
        let mut tracks = Vec::new();
        if active && include_tracks {
            for index in 0..self.integer("track-list/count").unwrap_or(0).min(64) {
                let field = |name: &str| self.text(&format!("track-list/{index}/{name}")).unwrap_or_default();
                let kind = field("type");
                if kind == "audio" || kind == "sub" {
                    tracks.push(Track {
                        id: self.integer(&format!("track-list/{index}/id")).unwrap_or(0),
                        kind,
                        title: field("title"),
                        language: field("lang"),
                        forced: field("forced") == "yes",
                        default: field("default") == "yes",
                        hearing_impaired: field("hearing-impaired") == "yes",
                        visual_impaired: field("visual-impaired") == "yes",
                        channels: self.integer(&format!("track-list/{index}/demux-channel-count")).unwrap_or(0),
                        selected: self.flag(&format!("track-list/{index}/selected")).unwrap_or(false),
                    });
                }
            }
        }
        PlayerState {
            active,
            paused: self.flag("pause").unwrap_or(false),
            buffering: self.flag("paused-for-cache").unwrap_or(false) || self.flag("seeking").unwrap_or(false),
            title: if active { self.text("media-title").unwrap_or_default() } else { String::new() },
            position: self.number("time-pos").unwrap_or(0.0),
            duration: self.number("duration").unwrap_or(0.0),
            volume: self.number("volume").unwrap_or(100.0),
            muted: self.flag("mute").unwrap_or(false),
            width: self.integer("dwidth").unwrap_or(0),
            height: self.integer("dheight").unwrap_or(0),
            tracks,
        }
    }

    /// Diagnostic text properties (audio device, codec and so on).
    pub fn property(&self, name: &str) -> Option<String> {
        self.text(name)
    }

    pub fn on_event(&self, listener: impl Fn(PlayerEvent) + Send + Sync + 'static) {
        self.inner.listeners.lock().push(Box::new(listener));
    }

    /// Enables frame output. `on_frame` is called from an mpv thread whenever
    /// a new frame can be drawn; it must only schedule a redraw.
    pub fn enable_video(&self, on_frame: impl Fn() + Send + Sync + 'static) -> Result<()> {
        let mut render = self.inner.render.lock();
        if render.is_some() {
            *self.inner.on_frame.lock() = Some(Box::new(on_frame));
            return Ok(());
        }
        let api = cstr("sw")?;
        let mut params = [
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        let mut context = ptr::null_mut();
        check(unsafe { ffi::mpv_render_context_create(&mut context, self.inner.handle.0, params.as_mut_ptr()) }, "create video output")?;
        *self.inner.on_frame.lock() = Some(Box::new(on_frame));
        unsafe extern "C" fn updated(data: *mut c_void) {
            let inner = unsafe { &*(data as *const Inner) };
            inner.frame_ready.store(true, Ordering::Release);
            if let Some(callback) = inner.on_frame.lock().as_ref() {
                callback();
            }
        }
        // The callback borrows `Inner`, which outlives the render context: the
        // context is freed in `Inner::drop` before the allocation goes away.
        unsafe { ffi::mpv_render_context_set_update_callback(context, Some(updated), Arc::as_ptr(&self.inner) as *mut c_void) };
        *render = Some(RenderCtx(context));
        Ok(())
    }

    /// Draws the current frame as BGRA (alpha forced opaque) into `buffer`,
    /// which must hold `width * height * 4` bytes. Returns false when there
    /// was no new frame since the last call.
    pub fn render_frame(&self, buffer: &mut [u8], width: usize, height: usize) -> Result<bool> {
        self.render_strided(buffer, width, height, width.saturating_mul(4))
    }

    pub fn render_strided(&self, buffer: &mut [u8], width: usize, height: usize, stride: usize) -> Result<bool> {
        if !self.render_bgr0(buffer, width, height, stride)? {
            return Ok(false);
        }
        for pixel in buffer[..stride * height].as_chunks_mut::<4>().0 {
            pixel[3] = 0xFF;
        }
        Ok(true)
    }

    /// The fourth byte is padding, not alpha. Consumers that ignore it can
    /// skip an extra CPU pass over every pixel in a decoded frame.
    pub fn render_bgr0(&self, buffer: &mut [u8], width: usize, height: usize, mut stride: usize) -> Result<bool> {
        let render = self.inner.render.lock();
        let Some(context) = render.as_ref() else { bail!("video output is not enabled") };
        if width == 0
            || height == 0
            || width > 16384
            || height > 16384
            || stride < width * 4
            || !stride.is_multiple_of(4)
            || stride > buffer.len() / height
        {
            bail!("frame buffer is too small");
        }
        self.inner.frame_ready.store(false, Ordering::Release);
        let again = self.inner.redraw.swap(false, Ordering::AcqRel);
        if unsafe { ffi::mpv_render_context_update(context.0) } & ffi::RENDER_UPDATE_FRAME == 0 && !again {
            return Ok(false);
        }
        let format = cstr("bgr0")?;
        let mut size = [width as c_int, height as c_int];
        let mut wait = c_int::from(self.inner.wait_for_presentation);
        let mut params = [
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: ptr::from_mut(&mut wait).cast() },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_SW_STRIDE, data: &mut stride as *mut usize as *mut c_void },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_SW_POINTER, data: buffer.as_mut_ptr() as *mut c_void },
            ffi::mpv_render_param { kind: ffi::RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        check(unsafe { ffi::mpv_render_context_render(context.0, params.as_mut_ptr()) }, "render frame")?;
        Ok(true)
    }

    /// Forgets a pending frame that will not be drawn, such as the last one after a stop.
    pub fn discard_frame(&self) {
        self.inner.redraw.store(false, Ordering::Release);
        self.inner.frame_ready.store(false, Ordering::Release);
    }

    pub fn has_new_frame(&self) -> bool {
        self.inner.frame_ready.load(Ordering::Acquire) || self.inner.redraw.load(Ordering::Acquire)
    }

    /// Asks for the current picture once more, for example at another size.
    pub fn redraw(&self) {
        self.inner.redraw.store(true, Ordering::Release);
    }
}

fn event_loop(weak: std::sync::Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        if inner.closed.load(Ordering::Acquire) {
            return;
        }
        let event = unsafe { &*ffi::mpv_wait_event(inner.handle.0, 0.5) };
        let notice = match event.event_id {
            ffi::EVENT_NONE => continue,
            ffi::EVENT_SHUTDOWN => return,
            ffi::EVENT_FILE_LOADED => {
                inner.finished.store(false, Ordering::Release);
                PlayerEvent::Loaded
            }
            ffi::EVENT_END_FILE if !event.data.is_null() => {
                let end = unsafe { &*(event.data as *const ffi::mpv_event_end_file) };
                match end.reason {
                    ffi::END_FILE_EOF => {
                        inner.finished.store(true, Ordering::Release);
                        PlayerEvent::Finished
                    }
                    ffi::END_FILE_ERROR => {
                        let message = unsafe { CStr::from_ptr(ffi::mpv_error_string(end.error)) }.to_string_lossy().into_owned();
                        *inner.failure.lock() = Some(message.clone());
                        PlayerEvent::Failed(message)
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        for listener in inner.listeners.lock().iter() {
            listener(notice.clone());
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(context) = self.render.lock().take() {
            unsafe { ffi::mpv_render_context_free(context.0) };
        }
        unsafe {
            ffi::mpv_wakeup(self.handle.0);
            ffi::mpv_terminate_destroy(self.handle.0);
        }
    }
}
