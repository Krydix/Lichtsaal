//! Video surface plus transport controls for the built-in player.

use crate::desktop::{Desktop, Event, Services};
use crate::frames::{self, Picture, Update};
use crate::pairing::{self, Camera, Card};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};

use gpui::{
    Context, Div, StyledImage, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Point, RenderImage, Window, div, img,
    prelude::*, px, rgb, rgba,
};
use image::{Frame, RgbaImage};
use player::{Player, PlayerState};
use smallvec::smallvec;

const BAR_HEIGHT: f32 = 56.0;
const BAR_PADDING: f32 = 16.0;
const TIME_WIDTH: f32 = 132.0;
const BUTTON_WIDTH: f32 = 44.0;
/// How long the play bar stays up after the last mouse or key activity while playing.
const BAR_LINGER: Duration = Duration::from_secs(3);
/// How long a short message such as the new volume stays on screen.
const NOTICE_LINGER: Duration = Duration::from_secs(2);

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
            set_pointer_hidden(false);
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
                set_pointer_hidden(true);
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

fn set_pointer_hidden(_hidden: bool) {
    #[cfg(target_os = "macos")]
    // SAFETY: a class method taking one BOOL, called on the main thread.
    unsafe {
        let _: () = objc2::msg_send![objc2::class!(NSCursor), setHiddenUntilMouseMoves: _hidden];
    }
}

pub struct PlayerView {
    desktop: Option<gpui::Entity<Desktop>>,
    desktop_mode: bool,
    leaving_desktop: bool,
    awake: Option<Awake>,
    browsing: bool,
    player: Option<Player>,
    error: Option<String>,
    /// Where the remote and library are reachable from a browser or phone.
    address: Option<String>,
    codes: Option<(String, String)>,
    show_admin: bool,
    projector: pairing::Projector,
    camera: Camera,
    projecting: Arc<AtomicBool>,
    scene: Arc<crate::browse::Scene>,
    // Retain only the last presented picture or shared page. Playback and
    // sharing stop immediately, even while the camera is backing out.
    last_picture: Option<Picture>,
    last_share: Option<Arc<crate::browse::Scene>>,
    return_gray: Option<Arc<RenderImage>>,
    /// The episode on the hanging poster and when it was lowered.
    hang: Option<(u64, Instant)>,
    lift: Option<Instant>,
    painted_art: Vec<Arc<RenderImage>>,
    /// QR code of `address`, for opening the remote on a phone.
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
    /// The state at the last draw and when it was taken, to spot changes made from the remote.
    seen: Option<(PlayerState, Instant)>,
    /// A short message over the picture: the new volume, or a command that failed.
    notice: Option<(String, Instant)>,
    pub focus: FocusHandle,
}

