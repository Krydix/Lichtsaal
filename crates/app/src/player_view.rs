//! Video surface plus transport controls for the built-in player.

use crate::desktop::{Desktop, Event, Services};
use crate::frames::{self, Picture, Update};
use crate::pairing::{self, Camera, Card};
use lichtsaal_server::screen::Page;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::{cell::Cell, rc::Rc};
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, Div, StyledImage, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Point, RenderImage, Window, div, img,
    prelude::*, px, rgb, rgba,
};
use image::{Frame, RgbaImage};
use player::{Player, PlayerState};
use smallvec::smallvec;

const BAR_HEIGHT: f32 = 56.0;
const BAR_PADDING: f32 = 16.0;
/// How long the play bar stays up after the last mouse or key activity while playing.
const BAR_LINGER: Duration = Duration::from_secs(3);
/// How long a short message such as the new volume stays on screen.
const NOTICE_LINGER: Duration = Duration::from_secs(2);
/// Fewest milliseconds between preview seeks while the position is dragged.
const SCRUB_INTERVAL: Duration = Duration::from_millis(90);
/// How long a value set from the bar is shown before the player's polled
/// state takes over again, which arrives only a few times a second.
const SETTLE: Duration = Duration::from_millis(900);

/// The position being dragged on the progress track.
#[derive(Clone, Copy)]
struct Scrub {
    fraction: f32,
    /// When the last preview seek went out.
    sent: Option<Instant>,
    /// The fraction of that preview, so a resting pointer sends nothing more.
    sent_fraction: f32,
}

impl Scrub {
    fn new(fraction: f32) -> Self {
        Self { fraction, sent: None, sent_fraction: -1. }
    }

    /// Follows the pointer and says where to preview, at most once per interval.
    fn follow(&mut self, fraction: f32, now: Instant) -> Option<f32> {
        self.fraction = fraction;
        let due = self.sent.is_none_or(|at| now.duration_since(at) >= SCRUB_INTERVAL);
        (due && (fraction - self.sent_fraction).abs() > f32::EPSILON).then(|| {
            self.sent = Some(now);
            self.sent_fraction = fraction;
            fraction
        })
    }
}

/// Where a button release seeks to. Only a drag that began on the track
/// seeks: a release after moving the window or clicking the picture does not.
fn release(scrub: Option<Scrub>, at: Option<f32>) -> Option<f32> {
    let mut scrub = scrub?;
    if let Some(fraction) = at {
        scrub.fraction = fraction;
    }
    Some(scrub.fraction)
}

/// A value set from the bar, shown at once until the player reports it.
fn settled(value: Option<(f64, Instant)>) -> Option<f64> {
    value.filter(|(_, at)| at.elapsed() < SETTLE).map(|(v, _)| v)
}

/// How much of the volume step ending at `top` is lit, so the meter moves
/// continuously instead of in steps of five.
fn step_fill(level: f64, top: f64, step: f64) -> f32 {
    ((level - (top - step)) / step).clamp(0., 1.) as f32
}

