//! Video surface plus transport controls for the built-in player.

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

pub struct PlayerView {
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
    painted_art: Vec<Arc<RenderImage>>,
    /// QR code of `address`, for opening the remote on a phone.
    code: Option<Arc<RenderImage>>,
    latest: Update,
    painted: Option<Arc<RenderImage>>,
    /// Last mouse movement or key press; the play bar hides once this is old enough.
    activity: Option<Instant>,
    /// Where the pointer last was, to tell real movement from re-sent positions.
    pointer: Option<Point<Pixels>>,
    bar_visible: bool,
    /// Where the left button went down on the picture; moving from there drags the window.
    drag_from: Option<Point<Pixels>>,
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

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{secs:02}") } else { format!("{minutes}:{secs:02}") }
}

impl PlayerView {
    pub fn new(
        player: Option<Player>,
        error: Option<String>,
        address: Option<String>,
        codes: Option<(String, String)>,
        scene: Option<tokio::sync::watch::Receiver<crate::browse::Scene>>,
        cx: &mut Context<Self>,
    ) -> Self {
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
            match frames::start(output, projecting.clone()) {
                Ok(mut updates) => cx
                    .spawn(async move |view, cx| {
                        while updates.changed().await.is_ok() {
                            let update = updates.borrow_and_update().clone();
                            if view
                                .update(cx, |v: &mut Self, cx| {
                                    if let Some(problem) = &update.error {
                                        v.notice = Some((problem.clone(), Instant::now()));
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
            player,
            error,
            address,
            codes,
            show_admin: false,
            projector: Default::default(),
            camera: Camera::Home,
            projecting,
            scene: Default::default(),
            last_picture: None,
            last_share: None,
            return_gray: None,
            painted_art: Vec::new(),
            code,
            latest: Update::default(),
            painted: None,
            activity: None,
            pointer: None,
            bar_visible: true,
            drag_from: None,
            seen: None,
            notice: None,
            focus: cx.focus_handle(),
        }
    }

    /// Brings the play bar back and restarts its hide countdown.
    fn wake(&mut self, cx: &mut Context<Self>) {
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
        if self.pointer.replace(event.position) != Some(event.position) {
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

    /// Hides the mouse pointer until it next moves, if it is resting on this window.
    fn hide_pointer(&self, window: &Window) {
        let (at, size) = (window.mouse_position(), window.viewport_size());
        let inside = at.x >= px(0.0) && at.y >= px(0.0) && at.x < size.width && at.y < size.height;
        if !inside || !window.is_window_active() {
            return;
        }
        #[cfg(target_os = "macos")]
        // SAFETY: a class method taking one BOOL, called on the main thread during a draw.
        unsafe {
            let _: () = objc2::msg_send![objc2::class!(NSCursor), setHiddenUntilMouseMoves: true];
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        match key {
            "p" if !self.latest.state.active => {
                self.show_admin = !self.show_admin;
                cx.notify();
                return;
            }
            "f" => return window.toggle_fullscreen(),
            "escape" if window.is_fullscreen() => return window.toggle_fullscreen(),
            _ => {}
        }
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
        let state = self.latest.state.clone();
        let loading = self.scene.loading_title.as_deref();
        let waiting = waiting_card(&state, loading);
        if waiting.is_some() {
            self.show_admin = false;
        }
        let progress = if state.duration > 0.0 { (state.position / state.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };

        let display = &self.scene.display;
        let sharing = waiting.is_none() && !self.show_admin && self.scene.next.is_none()
            && display.phones > 0 && display.browse.is_some();
        let live = self.latest.picture.is_some() || sharing;
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let reduced = cx.reduce_motion() || ((!live || !matches!(self.camera, Camera::Inside)) && pairing::reduce_motion());
        // Presence alone stays at home. A stream needs a picture, regardless of duration.
        let view = if live {
            pairing::View::Live
        } else if waiting.is_some() || self.scene.next.is_some() || self.show_admin {
            pairing::View::Hold
        } else {
            pairing::View::Home
        };
        if matches!(view, pairing::View::Home) && self.last_picture.is_none() && self.last_share.is_none() {
            // No still to retreat from after a separate prompt such as Up Next.
            self.camera = Camera::Home;
        }
        #[cfg(target_os = "macos")]
        let was_returning = self.camera.returning();
        let shot = self.camera.update(view, Instant::now(), w, h, reduced);
        let returning = self.camera.returning();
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
        let picture = if returning { self.last_picture.as_ref() } else { self.latest.picture.as_ref() };
        let scene = self.last_share.as_deref().unwrap_or(&self.scene);
        let shared = self.last_share.as_ref().and_then(|s| s.display.browse.as_deref());
        // Retire textures only after the final frame of the retreat.
        self.painted_art.retain(|image| {
            let present = scene.images.values().any(|next| Arc::ptr_eq(next, image));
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
        if shot.is_some() {
            window.request_animation_frame();
        }
        let (width, height, mono) = shot.map_or((w, h, 0.), |s| (s.width, s.height, s.mono));
        if waiting.is_some() || self.scene.next.is_some() || self.show_admin || display.phones > 0 || display.invite {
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
        self.bar_visible = show_controls(&state, shot.is_some(), has_video, requested);
        if (was_visible || shot.is_some()) && !self.bar_visible && has_video {
            self.hide_pointer(window);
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
            Some(s) => s.compose(content, self.projector.card.as_ref()),
            None => content,
        };
        let stage = match (picture, &self.error, shared) {
            (Some(picture), _, _) => stage.child(project(video(picture, mono, self.return_gray.as_ref()))),
            (_, Some(error), _) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (_, _, Some(page)) => {
                self.painted_art = scene.images.values().cloned().collect();
                stage.child(project(scene.render(page, width, height, mono)))
            }
            _ if let Some((title, status)) = waiting => {
                if matches!(self.camera, Camera::Home) {
                    stage.child(self.projector.render(window, Card::Waiting { title: title.to_owned(), status }, reduced))
                } else {
                    stage.child(div().flex().flex_col().items_center().gap_2().px_8()
                        .when(!title.is_empty(), |d| d.child(div().text_2xl().text_color(rgb(0xe6e8ec)).child(title.to_owned())))
                        .child(div().text_color(rgb(0x8a8f98)).child(status)))
                }
            }
            _ if let Some(next) = &self.scene.next => {
                self.painted_art = self.scene.images.values().cloned().collect();
                stage.child(self.scene.render_next(next, window))
            }
            _ if !self.show_admin && let Some(card) = home_card() => {
                stage.child(self.projector.render(window, card, reduced))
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
                    .child(div().h_full().rounded_full().bg(rgb(0xff4d4f)).w(gpui::relative(progress))),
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
            .child(stage)
            .children(notice)
            .children(self.bar_visible.then_some(bar))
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