/// Renders `text` as a QR code: dark modules on a light surface, with a quiet border.
fn qr_image(text: &str) -> Option<Arc<RenderImage>> {
    const SCALE: usize = 8;
    const BORDER: usize = 4;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let side = (modules + BORDER * 2) * SCALE;
    let mut pixels: Vec<u8> = [0xFF, 0xFF, 0xFF, 0xFF].repeat(side * side);
    for (index, colour) in code.to_colors().into_iter().enumerate() {
        if colour != qrcode::Color::Dark {
            continue;
        }
        let (column, row) = ((index % modules + BORDER) * SCALE, (index / modules + BORDER) * SCALE);
        for y in row..row + SCALE {
            for x in column..column + SCALE {
                let offset = (y * side + x) * 4;
                pixels[offset..offset + 3].fill(0);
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

impl PlayerView {
    pub fn new(
        player: Option<Player>,
        error: Option<String>,
        address: Option<String>,
        codes: Option<(String, String)>,
        scene: Option<tokio::sync::watch::Receiver<crate::browse::Scene>>,
        services: Option<Services>,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let desktop_mode = services.as_ref().is_some_and(Services::starts_in_desktop);
        let diagnostics = frames::Diagnostics::default();
        let desktop = services.map(|services| {
            let desktop = cx.new(|cx| {
                let mut d = Desktop::new(services, focus.clone(), diagnostics.clone());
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
        let code = address.as_ref().zip(codes.as_ref()).and_then(|(url, (remote, _))| qr_image(&format!("{url}/#pair={remote}")));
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
        let mut error = error;
        if let Some(output) = player.clone() {
            match frames::start(output, projecting.clone(), diagnostics) {
                Ok(mut updates) => cx
                    .spawn(async move |view, cx| {
                        while updates.changed().await.is_ok() {
                            let update = updates.borrow_and_update().clone();
                            if view
                                .update(cx, |v: &mut Self, cx| {
                                    if let Some(problem) = &update.error {
                                        v.notice = Some((problem.clone(), Instant::now()));
                                    }
                                    if v.desktop_mode && update.state.active != v.latest.state.active {
                                        v.browsing = false;
                                        if let Some(desktop) = &v.desktop {
                                            desktop.update(cx, |d, cx| {
                                                d.playback_changed(update.state.active, cx);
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
            awake: None,
            browsing: false,
            player,
            error,
            address,
            codes,
            show_admin: false,
            projector: Default::default(),
            camera: if desktop_mode { Camera::Inside } else { Camera::Home },
            projecting,
            scene: Default::default(),
            last_picture: None,
            last_share: None,
            return_gray: None,
            hang: None,
            lift: None,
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

    fn pointer_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The same position can arrive again after a redraw; only real movement counts.
        self.projector_cursor.outside = false;
        if self.pointer.replace(event.position) != Some(event.position) && !self.desktop_visible() {
            self.pointer_at = Some(Instant::now());
            self.wake(cx);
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
            set_pointer_hidden(false);
            self.projector.skip_intro();
            self.drag_from = None;
            if !self.desktop_mode { desktop.read(cx).remember_mode(true); }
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
        display.assistant && display.browse.is_some() && !self.latest.state.active
    }

    fn desktop_visible(&self) -> bool {
        self.desktop_mode && (self.browsing || (!self.latest.state.active && self.scene.segments.token == 0))
            && self.scene.next.is_none() && self.scene.loading_title.is_none() && !self.assistant_page()
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.desktop_visible()
            && let Some(desktop) = &self.desktop
        {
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
        if !self.latest.state.active && self.scene.next.is_some() && matches!(key, "enter" | "space" | "escape") {
            self.scene.respond(key != "escape");
            return;
        }
        if key == "escape" && self.assistant_page() {
            self.scene.dismiss_assistant();
            return;
        }
        match key {
            "enter" if !self.latest.state.active && !self.show_admin && self.scene.display.browse.is_none() => {
                return self.show_desktop(false, cx);
            }
            "escape" if self.desktop_mode && self.latest.state.active && !window.is_fullscreen() => return self.show_desktop(false, cx),
            "p" if !self.latest.state.active => {
                self.show_admin = !self.show_admin;
                cx.notify();
                return;
            }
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

    /// The desktop transport, drawn like the phone remote: icon buttons in
    /// frosted groups, with a volume meter you can click.
    fn desktop_controls(&self, state: &PlayerState, window: &Window, cx: &Context<Self>) -> Div {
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
                .size(px(42.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff1a)))
                .active(|s| s.opacity(0.65))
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
        let group = || {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .p(px(4.))
                .rounded(px(16.))
                .bg(rgba(0x171b20eb))
                .border_1()
                .border_color(rgba(0xffffff14))
        };
        let level = if state.muted { 0. } else { state.volume.clamp(0., 100.) };
        let mut meter = div().flex().items_end().gap(px(2.)).h(px(18.)).px_1();
        for step in 1..=20u32 {
            let value = f64::from(step) * 5.;
            meter = meter.child(
                div()
                    .id(("volume", step))
                    .w(px(4.))
                    .h(px(6. + step as f32 * 0.6))
                    .rounded(px(1.))
                    .cursor_pointer()
                    .bg(if value <= level + 0.5 { rgba(0xf4f5f7ff) } else { rgba(0xffffff2e) })
                    .on_click(cx.listener(move |v, _, _, cx| v.set_volume(value, cx))),
            );
        }
        let fullscreen = window.is_fullscreen();
        div()
            .absolute()
            .bottom(px(BAR_HEIGHT + 10.))
            .left_3()
            .right_3()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                group()
                    .child(
                        button("browse", "M15 18l-6-6 6-6")
                            .on_click(cx.listener(|v, _, _, cx| v.show_desktop(false, cx))),
                    )
                    .child(button("stop", "M7 7h10v10H7z").on_click(cx.listener(|v, _, _, cx| {
                        if let Some(d) = &v.desktop {
                            d.update(cx, |d, cx| d.stop(cx));
                        }
                    })))
                    .child(
                        button("tracks", "M3 5h18v14H3z M7 12h3 M13 12h4 M7 15h7 M16 15h1")
                            .on_click(cx.listener(|v, _, _, cx| v.show_desktop(true, cx))),
                    ),
            )
            .child(
                group()
                    .child(
                        seek("back", "M4 12a8 8 0 1 0 2.4-5.7 M4 4v4h4")
                            .on_click(cx.listener(|v, _, _, cx| v.transport("left", cx))),
                    )
                    .child(
                        seek("forward", "M20 12a8 8 0 1 1-2.4-5.7 M20 4v4h-4")
                            .on_click(cx.listener(|v, _, _, cx| v.transport("right", cx))),
                    ),
            )
            .child(
                group()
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
                    .child(
                        div()
                            .w(px(30.))
                            .text_size(px(12.))
                            .text_color(rgb(0x9aa3ae))
                            .child(format!("{level:.0}")),
                    )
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
                    ),
            )
    }

    fn bar_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.wake(cx);
        let Some(player) = &self.player else { return };
        let state = player.playback();
        let x: f32 = event.position.x.into();
        let width: f32 = window.viewport_size().width.into();
        let track_start = BAR_PADDING + BUTTON_WIDTH + BAR_PADDING;
        let track_end = width - BAR_PADDING - TIME_WIDTH - BAR_PADDING;
        let result = if x < track_start {
            player.set_paused(!state.paused)
        } else if x <= track_end && state.duration > 0.0 && track_end > track_start {
            player.seek_to(f64::from((x - track_start) / (track_end - track_start)) * state.duration)
        } else {
            Ok(())
        };
        if let Err(problem) = result {
            self.notice = Some((problem.to_string(), Instant::now()));
        }
        cx.notify();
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
            desktop.read(cx).display_height(pixels.round() as u32);
        }
        let state = self.latest.state.clone();
        let loading = self.scene.loading_title.as_deref();
        let waiting = waiting_card(&state, loading);
        if waiting.is_some() {
            self.show_admin = false;
        }
        let progress = if state.duration > 0.0 { (state.position / state.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };

        let display = &self.scene.display;
        let sharing = waiting.is_none() && !self.show_admin && self.scene.next.is_none()
            && (display.phones > 0 || display.assistant) && display.browse.is_some();
        let desktop_visible = self.desktop_visible();
        let sharing = sharing && (!self.desktop_mode || self.assistant_page());
        // Keep the desktop inside during buffering, but wait for a frame after a reel change.
        let buffering_inside = self.desktop_mode && state.active && matches!(self.camera, Camera::Inside);
        let live = self.latest.picture.is_some() || sharing || desktop_visible || buffering_inside;
        let cues = &self.scene.segments;
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let reduced =
            cx.reduce_motion() || ((!live || !matches!(self.camera, Camera::Inside) || cues.in_credits(state.position))
                && pairing::reduce_motion());
        let credits = !reduced && pairing::has_room(w, h) && !desktop_visible
            && self.latest.picture.is_some() && cues.in_credits(state.position);
        // Presence alone stays at home. A stream needs a picture, regardless of duration.
        let view = if credits {
            pairing::View::Credits
        } else if live {
            pairing::View::Live
        } else if self.scene.next.is_none() && (waiting.is_some() || self.show_admin) {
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
        if matches!(self.camera, Camera::Inside) && matches!(self.projector.card, Some(Card::Next(_))) {
            self.projector.card = None;
        }
        if !returning {
            // libmpv can clear the surface one event before it goes idle.
            // Keep the frame through that gap without painting it over loading UI.
            if self.latest.picture.is_some() || !state.active {
                self.last_picture = self.latest.picture.clone();
            }
            self.last_share = sharing.then(|| self.scene.clone());
            if let Some(gray) = self.return_gray.take() {
                cx.drop_image(gray, Some(window));
            }
        }
        #[cfg(target_os = "macos")]
        if returning && !was_returning && let Some(Picture::Metal(frame)) = &self.last_picture {
            self.return_gray = frame.monochrome().map(|pixels| Arc::new(RenderImage::new(smallvec![Frame::new(pixels)])));
        }
        // Lowered when the credits start, kept through the reel change and
        // hoisted as the film restarts. Play now takes it up at once.
        let now = Instant::now();
        // Wait for the camera: the poster belongs to the wide shot only.
        let wide = credits && matches!(self.camera, Camera::Projected) && self.scene.following.is_some();
        let announced = if wide || (self.scene.next.is_some() && !live) {
            Some(self.scene.clone())
        } else if waiting.is_some() && matches!(self.camera, Camera::Home) && let Some(Card::Next(scene)) = &self.projector.card {
            self.lift.get_or_insert(now);
            Some(scene.clone())
        } else {
            self.hang = None;
            self.lift = None;
            None
        };
        let poster = announced.and_then(|scene| {
            let token = scene.upcoming()?.token;
            if self.hang.is_none_or(|(hung, _)| hung != token) {
                self.hang = Some((token, now));
                self.lift = None;
            }
            let seconds = match &scene.next {
                Some(next) => {
                    if next.seconds == 0 || scene.next_started.is_some_and(|at| at.elapsed().as_secs_f32() >= pairing::HOIST_AT) {
                        self.lift.get_or_insert(now);
                    }
                    u32::from(next.seconds)
                }
                // The reel change follows the last frame of the credits.
                None => (state.duration - state.position).clamp(0., 5999.).ceil() as u32 + 10,
            };
            let since = |at: Instant| now.duration_since(at).as_secs_f32();
            let poster = pairing::Poster {
                hung: if reduced { pairing::SETTLED } else { since(self.hang?.1) },
                lifting: self.lift.map(since),
                seconds,
                scene,
            };
            (!poster.gone()).then_some(poster)
        });
        if let Some(poster) = &poster {
            if poster.moving() {
                window.request_animation_frame();
            }
            for art in poster.scene.images.values() {
                if !self.painted_art.iter().any(|seen| Arc::ptr_eq(seen, art)) {
                    self.painted_art.push(art.clone());
                }
            }
        }
        let picture = if returning { self.last_picture.as_ref() } else { self.latest.picture.as_ref() };
        let scene = self.last_share.as_deref().unwrap_or(&self.scene);
        let shared = self.last_share.as_ref().and_then(|s| s.display.browse.as_deref());
        // Retire textures only after the final frame of the retreat.
        self.painted_art.retain(|image| {
            let present = scene.images.values().any(|next| Arc::ptr_eq(next, image))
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
        if waiting.is_some() || self.scene.next.is_some() || self.show_admin || display.phones > 0 || display.invite || display.assistant {
            self.projector.skip_intro();
        }
        // Loading, metadata updates and the camera move are not requests for
        // controls. Discard earlier activity so the bar cannot flash on landing.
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
            set_pointer_hidden(true);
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
                let (remote, _) = self.codes.as_ref()?;
                Some(Card::Pair {
                    code: self.code.clone()?,
                    remote: remote.clone(),
                    address: self.address.clone()?,
                })
            }
        };
        if returning && shot.is_some_and(|s| s.ink > 0.) {
            self.projector.card = home_card();
        }
        let project = |content| match shot {
            Some(s) => s.compose(content, self.projector.card.as_ref(), poster.as_ref()),
            None => content,
        };
        let stage = match (picture, &self.error, shared) {
            _ if desktop_visible || self.leaving_desktop => {
                // Keep the desktop at its final layout size throughout the aperture reveal.
                let desktop = div().absolute().left(px((width - w) * 0.5)).top(px((height - h) * 0.5))
                    .w(px(w)).h(px(h)).children(self.desktop.clone());
                project(div().relative().size_full().overflow_hidden().child(desktop))
            }
            (Some(picture), _, _) => stage.child(project(video(picture, mono, self.return_gray.as_ref()))),
            (_, Some(error), _) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (_, _, Some(page)) => {
                self.painted_art = scene.images.values().cloned().collect();
                stage.child(project(scene.render(page, width, height, mono)))
            }
            _ if self.scene.next.is_some() => {
                self.painted_art = self.scene.images.values().cloned().collect();
                stage.child(self.projector.render(window, Card::Next(self.scene.clone()), reduced, poster.as_ref()))
            }
            _ if let Some((title, status)) = waiting => {
                if matches!(self.camera, Camera::Home) && let Some(Card::Next(scene)) = &self.projector.card {
                    let mut starting = scene.as_ref().clone();
                    if let Some(next) = &mut starting.next { next.seconds = 0; }
                    if starting.next_started.is_some_and(|at| at.elapsed().as_secs_f32() < 8.35) {
                        // Explicit Play now skips the remainder of the exchange.
                        starting.next_started = None;
                    }
                    stage.child(self.projector.render(window, Card::Next(Arc::new(starting)), reduced, poster.as_ref()))
                } else if matches!(self.camera, Camera::Home) {
                    stage.child(self.projector.render(window, Card::Waiting { title: title.to_owned(), status }, reduced, None))
                } else {
                    stage.child(div().flex().flex_col().items_center().gap_2().px_8()
                        .when(!title.is_empty(), |d| d.child(div().text_2xl().text_color(rgb(0xe6e8ec)).child(title.to_owned())))
                        .child(div().text_color(rgb(0x8a8f98)).child(status)))
                }
            }
            _ if !self.show_admin && let Some(card) = home_card() => {
                stage.child(self.projector.render(window, card, reduced, None))
            }
            _ => stage.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(div().text_3xl().text_color(rgb(0xe6e8ec)).child("Lichtsaal"))
                    .child(div().text_color(rgb(0x8a8f98)).child("Scan to browse and control from your phone"))
                    .children(self.code.clone().map(|code| div().mt_4().rounded_xl().overflow_hidden().child(img(code).size(px(220.0)))))
                    .children(self.codes.as_ref().map(|(remote, admin)| {
                        div().text_color(rgb(0xd0d5dd)).child(if self.show_admin {
                            format!("Admin code {admin} · P to hide")
                        } else {
                            format!("Pair with {remote} · P for admin code")
                        })
                    }))
                    .children(self.address.clone().map(|address| div().mt_3().text_sm().text_color(rgb(0x6b727c)).child(address))),
            ),
        };

        let target = (!self.desktop_mode
            && self.desktop.is_some()
            && self.error.is_none()
            && !state.active
            && !sharing
            && !self.show_admin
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

        let cue = if !desktop_visible && has_video && matches!(self.camera, Camera::Projected) {
            Some(("Watch credits full screen", None))
        } else if !desktop_visible && has_video && shot.is_none() {
            cues.intro.filter(|&(start,end)| (start..end).contains(&state.position))
                .map(|(_,end)| ("Skip intro", Some(end)))
        } else { None };
        let cue = cue.map(|(label, end)| {
            let token = cues.token;
            let cue = div().id("playback-cue").absolute().right_6().bottom(px(BAR_HEIGHT + 16.)).cursor_pointer();
            // The theatre prints its cues in the type of the programme.
            // Desktop mode keeps the modern controls it sits among.
            if self.desktop_mode {
                cue.bg(rgba(0xeeeeeeef)).text_color(rgb(0x141414)).rounded_md().px_4().py_2()
                    .hover(|d| d.bg(rgb(0xffffff))).child(label)
            } else {
                cue.bg(rgb(0xdcdad3)).p(px(3.)).hover(|d| d.bg(rgb(0xffffff)))
                    .child(div().border_2().border_color(rgb(0x181818)).px_5().py_2()
                        .font_family("Futura").text_size(px(19.)).text_color(rgb(0x181818)).child(label))
            }
                .on_click(cx.listener(move |v, _, _, _| {
                    if v.scene.segments.token != token { return; }
                    v.scene.respond_to_cue(token, end);
                }))
        });

        // Laid over the picture, so showing and hiding it never resizes the video.
        let bar = div()
            .absolute()
            .bottom_0()
            .left_0()
            .h(px(BAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(BAR_PADDING))
            .px(px(BAR_PADDING))
            .bg(rgba(0x15171ce6))
            .text_color(rgb(0xe6e8ec))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::bar_click))
            .child(
                div()
                    .w(px(BUTTON_WIDTH))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(rgba(0xffffff1a))
                    .child(if state.paused || !state.active { "▶" } else { "❚❚" }),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(6.0))
                    .rounded_full()
                    .bg(rgba(0xffffff26))
                    .child(div().h_full().rounded_full().bg(rgb(0xff334f)).w(gpui::relative(progress))),
            )
            .child(div().w(px(TIME_WIDTH)).flex().justify_end().text_sm().child(format!(
                "{} / {}",
                clock(state.position),
                clock(state.duration)
            )));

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
            .children(self.bar_visible.then_some(bar))
            .children(
                (self.desktop.is_some()
                    && self.bar_visible
                    && (self.desktop_mode || self.pointer_at.is_some_and(|at| at.elapsed() < BAR_LINGER)))
                .then(|| self.desktop_controls(&state, window, cx)),
            )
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
                    .children(self.code.clone().map(|code| img(code).size(px(200.0))))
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
    fn pairing_qr_keeps_every_module_and_a_four_module_white_border() {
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
                let value = if dark { 0 } else { 255 };
                let offset = ((y * 8 + 4) * side * 8 + x * 8 + 4) * 4;
                assert_eq!(pixels[offset..offset + 4], [value, value, value, 255]);
            }
        }
    }
}