fn fraction_in(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<f32> {
    let width = f32::from(bounds.size.width);
    (width > 0.).then(|| (f32::from(position.x - bounds.origin.x) / width).clamp(0., 1.))
}

/// Independent of playback activity, which is discarded on every idle frame.
#[derive(Default)]
struct ProjectorCursor {
    activation: Option<gpui::Subscription>,
    outside: bool,
    deadline: Option<Instant>,
    pending: bool,
    hidden: bool,
}

impl ProjectorCursor {
    fn wake(&mut self) {
        self.deadline = None;
        if self.hidden {
            self.hidden = false;
            show_pointer();
        }
    }

    fn time_left(&mut self, now: Instant) -> Duration {
        self.deadline.get_or_insert(now + BAR_LINGER).saturating_duration_since(now)
    }

    fn update(&mut self, eligible: bool, window: &mut Window, cx: &mut Context<PlayerView>) {
        self.activation.get_or_insert_with(|| {
            cx.observe_window_activation(window, |v, _, cx| {
                v.projector_cursor.wake();
                cx.notify();
            })
        });
        if !eligible {
            self.wake();
            return;
        }
        let delay = self.time_left(Instant::now());
        if delay.is_zero() {
            if !self.hidden {
                hide_pointer(window, cx);
                self.hidden = true;
            }
        } else if !self.pending {
            // Static and Reduce Motion scenes may not draw again. Keep at most
            // one wakeup scheduled, even through a burst of pointer events.
            self.pending = true;
            let timer = cx.background_executor().timer(delay);
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |v, cx| {
                    v.projector_cursor.pending = false;
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

#[cfg(target_os = "macos")]
fn set_pointer_hidden(hidden: bool) {
    // SAFETY: a class method taking one BOOL, called on the main thread.
    unsafe {
        let _: () = objc2::msg_send![objc2::class!(NSCursor), setHiddenUntilMouseMoves: hidden];
    }
}

/// Hides the pointer until the mouse moves.
#[cfg(target_os = "macos")]
fn hide_pointer(_: &mut Window, _: &mut gpui::App) {
    set_pointer_hidden(true);
}

/// The name of a key that no keyboard has.
const HIDE_POINTER: &str = "hide-pointer";

/// Hides the pointer until the mouse moves. GPUI does that by itself while
/// someone types and offers no other way, so this types nothing at all.
#[cfg(not(target_os = "macos"))]
fn hide_pointer(window: &mut Window, cx: &mut gpui::App) {
    if !cx.is_cursor_visible() {
        return;
    }
    window.defer(cx, |window, cx| {
        let keystroke = gpui::Keystroke {
            key: HIDE_POINTER.into(),
            key_char: Some(String::new()),
            ..Default::default()
        };
        let typed = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
        window.dispatch_event(gpui::PlatformInput::KeyDown(typed), cx);
    });
}

/// Elsewhere the pointer returns with the next movement.
fn show_pointer() {
    #[cfg(target_os = "macos")]
    set_pointer_hidden(false);
}

pub struct PlayerView {
    desktop: Option<gpui::Entity<Desktop>>,
    desktop_mode: bool,
    leaving_desktop: bool,
    preparing_desktop: Option<Instant>,
    desktop_frame: Option<Rc<crate::desktop::PageFrame>>,
    awake: Option<Awake>,
    browsing: bool,
    player: Option<Player>,
    error: Option<String>,
    projector: pairing::Projector,
    reel_clock: pairing::ReelClock,
    camera: Camera,
    projecting: Arc<AtomicBool>,
    window_pixels: Arc<frames::WindowPixels>,
    scene: Arc<crate::browse::Scene>,
    // Retain only the last presented picture or shared page. Playback and
    // sharing stop immediately, even while the camera is backing out.
    last_picture: Option<Picture>,
    last_share: Option<Arc<crate::browse::Scene>>,
    return_gray: Option<Arc<RenderImage>>,
    ghost_light: pairing::GhostLight,
    painted_art: Vec<Arc<RenderImage>>,
    /// Guest QR code, for opening the remote on a phone.
    code: Option<Arc<RenderImage>>,
    latest: Update,
    painted: Option<Arc<RenderImage>>,
    /// Last mouse movement or key press; the play bar hides once this is old enough.
    activity: Option<Instant>,
    /// Where the pointer last was, to tell real movement from re-sent positions.
    pointer: Option<Point<Pixels>>,
    projector_cursor: ProjectorCursor,
    bar_visible: bool,
    /// Where the left button went down on the picture; moving from there drags the window.
    drag_from: Option<Point<Pixels>>,
    /// When the mouse last moved. Someone at the computer gets the desktop
    /// controls, a way out of TV mode, while a remote keeps the screen minimal.
    pointer_at: Option<Instant>,
    /// Where the progress track and the volume meter were last drawn, so a
    /// press anywhere on them maps to a position.
    track: Rc<Cell<Option<Bounds<Pixels>>>>,
    meter: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The left button went down on the volume meter and is still held.
    adjusting_volume: bool,
    /// The left button went down on the progress track and is still held.
    scrub: Option<Scrub>,
    /// The volume and position last set from the bar, shown until the player catches up.
    volume_set: Option<(f64, Instant)>,
    seek_set: Option<(f64, Instant)>,
    /// The state at the last draw and when it was taken, to spot changes made from the remote.
    seen: Option<(PlayerState, Instant)>,
    /// A short message over the picture: the new volume, or a command that failed.
    notice: Option<(String, Instant)>,
    pub focus: FocusHandle,
}

/// Renders `text` as a QR code: black ink on a transparent four-module quiet zone.
fn qr_image(text: &str) -> Option<Arc<RenderImage>> {
    const SCALE: usize = 8;
    const BORDER: usize = 4;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let side = (modules + BORDER * 2) * SCALE;
    let mut pixels = vec![0u8; side * side * 4];
    for (index, colour) in code.to_colors().into_iter().enumerate() {
        if colour != qrcode::Color::Dark {
            continue;
        }
        let (column, row) = ((index % modules + BORDER) * SCALE, (index / modules + BORDER) * SCALE);
        for y in row..row + SCALE {
            for x in column..column + SCALE {
                let offset = (y * side + x) * 4;
                pixels[offset + 3] = 255;
            }
        }
    }
    let buffer = RgbaImage::from_raw(side as u32, side as u32, pixels)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

pub(crate) fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{secs:02}") } else { format!("{minutes}:{secs:02}") }
}

use platform::Awake;

/// Where phones find this computer right now.
pub type PairingUrl = Arc<dyn Fn() -> Option<String> + Send + Sync>;
/// How often that is checked, for a laptop that changes networks.
const ADDRESS_INTERVAL: Duration = Duration::from_secs(5);

impl PlayerView {
    pub fn new(
        player: Option<Player>,
        error: Option<String>,
        pairing_url: Option<PairingUrl>,
        scene: Option<tokio::sync::watch::Receiver<crate::browse::Scene>>,
        services: Option<Services>,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let desktop_mode = services.as_ref().is_some_and(Services::starts_in_desktop);
        #[cfg(target_os = "macos")]
        let desktop_mode = services.as_ref().and_then(|s| s.restart.as_ref()).map_or(desktop_mode, |s| s.desktop);
        let diagnostics = frames::Diagnostics::default();
        let desktop = services.map(|services| {
            let desktop = cx.new(|cx| {
                let mut d = Desktop::new(services, focus.clone(), diagnostics.clone());
                d.restore_update_session();
                d.start_updates(cx);
                if desktop_mode { d.browse(cx); }
                d
            });
            cx.subscribe(&desktop, |view, _, event: &Event, cx| {
                match event {
                    Event::Theatre => {
                        view.desktop_mode = false;
                        view.browsing = false;
                        view.leaving_desktop = !view.latest.state.active;
                        // Start pointer tracking afresh, as if the pointer had just
                        // entered, so the next wiggle over the film brings back the
                        // desktop controls.
                        view.pointer = None;
                        view.drag_from = None;
                        view.adjusting_volume = false;
                        view.scrub = None;
                        view.projector_cursor.wake();
                    }
                    Event::Watch => view.browsing = false,
                    Event::Open(path) => {
                        if let Some(player) = &view.player {
                            match player.play(&path.to_string_lossy(), None, 0., None) {
                                Ok(()) => view.browsing = false,
                                Err(e) => view.notice = Some((e.to_string(), Instant::now())),
                            }
                        }
                    }
                    Event::Error(e) => view.notice = Some((e.clone(), Instant::now())),
                }
                cx.notify();
            })
            .detach();
            desktop
        });
        let mut address = pairing_url.as_ref().and_then(|url| url());
        let code = address.as_deref().and_then(qr_image);
        if let Some(url) = pairing_url {
            cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(ADDRESS_INTERVAL).await;
                    let find = url.clone();
                    let now = cx.background_executor().spawn(async move { find() }).await;
                    if now == address {
                        continue;
                    }
                    address = now;
                    let code = address.as_deref().and_then(qr_image);
                    if view.update(cx, |v: &mut Self, cx| { v.code = code; cx.notify(); }).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        if let Some(mut updates) = scene {
            cx.spawn(async move |view, cx| {
                while updates.changed().await.is_ok() {
                    let scene = updates.borrow_and_update().clone();
                    if view
                        .update(cx, |v: &mut Self, cx| {
                            v.scene = Arc::new(scene);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        let projecting = Arc::new(AtomicBool::new(true));
        let window_pixels = Arc::new(frames::WindowPixels::default());
        let mut error = error;
        if let Some(output) = player.clone() {
            match frames::start(output, projecting.clone(), window_pixels.clone(), diagnostics) {
                Ok(mut updates) => cx
                    .spawn(async move |view, cx| {
                        while updates.changed().await.is_ok() {
                            let update = updates.borrow_and_update().clone();
                            if view
                                .update(cx, |v: &mut Self, cx| {
                                    if let Some(problem) = &update.error {
                                        v.notice = Some((problem.clone(), Instant::now()));
                                    }
                                    if update.state.active != v.latest.state.active {
                                        v.browsing = false;
                                        if let Some(desktop) = &v.desktop {
                                            desktop.update(cx, |d, cx| {
                                                if v.desktop_mode {
                                                    d.playback_changed(update.state.active, cx);
                                                } else {
                                                    d.playing = update.state.active;
                                                }
                                                d.resume_pending_update(cx);
                                            });
                                        }
                                    }
                                    let playing = |state: &PlayerState| state.active && !state.paused;
                                    if playing(&update.state) != playing(&v.latest.state) {
                                        v.awake = playing(&update.state).then(Awake::start).flatten();
                                    }
                                    v.latest = update;
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach(),
                Err(problem) => error = Some(problem.to_string()),
            }
        }
        Self {
            desktop,
            desktop_mode,
            leaving_desktop: false,
            preparing_desktop: None,
            desktop_frame: None,
            awake: None,
            browsing: false,
            player,
            error,
            projector: Default::default(),
            reel_clock: Default::default(),
            camera: if desktop_mode { Camera::Inside } else { Camera::Home },
            projecting,
            window_pixels,
            scene: Default::default(),
            last_picture: None,
            last_share: None,
            return_gray: None,
            ghost_light: pairing::GhostLight::default(),
            painted_art: Vec::new(),
            code,
            latest: Update::default(),
            painted: None,
            activity: None,
            pointer: None,
            projector_cursor: ProjectorCursor::default(),
            bar_visible: true,
            drag_from: None,
            pointer_at: None,
            track: Rc::default(),
            meter: Rc::default(),
            adjusting_volume: false,
            scrub: None,
            volume_set: None,
            seek_set: None,
            seen: None,
            notice: None,
            focus,
        }
    }

    /// Brings the play bar back and restarts its hide countdown.
    fn wake(&mut self, cx: &mut Context<Self>) {
        self.projector_cursor.wake();
        self.activity = Some(Instant::now());
        if !self.bar_visible {
            cx.notify();
        }
    }

    /// True when the state changed in a way only a command explains: play/pause, volume,
    /// mute, or a seek. The remote drives the player directly, so this is how
    /// its input is noticed here.
    fn commanded(&self, state: &PlayerState) -> bool {
        let Some((before, at)) = &self.seen else { return false };
        let moved = state.position - before.position;
        let seeked = moved < -1.0 || moved > at.elapsed().as_secs_f64() * 4.0 + 2.0;
        state.active && before.active && state.title == before.title
            && (state.paused != before.paused
                || state.muted != before.muted
                || state.volume != before.volume
                || seeked)
    }

    /// Redraws once the pointer has rested long enough to hide the desktop
    /// controls, waiting again while it keeps moving.
    fn drop_rich_later(&self, after: Duration, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(after + Duration::from_millis(50));
        cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |v, cx| {
                let left = v.pointer_at.map(|at| BAR_LINGER.saturating_sub(at.elapsed()));
                match left {
                    Some(left) if !left.is_zero() => v.drop_rich_later(left, cx),
                    _ => cx.notify(),
                }
            });
        })
        .detach();
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The same position can arrive again after a redraw; only real movement counts.
        self.projector_cursor.outside = false;
        if self.pointer.replace(event.position) != Some(event.position) && !self.desktop_visible() {
            let was_rich = self.pointer_at.is_some_and(|at| at.elapsed() < BAR_LINGER);
            self.pointer_at = Some(Instant::now());
            self.wake(cx);
            // A paused film draws no new frames, so swap the bar for the desktop
            // controls now and drop them again once the pointer rests.
            if self.desktop.is_some() && !self.desktop_mode && !was_rich {
                cx.notify();
                self.drop_rich_later(BAR_LINGER, cx);
            }
        }
        if self.adjusting_volume {
            if event.pressed_button == Some(MouseButton::Left) {
                self.volume_at(event.position, cx);
            } else {
                self.adjusting_volume = false;
            }
        }
        if self.scrub.is_some() {
            if event.pressed_button == Some(MouseButton::Left) {
                self.scrub_at(event.position, cx);
            } else {
                // The release happened where this view could not see it.
                self.finish_scrub(None, cx);
            }
        }
        // The move starts on the first movement rather than on the press, so a double
        // click still arrives as one. The system then tracks the drag to its end itself.
        if let Some(from) = self.drag_from {
            if event.pressed_button != Some(MouseButton::Left) {
                self.drag_from = None;
            } else if from != event.position {
                self.drag_from = None;
                window.start_window_move();
            }
        }
    }

    fn stage_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(cx);
        if event.click_count == 2 {
            self.drag_from = None;
            window.toggle_fullscreen();
        } else if !window.is_fullscreen() {
            self.drag_from = Some(event.position);
        }
    }

    fn owns_pointer(window: &Window) -> bool {
        let (at, size) = (window.mouse_position(), window.viewport_size());
        window.is_window_active() && at.x >= px(0.) && at.y >= px(0.) && at.x < size.width && at.y < size.height
    }

    fn show_desktop(&mut self, tracks: bool, cx: &mut Context<Self>) {
        if let Some(desktop) = &self.desktop {
            show_pointer();
            self.projector.skip_intro();
            self.drag_from = None;
            if !self.desktop_mode {
                desktop.read(cx).remember_mode(true);
                if matches!(self.camera, Camera::Home) {
                    self.preparing_desktop = Some(Instant::now());
                }
            }
            self.leaving_desktop = false;
            self.desktop_mode = true;
            self.browsing = self.latest.state.active;
            desktop.update(cx, |d, cx| {
                d.playing = self.latest.state.active;
                if tracks {
                    d.tracks(cx);
                } else {
                    d.browse(cx);
                }
            });
            cx.notify();
        }
    }

    /// An assistant's page is on the TV. Playback always wins the screen.
    fn assistant_page(&self) -> bool {
        let display = &self.scene.display;
        display.assistant && display.page.is_some() && !self.latest.state.active
    }

    fn desktop_visible(&self) -> bool {
        self.desktop_mode && (self.browsing || (!self.latest.state.active && self.scene.segments.token == 0))
            && self.scene.next.is_none() && self.scene.loading_title.is_none() && !self.assistant_page()
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == HIDE_POINTER {
            return;
        }
        if self.desktop_visible()
            && let Some(desktop) = &self.desktop
        {
            if (self.preparing_desktop.is_some() || self.desktop_frame.is_some())
                && event.keystroke.key != "t"
            {
                return;
            }
            if event.keystroke.modifiers.platform && event.keystroke.key == "f" {
                window.focus(&self.focus, cx);
            }
            desktop.update(cx, |d, cx| d.key(event, window, cx));
            return;
        }
        // Shortcuts such as Cmd+M belong to the system, not to the player.
        let held = &event.keystroke.modifiers;
        if held.platform || held.control || held.alt {
            return;
        }
        self.wake(cx);
        let key = event.keystroke.key.as_str();
        if self.scene.next.is_some() && (matches!(key, "enter" | "escape") || key == "space" && !self.latest.state.active) {
            self.scene.respond(key != "escape");
            return;
        }
        if key == "escape" && self.assistant_page() {
            self.scene.dismiss_assistant();
            return;
        }
        match key {
            "enter" if !self.latest.state.active && self.scene.display.page.is_none() => {
                return self.show_desktop(false, cx);
            }
            "escape" if self.desktop_mode && self.latest.state.active && !window.is_fullscreen() => return self.show_desktop(false, cx),
            "s" if self.desktop_mode && self.latest.state.active => {
                if let Some(d) = &self.desktop {
                    d.update(cx, |d, cx| d.stop(cx));
                }
                return;
            }
            "f" => return window.toggle_fullscreen(),
            "escape" if window.is_fullscreen() => return window.toggle_fullscreen(),
            _ => {}
        }
        self.transport(key, cx);
    }

    fn transport(&mut self, key: &str, cx: &mut Context<Self>) {
        self.wake(cx);
        let Some(player) = &self.player else { return };
        let state = player.playback();
        if !state.active {
            return;
        }
        let volume = |change: f64| (state.volume + change).clamp(0.0, 100.0);
        let (result, notice) = match key {
            "space" => (player.set_paused(!state.paused), None),
            "left" => (player.seek_by(-10.0), Some("−10 s".to_string())),
            "right" => (player.seek_by(10.0), Some("+10 s".to_string())),
            "up" => (player.set_volume(volume(5.0)), Some(format!("Volume {:.0}%", volume(5.0)))),
            "down" => (player.set_volume(volume(-5.0)), Some(format!("Volume {:.0}%", volume(-5.0)))),
            "m" => (player.set_muted(!state.muted), Some(if state.muted { "Sound on" } else { "Muted" }.to_string())),
            _ => return,
        };
        self.notice = match result {
            Ok(()) => notice,
            Err(problem) => Some(problem.to_string()),
        }
        .map(|text| (text, Instant::now()));
        cx.notify();
    }

    fn set_volume(&mut self, percent: f64, cx: &mut Context<Self>) {
        self.wake(cx);
        let Some(player) = &self.player else { return };
        let state = player.playback();
        let result = player
            .set_volume(percent)
            .and_then(|()| if state.muted { player.set_muted(false) } else { Ok(()) });
        self.notice = Some((
            match result {
                Ok(()) => format!("Volume {percent:.0}%"),
                Err(problem) => problem.to_string(),
            },
            Instant::now(),
        ));
        cx.notify();
    }

    /// Sets the volume from where the pointer is over the meter.
    fn volume_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(fraction) = self.meter.get().and_then(|bounds| fraction_in(bounds, position)) else { return };
        let percent = (f64::from(fraction) * 100.).round();
        // Show the new level at once; the player's own state lags behind.
        let shown = settled(self.volume_set).or_else(|| (!self.latest.state.muted).then_some(self.latest.state.volume));
        if shown.is_some_and(|v| (v - percent).abs() < 0.5) {
            self.volume_set = Some((percent, Instant::now()));
            return;
        }
        self.volume_set = Some((percent, Instant::now()));
        self.set_volume(percent, cx);
    }

    fn track_fraction(&self, position: Point<Pixels>) -> Option<f32> {
        self.track.get().and_then(|bounds| fraction_in(bounds, position))
    }

    /// A press on the progress track starts a drag there.
    fn begin_scrub(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.wake(cx);
        let Some(fraction) = self.track_fraction(position) else { return };
        if self.latest.state.duration <= 0. || self.player.is_none() {
            return;
        }
        self.scrub = Some(Scrub::new(fraction));
        self.scrub_at(position, cx);
    }

    /// Continues a drag that began on the track. The bar follows the pointer
    /// at once, while the picture follows with quick keyframe seeks.
    fn scrub_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.wake(cx);
        let duration = self.latest.state.duration;
        let (Some(fraction), Some(scrub)) = (self.track_fraction(position), self.scrub.as_mut()) else { return };
        if let Some(preview) = scrub.follow(fraction, Instant::now())
            && let Some(player) = &self.player
            && let Err(problem) = player.scrub_to(f64::from(preview) * duration)
        {
            self.notice = Some((problem.to_string(), Instant::now()));
        }
        cx.notify();
    }

    /// Ends a drag with one exact seek to where the button came up. Without a
    /// drag in progress this does nothing, so releases elsewhere never seek.
    fn finish_scrub(&mut self, position: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let at = position.and_then(|p| self.track_fraction(p));
        let Some(fraction) = release(self.scrub.take(), at) else { return };
        let duration = self.latest.state.duration;
        let Some(player) = &self.player else { return };
        if duration <= 0. {
            return;
        }
        let target = f64::from(fraction) * duration;
        self.seek_set = Some((target, Instant::now()));
        if let Err(problem) = player.seek_to(target) {
            self.notice = Some((problem.to_string(), Instant::now()));
        }
        cx.notify();
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.wake(cx);
        let Some(player) = &self.player else { return };
        if let Err(problem) = player.set_paused(!player.playback().paused) {
            self.notice = Some((problem.to_string(), Instant::now()));
        }
        cx.notify();
    }

    /// The transport in one row over the bottom of the picture. Someone at
    /// the computer gets the full set of icons; a remote keeps it minimal.
    fn bar(&self, state: &PlayerState, progress: f32, rich: bool, window: &Window, cx: &Context<Self>) -> Div {
        let glyph = |path: &str| {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
            );
            gpui::svg().data(source.as_bytes()).size(px(20.)).flex_none().text_color(rgb(0xe6e9ed))
        };
        let button = |id: &'static str, path: &str| {
            div()
                .id(id)
                .relative()
                .flex_none()
                .size(px(40.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff1a)))
                .active(|s| s.opacity(0.65))
                // A press on a control must not start a window drag.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(glyph(path))
        };
        // Seek buttons carry the step inside the circular arrow.
        let seek = |id: &'static str, path: &str| {
            button(id, path).child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .pt(px(1.))
                    .text_size(px(8.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0xe6e9ed))
                    .child("10"),
            )
        };
        let scrubbing = self.scrub.is_some();
        let divider = || div().flex_none().w(px(1.)).h(px(22.)).mx_1().bg(rgba(0xffffff1f));
        let record = |cell: &Rc<Cell<Option<Bounds<Pixels>>>>| {
            let cell = cell.clone();
            gpui::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).absolute().inset_0()
        };

        let playing = state.active && !state.paused;
        let play = button("play", if playing { "M8 5v14 M16 5v14" } else { "M7 4.5v15l12-7.5z" })
            .bg(rgba(0xffffff1a))
            .on_click(cx.listener(|v, _, _, cx| v.toggle_pause(cx)));
        // The whole height of the row seeks, not only the thin line.
        let track = div()
            .id("track")
            .relative()
            .flex_1()
            .min_w(px(80.))
            .h(px(28.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                v.begin_scrub(e.position, cx);
            }))
            .child(record(&self.track))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(if scrubbing { 8.0 } else { 6.0 }))
                    .rounded_full()
                    .bg(rgba(0xffffff26))
                    .child(div().h_full().rounded_full().bg(rgb(0xff334f)).w(gpui::relative(progress)))
                    .children(self.scene.segments.intro.iter().chain(&self.scene.segments.credits)
                        .filter_map(|&(start, end)| {
                            let a = (start / state.duration).clamp(0., 1.) as f32;
                            let b = (end / state.duration).clamp(0., 1.) as f32;
                            (state.duration > 0. && a < b).then(|| div().absolute().top_0().h_full()
                                .left(gpui::relative(a)).w(gpui::relative(b - a))
                                .bg(rgba(0x999da878)))
                        }))
                    // A handle under the pointer, so the position reads as something to drag.
                    .when(rich || scrubbing, |line| {
                        let knob = if scrubbing { 16. } else { 12. };
                        line.child(
                            div()
                                .absolute()
                                .top(px((if scrubbing { 8. } else { 6. } - knob) / 2.))
                                .left(gpui::relative(progress))
                                .ml(px(-knob / 2.))
                                .size(px(knob))
                                .rounded_full()
                                .bg(rgb(0xffffff)),
                        )
                    }),
            );
        let time = div()
            .flex_none()
            .whitespace_nowrap()
            .text_sm()
            .text_color(rgb(0xc4cad2))
            .child(format!("{} / {}", clock(f64::from(progress) * state.duration), clock(state.duration)));

        let mut bar = div()
            .absolute()
            .bottom_0()
            .left_0()
            .h(px(BAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(if rich { 6. } else { BAR_PADDING }))
            .px(px(if rich { 10. } else { BAR_PADDING }))
            .bg(rgba(0x15171ce6))
            .text_color(rgb(0xe6e8ec))
            // Empty parts of the bar move the window, like the picture does.
            .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                v.stage_click(e, w, cx);
            }));
        if !rich {
            return bar.child(play).child(track).child(time);
        }

        let level = settled(self.volume_set)
            .or_else(|| (!state.muted).then_some(state.volume))
            .unwrap_or(0.)
            .clamp(0., 100.);
        let mut steps = div().flex().items_end().justify_between().w_full().h(px(18.));
        for step in 1..=20u32 {
            let lit = step_fill(level, f64::from(step) * 5., 5.);
            let column = || div().absolute().bottom_0().left_0().w_full().rounded(px(1.));
            steps = steps.child(
                div()
                    .relative()
                    .w(px(4.))
                    .h(px(6. + step as f32 * 0.6))
                    .child(column().h_full().bg(rgba(0xffffff2e)))
                    // Partly lit from the bottom while the level is inside this step.
                    .child(column().h(gpui::relative(lit)).bg(rgba(0xf4f5f7ff))),
            );
        }
        // One target for the whole meter: press anywhere and drag to set it.
        let meter = div()
            .id("volume")
            .relative()
            .flex_none()
            .w(px(118.))
            .h(px(36.))
            .px_1()
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                v.adjusting_volume = true;
                v.volume_at(e.position, cx);
            }))
            .child(record(&self.meter))
            .child(steps);
        let fullscreen = window.is_fullscreen();
        bar = bar
            .child(button("browse", "M15 18l-6-6 6-6").on_click(cx.listener(|v, _, _, cx| v.show_desktop(false, cx))))
            .child(button("stop", "M7 7h10v10H7z").on_click(cx.listener(|v, _, _, cx| {
                if let Some(d) = &v.desktop {
                    d.update(cx, |d, cx| d.stop(cx));
                }
            })))
            .child(
                button("tracks", "M3 5h18v14H3z M7 12h3 M13 12h4 M7 15h7 M16 15h1")
                    .on_click(cx.listener(|v, _, _, cx| v.show_desktop(true, cx))),
            )
            .child(divider())
            .child(seek("back", "M4 12a8 8 0 1 0 2.4-5.7 M4 4v4h4").on_click(cx.listener(|v, _, _, cx| v.transport("left", cx))))
            .child(play)
            .child(seek("forward", "M20 12a8 8 0 1 1-2.4-5.7 M20 4v4h-4").on_click(cx.listener(|v, _, _, cx| v.transport("right", cx))))
            .child(div().w(px(4.)))
            .child(track)
            .child(div().w(px(4.)))
            .child(time)
            .child(divider())
            .child(
                button(
                    "mute",
                    if state.muted || state.volume <= 0. {
                        "M4 9h4l5-4v14l-5-4H4z M17 9l5 6 M22 9l-5 6"
                    } else {
                        "M4 9h4l5-4v14l-5-4H4z M16.5 9a4 4 0 0 1 0 6 M19 6.5a7.5 7.5 0 0 1 0 11"
                    },
                )
                .on_click(cx.listener(|v, _, _, cx| v.transport("m", cx))),
            )
            .child(meter)
            .child(div().flex_none().w(px(26.)).text_size(px(12.)).text_color(rgb(0x9aa3ae)).child(format!("{level:.0}")))
            .child(
                button(
                    "fullscreen",
                    if fullscreen {
                        "M9 4v5H4 M15 4v5h5 M9 20v-5H4 M15 20v-5h5"
                    } else {
                        "M4 9V4h5 M20 9V4h-5 M4 15v5h5 M20 15v5h-5"
                    },
                )
                .on_click(|_, window, _| window.toggle_fullscreen()),
            );
        bar
    }
}

/// mpv sometimes reports the local proxy URL (or just its token) while opening a stream.
fn display_title(raw: &str) -> &str {
    let title = raw.trim();
    if title.contains("://") || title.contains("/api/stream/") || title.starts_with("videoplayback?")
        || (title.len() == 32 && title.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        ""
    } else {
        title
    }
}

fn waiting_card<'a>(state: &'a PlayerState, loading: Option<&'a str>) -> Option<(&'a str, &'static str)> {
    if let Some(title) = loading {
        return Some((display_title(title), "Loading…"));
    }
    let status = if state.paused { "Paused" } else if state.duration > 0. && state.width == 0 { "Playing" } else { "Loading…" };
    state.active.then(|| (display_title(&state.title), status))
}

fn show_controls(state: &PlayerState, moving: bool, has_video: bool, requested: bool) -> bool {
    state.active && !moving && ((state.paused && has_video) || (requested && (has_video || state.duration > 0.)))
}

fn video(picture: &Picture, mono: f32, _return_gray: Option<&Arc<RenderImage>>) -> Div {
    let frame = div().relative().size_full().bg(rgb(0x000000));
    match picture {
        #[cfg(target_os = "macos")]
        Picture::Metal(surface) => frame
            .child(gpui::surface(surface.0.clone()).size_full())
            .children(_return_gray.map(|gray| {
                img(gray.clone()).absolute().inset_0().size_full().object_fit(ObjectFit::Contain).opacity(mono)
            })),
        Picture::Image(data) => {
            let layer = || img(data.clone()).size_full().object_fit(ObjectFit::Contain);
            frame.child(layer().grayscale(mono == 1.)).when(mono > 0. && mono < 1., |d| {
                d.child(layer().absolute().inset_0().grayscale(true).opacity(mono))
            })
        }
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(desktop) = &self.desktop && let Some(display) = window.display(cx) {
            let pixels = f32::from(display.bounds().size.height) * window.scale_factor();
            desktop.read(cx).update_window.set((window.window_bounds(), self.desktop_mode));
            desktop.read(cx).display_height(pixels.round() as u32);
        }
        let state = self.latest.state.clone();
        let loading = self.scene.loading_title.as_deref();
        let waiting = waiting_card(&state, loading);
        // A drag, or a seek the player has not reported yet, wins over the polled position.
        if self.seek_set.is_some_and(|(target, _)| (state.position - target).abs() < 1.5) {
            self.seek_set = None;
        }
        if self.volume_set.is_some_and(|(v, _)| !self.adjusting_volume && !state.muted && (state.volume - v).abs() < 0.5) {
            self.volume_set = None;
        }
        let progress = match (self.scrub, settled(self.seek_set)) {
            _ if state.duration <= 0.0 => 0.0,
            (Some(scrub), _) => scrub.fraction,
            (None, Some(target)) => (target / state.duration).clamp(0.0, 1.0) as f32,
            (None, None) => (state.position / state.duration).clamp(0.0, 1.0) as f32,
        };

        let display = &self.scene.display;
        let sharing = waiting.is_none() && self.scene.next.is_none()
            && (display.phones > 0 || display.assistant) && display.page.is_some();
        // Desktop playback is already inside the theatre, even while mpv buffers.
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        self.window_pixels.set(w * window.scale_factor(), h * window.scale_factor());
        let desktop_requested = self.desktop_visible();
        let preparing = desktop_requested && !state.active && pairing::has_room(w, h)
            && self.preparing_desktop.is_some_and(|start| start.elapsed() < Duration::from_millis(400))
            && !cx.reduce_motion() && !pairing::reduce_motion()
            && self.desktop.as_ref().is_some_and(|d| !d.update(cx, |d, cx| d.prepare_projection(window, cx)));
        if preparing {
            window.request_animation_frame();
        } else {
            self.preparing_desktop = None;
        }
        let desktop_visible = desktop_requested && !preparing;
        let sharing = sharing && (!self.desktop_mode || self.assistant_page());
        // Keep the desktop inside during buffering, but wait for a frame after a reel change.
        let buffering_inside = self.desktop_mode && state.active && matches!(self.camera, Camera::Inside);
        // libmpv may clear its surface before the gateway receives EOF.
        // Bridge that gap on the paper, without ever reusing the still while
        // new frames are arriving or after the playback generation changes.
        let holding = matches!(self.camera, Camera::Projected)
            && self.latest.picture.is_none() && self.last_picture.is_some()
            && self.scene.segments.token != 0 && !desktop_visible && !sharing
            && (!state.active || state.buffering || state.width == 0);
        let live = self.latest.picture.is_some() || sharing || desktop_visible || buffering_inside || holding;
        let cues = &self.scene.segments;
        let reduced =
            cx.reduce_motion() || ((!live || !matches!(self.camera, Camera::Inside) || cues.in_credits(state.position))
                && pairing::reduce_motion());
        let credits = !reduced && pairing::has_room(w, h) && !desktop_visible
            && (holding || self.latest.picture.is_some() && cues.in_credits(state.position));
        let preview = self.scene.next.as_ref().filter(|n| n.during_credits && n.token == cues.token);
        let exchange = preview.filter(|_| credits).map(|_| {
            if holding { 10. } else { (10. - (state.duration - state.position)).clamp(0., 10.) as f32 }
        });
        let rolling = state.active && !state.paused && !state.buffering;
        let exchange = self.reel_clock.follow(Instant::now(), exchange, rolling);
        if exchange.is_some() && rolling {
            window.request_animation_frame();
        }
        if exchange.is_some() {
            self.painted_art = self.scene.images.values().cloned().collect();
            self.projector.card = Some(Card::Next(self.scene.clone()));
        } else if credits && loading.is_none() && matches!(self.projector.card, Some(Card::Next(_))) {
            self.projector.card = None;
        } else if matches!(self.camera, Camera::Projected) && !live && loading.is_some() {
            // The new item is opening. Keep the projector up until its first frame.
            self.camera = Camera::Home;
        }
        // Presence alone stays at home. A stream needs a picture, regardless of duration.
        let view = if credits {
            pairing::View::Credits
        } else if live {
            pairing::View::Live
        } else if self.scene.next.is_none() && waiting.is_some() {
            pairing::View::Hold
        } else {
            pairing::View::Home
        };
        let at_home = matches!(view, pairing::View::Home);
        if at_home && !self.leaving_desktop && self.last_picture.is_none() && self.last_share.is_none() {
            // No still to retreat from after a separate prompt such as Up Next.
            self.camera = Camera::Home;
        }
        #[cfg(target_os = "macos")]
        let was_returning = self.camera.returning();
        let shot = self.camera.update(view, Instant::now(), w, h, reduced);
        let returning = self.camera.returning() && !credits;
        self.leaving_desktop &= returning;
        if shot.is_none() || !(desktop_visible || self.leaving_desktop) {
            self.desktop_frame = None;
        }
        if matches!(self.camera, Camera::Inside) && matches!(self.projector.card, Some(Card::Next(_))) {
            self.projector.card = None;
        }
        if !returning {
            // libmpv can clear the surface one event before it goes idle.
            // Keep the frame through that gap without painting it over loading UI.
            if !holding && (self.latest.picture.is_some() || !state.active) {
                self.last_picture = self.latest.picture.clone();
            }
            self.last_share = sharing.then(|| self.scene.clone());
            if let Some(gray) = self.return_gray.take() {
                cx.drop_image(gray, Some(window));
            }
        }
        #[cfg(target_os = "macos")]
        if (returning && !was_returning || shot.is_some_and(|s| s.mono > 0.) && !returning)
            && let Some(Picture::Metal(frame)) = &self.last_picture
        {
            self.return_gray = frame.monochrome().map(|pixels| Arc::new(RenderImage::new(smallvec![Frame::new(pixels)])));
        }
        // Project only in the wide shot or during the separate reel change.
        // A cancelled offer fades over the live credits without restarting.
        let wide = credits && matches!(self.camera, Camera::Projected);
        let intermission = !live && self.scene.next.as_ref().is_some_and(|n| !n.during_credits);
        let loading_next = waiting.is_some() && matches!(self.camera, Camera::Home)
            && matches!(self.projector.card, Some(Card::Next(_)));
        let projection = if (wide || intermission || loading_next) && pairing::has_room(w, h) {
            let announced = ((wide || intermission) && self.scene.upcoming().is_some()).then_some(&self.scene);
            let seconds = match &self.scene.next {
                Some(next) => u32::from(next.seconds),
                None => {
                    // With a stinger, the reel change starts after the last frame.
                    let terminal = cues.credits.iter().any(|&(a, b)| a <= state.position && b >= state.duration);
                    (state.duration - state.position).clamp(0., 5989.).ceil() as u32 + if terminal { 0 } else { 10 }
                }
            };
            let now = Instant::now();
            let reel_time = if intermission {
                self.scene.next_started.map(|at| now.saturating_duration_since(at).as_secs_f32())
            } else {
                exchange
            };
            self.ghost_light.frame(now, announced, seconds, reel_time, reduced)
        } else {
            self.ghost_light = pairing::GhostLight::default();
            None
        };
        if let Some(projection) = &projection {
            if projection.moving {
                window.request_animation_frame();
            }
            for art in projection.scene.images.values() {
                if !self.painted_art.iter().any(|seen| Arc::ptr_eq(seen, art)) {
                    self.painted_art.push(art.clone());
                }
            }
        }
        let picture = if returning || holding { self.last_picture.as_ref() } else { self.latest.picture.as_ref() };
        let scene = self.last_share.as_deref().unwrap_or(&self.scene);
        let shared = self.last_share.as_ref().and_then(|s| s.display.page.as_ref());
        // Retire textures only after the final frame of the retreat.
        self.painted_art.retain(|image| {
            let present = scene.images.values().any(|next| Arc::ptr_eq(next, image))
                || projection.as_ref().is_some_and(|p| p.scene.images.values().any(|next| Arc::ptr_eq(next, image)))
                || ((shot.is_some() || waiting.is_some() && !live)
                    && matches!(self.projector.card, Some(Card::Next(_))));
            if !present {
                cx.drop_image(image.clone(), Some(window));
            }
            present
        });
        if let Some(old) = self.painted.take()
            && !matches!(&self.last_picture,Some(Picture::Image(new)) if Arc::ptr_eq(&old,new))
        {
            cx.drop_image(old, Some(window));
        }
        if let Some(Picture::Image(frame)) = &self.last_picture {
            self.painted = Some(frame.clone());
        }
        self.projecting.store(!matches!(self.camera, Camera::Inside) && !reduced, Ordering::Relaxed);
        if matches!(self.camera, Camera::Moving { .. }) {
            window.request_animation_frame();
        }
        let (width, height, mono) = shot.map_or((w, h, 0.), |s| (s.width, s.height, s.mono));
        if waiting.is_some() || self.scene.next.is_some() || display.phones > 0 || display.invite || display.assistant {
            self.projector.skip_intro();
        }
        // Loading, metadata updates and the camera move are not requests for
        // controls. Discard earlier activity so the bar cannot flash on landing.
        // Playback options float over the film rather than replacing it.
        let overlay = desktop_visible && self.desktop.as_ref().is_some_and(|d| d.read(cx).overlay());
        let was_visible = self.bar_visible;
        let has_video = self.latest.picture.is_some();
        if !state.active || shot.is_some() || self.seen.as_ref().is_none_or(|(prev, _)| !prev.active || state.title != prev.title) {
            self.activity = None;
        } else if self.commanded(&state) && has_video {
            self.activity = Some(Instant::now());
        }
        self.seen = Some((state.clone(), Instant::now()));
        let requested = self.activity.is_some_and(|at| at.elapsed() < BAR_LINGER);
        self.bar_visible = !desktop_visible && shot.is_none()
            && (show_controls(&state, shot.is_some(), has_video, requested) || (self.desktop_mode && state.active && requested));
        let owns_pointer = !self.projector_cursor.outside && Self::owns_pointer(window);
        let home = !self.desktop_mode && !state.active && self.error.is_none() && at_home && shot.is_none() && self.scene.next.is_none();
        self.projector_cursor.update(home && owns_pointer, window, cx);
        if (was_visible || shot.is_some()) && !credits && !self.bar_visible && !desktop_visible && has_video && owns_pointer {
            hide_pointer(window, cx);
        }
        let stage = div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x000000))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::stage_click));
        let home_card = || {
            if self.scene.next.is_some() {
                return Some(Card::Next(self.scene.clone()));
            }
            if display.phones > 0 && !display.invite {
                Some(Card::Connected(display.phones))
            } else {
                self.code.clone().map(Card::Pair)
            }
        };
        if returning && shot.is_some_and(|s| s.ink > 0.) {
            self.projector.card = home_card();
        }
        if shot.is_some() {
            self.projector.follow(exchange);
        }
        let project = |content| match shot {
            Some(s) => s.compose(window, content, self.projector.card.as_ref(), projection.as_ref(), exchange, self.projector.reels),
            None => content,
        };
        let stage = match (picture, &self.error, shared) {
            _ if (desktop_visible && !overlay) || self.leaving_desktop => {
                match (shot, self.desktop.clone()) {
                    (Some(_), Some(desktop)) => {
                        let frame = self.desktop_frame.get_or_insert_with(|| Rc::new(desktop.read(cx).frame()));
                        project(Desktop::projection(desktop, frame.clone(), width / w, mono))
                    }
                    _ => div().size_full().children(self.desktop.clone()),
                }
            }
            (Some(picture), _, _) => stage.child(project(video(picture, mono, self.return_gray.as_ref()))),
            (_, Some(error), _) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (_, _, Some(page)) => {
                self.painted_art = scene.images.values().cloned().collect();
                stage.child(project(match page {
                    Page::Titles(titles) => scene.render(titles, width, height, mono),
                    Page::Board(board) => crate::board::render(board, &scene.images, width, height, mono),
                }))
            }
            _ if self.scene.next.is_some() => {
                self.painted_art = self.scene.images.values().cloned().collect();
                stage.child(self.projector.render(window, Card::Next(self.scene.clone()), reduced, projection.as_ref()))
            }
            _ if let Some((title, status)) = waiting => {
                if matches!(self.camera, Camera::Home) && let Some(Card::Next(scene)) = &self.projector.card {
                    let mut starting = scene.as_ref().clone();
                    if let Some(next) = &mut starting.next { next.seconds = 0; }
                    if starting.next.as_ref().is_some_and(|n| n.during_credits) || starting.next_started.is_some_and(|at| at.elapsed().as_secs_f32() < 8.35) {
                        // Explicit Play now skips the remainder of the exchange.
                        starting.next_started = None;
                    }
                    stage.child(self.projector.render(window, Card::Next(Arc::new(starting)), reduced, projection.as_ref()))
                } else if matches!(self.camera, Camera::Home) {
                    stage.child(self.projector.render(window, Card::Waiting { title: title.to_owned(), status }, reduced, None))
                } else {
                    stage.child(div().flex().flex_col().items_center().gap_2().px_8()
                        .when(!title.is_empty(), |d| d.child(div().text_2xl().text_color(rgb(0xe6e8ec)).child(title.to_owned())))
                        .child(div().text_color(rgb(0x8a8f98)).child(status)))
                }
            }
            _ if let Some(card) = home_card() => {
                stage.child(self.projector.render(window, card, reduced, None))
            }
            _ => stage.child(div().text_color(rgb(0xeeeeee)).child("No remote address available")),
        };

        let target = (!self.desktop_mode
            && self.desktop.is_some()
            && self.error.is_none()
            && !state.active
            && !sharing
            && self.scene.next.is_none()
            && shot.is_none())
        .then(|| {
            let (x, y, width, height) = pairing::screen_rect(w, h);
            div()
                .id("browse-on-mac")
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(width))
                .h(px(height))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .rounded_xl()
                .border_1()
                .border_color(rgba(0xffffff00))
                .when(!self.projector_cursor.hidden, |s| s.hover(|s| s.border_color(rgba(0xffffff90))))
                .on_click(cx.listener(|v, _, _, cx| v.show_desktop(false, cx)))
        });

        // A connected remote owns the credit actions until someone uses the mouse.
        let local_controls = self.desktop_mode || display.phones == 0
            || self.pointer_at.is_some_and(|at| at.elapsed() < BAR_LINGER);
        let cue = if desktop_visible || !has_video {
            None
        } else if local_controls && cues.in_credits(state.position) {
            Some(("Watch credits full screen", None))
        } else if shot.is_none() {
            cues.intro.filter(|&(start,end)| (start..end).contains(&state.position))
                .map(|(_,end)| ("Skip intro", Some(end)))
        } else { None };
        let cue = cue.map(|(label, end)| {
            let token = cues.token;
            let button = |id: &'static str, text: String, primary: bool| {
                if !self.desktop_mode {
                    // The theatre prints its cues in the type of the programme.
                    let (paper, ink) = if primary { (0xdcdad3, 0x181818) } else { (0x181818, 0xdcdad3) };
                    return div().id(id).cursor_pointer().bg(rgb(paper)).p(px(3.)).hover(|d| d.opacity(0.82))
                        .child(div().border_2().border_color(rgb(ink)).px_4().py_1()
                            .font_family(crate::board::PLACARD).text_size(px(17.)).text_color(rgb(ink)).child(text));
                }
                div().id(id).rounded_md().px_3().py_2().cursor_pointer()
                    .bg(if primary { rgb(0xeeeeee) } else { rgb(0x363636) })
                    .text_color(if primary { rgb(0x141414) } else { rgb(0xeeeeee) })
                    .hover(|s| s.opacity(0.82)).child(text)
            };
            let next = cues.credit_next(state.position).is_some();
            div().absolute().right_6().bottom(px(if self.bar_visible { BAR_HEIGHT + 12. } else { 22. }))
                .max_w(px((w - 48.).max(1.)))
                .when(self.desktop_mode, |row| row.rounded_lg().bg(rgba(0x111111ee)))
                .flex().flex_wrap().items_center().gap_2().p_2().text_sm()
                .child(button("playback-cue", label.into(), !next)
                    .on_click(cx.listener(move |v, _, _, _| v.scene.respond_to_cue(token, end))))
                .children(preview.map(|offer| {
                    let scene = self.scene.clone();
                    button("cancel-successor", format!("Cancel  ·  {}s", offer.seconds), false)
                        .on_click(move |_, _, _| scene.respond(false))
                }))
                .when(next, |row| row.child(button("play-successor", "Next episode".into(), true)
                    .on_click(cx.listener(move |v, _, _, _| v.scene.play_successor(token)))))
        });

        // Laid over the picture, so showing and hiding it never resizes the video.
        let rich = self.desktop.is_some()
            && (self.desktop_mode || self.pointer_at.is_some_and(|at| at.elapsed() < BAR_LINGER));
        let bar = self.bar_visible.then(|| self.bar(&state, progress, rich, window, cx));

        if self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() >= NOTICE_LINGER) {
            self.notice = None;
        }
        // A replacement may be resolving while the previous film still plays.
        let incoming = loading.map(display_title)
            .filter(|title| has_video && !title.is_empty() && *title != display_title(&state.title))
            .map(|title| format!("Loading…  {title}"));
        let notice = incoming.or_else(|| self.notice.as_ref().map(|(text, _)| text.clone())).map(|text| {
            div()
                .absolute()
                .top_4()
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(div().px_4().py_2().rounded_lg().bg(rgba(0x15171ce6)).text_color(rgb(0xe6e8ec)).child(text))
        });

        div()
            .size_full()
            .relative()
            .bg(rgb(0x000000))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, e: &gpui::MouseUpEvent, _, cx| {
                v.adjusting_volume = false;
                v.finish_scrub(Some(e.position), cx);
            }))
            .on_mouse_exit(cx.listener(|v, _, _, cx| {
                v.pointer = None;
                v.projector_cursor.outside = true;
                v.projector_cursor.wake();
                cx.notify();
            }))
            .child(stage)
            .children(target)
            .children(cue)
            .children(notice)
            .children(bar)
            .children(overlay.then(|| div().absolute().inset_0().occlude().children(self.desktop.clone())))
            .children(((state.active || sharing) && display.invite).then(|| {
                div()
                    .absolute()
                    .top_4()
                    .right_4()
                    .rounded_lg()
                    .bg(rgb(0x101217))
                    .p_3()
                    .flex()
                    .flex_col()
                    .items_center()
                    .children(self.code.clone().map(|code| div().bg(rgb(0xeeeeee)).child(img(code).size(px(200.0)))))
                    .child(div().text_color(rgb(0xffffff)).child("Scan to join"))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_redraws_do_not_postpone_cursor_hiding_but_input_does() {
        let start = Instant::now();
        let mut cursor = ProjectorCursor::default();
        assert_eq!(cursor.time_left(start), BAR_LINGER);
        assert_eq!(cursor.time_left(start + Duration::from_secs(2)), Duration::from_secs(1));
        assert!(cursor.time_left(start + BAR_LINGER).is_zero());
        cursor.wake();
        assert_eq!(cursor.time_left(start + BAR_LINGER), BAR_LINGER);
    }

    #[test]
    fn volume_meter_fills_continuously_between_steps() {
        assert_eq!(step_fill(0., 5., 5.), 0.);
        assert_eq!(step_fill(2.5, 5., 5.), 0.5);
        assert_eq!(step_fill(5., 5., 5.), 1.);
        assert_eq!(step_fill(47., 50., 5.), 0.4);
        assert_eq!(step_fill(100., 50., 5.), 1.);
        assert_eq!(step_fill(30., 50., 5.), 0.);
    }

    #[test]
    fn only_a_drag_that_began_on_the_track_seeks_on_release() {
        // Moving the window or clicking the picture ends with a release too.
        assert_eq!(release(None, Some(0.7)), None);
        assert_eq!(release(None, None), None);
        assert_eq!(release(Some(Scrub::new(0.2)), Some(0.6)), Some(0.6));
        assert_eq!(release(Some(Scrub::new(0.2)), None), Some(0.2));
    }

    #[test]
    fn previews_while_dragging_are_spaced_out() {
        let start = Instant::now();
        let mut scrub = Scrub::new(0.1);
        assert_eq!(scrub.follow(0.1, start), Some(0.1));
        assert_eq!(scrub.follow(0.3, start + Duration::from_millis(30)), None);
        assert_eq!(scrub.fraction, 0.3);
        assert_eq!(scrub.follow(0.3, start + SCRUB_INTERVAL), Some(0.3));
        assert_eq!(scrub.follow(0.3, start + SCRUB_INTERVAL * 3), None);
    }

    #[test]
    fn drag_positions_clamp_to_the_track() {
        let bounds = Bounds::new(gpui::point(px(100.), px(0.)), gpui::size(px(200.), px(28.)));
        assert_eq!(fraction_in(bounds, gpui::point(px(150.), px(5.))), Some(0.25));
        assert_eq!(fraction_in(bounds, gpui::point(px(20.), px(5.))), Some(0.));
        assert_eq!(fraction_in(bounds, gpui::point(px(900.), px(-40.))), Some(1.));
        let empty = Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(0.), px(28.)));
        assert_eq!(fraction_in(empty, gpui::point(px(5.), px(5.))), None);
    }

    #[test]
    fn controls_are_hidden_during_the_move_and_until_requested() {
        let mut state = PlayerState { active: true, duration: 123., ..Default::default() };
        assert!(!show_controls(&state, false, false, false));
        assert!(!show_controls(&state, true, true, true));
        assert!(!show_controls(&state, false, true, false));
        assert!(show_controls(&state, false, true, true));
        state.paused = true;
        assert!(!show_controls(&state, true, true, true));
        assert!(show_controls(&state, false, true, false));
    }

    #[test]
    fn remote_title_is_visible_before_mpv_starts_and_while_it_opens_the_proxy() {
        let mut state = PlayerState::default();
        let title = Some("Lichtsaal, Teil 1");
        assert_eq!(waiting_card(&state, None), None);
        assert_eq!(waiting_card(&state, title), Some(("Lichtsaal, Teil 1", "Loading…")));
        state.active = true;
        state.title = "http://localhost/api/stream/token".into();
        assert_eq!(waiting_card(&state, title), Some(("Lichtsaal, Teil 1", "Loading…")));
        assert_eq!(waiting_card(&state, Some("/api/stream/token")), Some(("", "Loading…")));
        state.title = "Lichtsaal, Teil 1".into();
        assert_eq!(waiting_card(&state, None), Some(("Lichtsaal, Teil 1", "Loading…")));
    }

    #[test]
    fn loading_card_never_shows_stream_addresses_or_proxy_tokens() {
        for name in ["http://localhost:8095/api/stream/abc", "https://cdn.example/video?id=1",
            "/api/stream/123", "00112233445566778899aabbccddeeff", "videoplayback?secret=1"] {
            assert_eq!(display_title(name), "");
        }
        assert_eq!(display_title("  Lichtsaal, Teil 2  "), "Lichtsaal, Teil 2");
    }

    #[test]
    fn pairing_qr_keeps_every_module_and_a_transparent_four_module_quiet_zone() {
        let url = "http://192.0.2.10:8095/#pair=01234567";
        let code = qrcode::QrCode::new(url).unwrap();
        let qr = qr_image(url).unwrap();
        let pixels = qr.as_bytes(0).unwrap();
        let side = code.width() + 8;
        assert_eq!(pixels.len(), (side * 8).pow(2) * 4);
        for y in 0..side {
            for x in 0..side {
                let inside = 4..side - 4;
                let dark = inside.contains(&x) && inside.contains(&y) && code[(x - 4, y - 4)] == qrcode::Color::Dark;
                let alpha = if dark { 255 } else { 0 };
                let offset = ((y * 8 + 4) * side * 8 + x * 8 + 4) * 4;
                assert_eq!(pixels[offset..offset + 4], [0, 0, 0, alpha]);
            }
        }
    }
}
