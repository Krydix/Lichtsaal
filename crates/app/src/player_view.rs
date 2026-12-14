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
    scene: crate::browse::Scene,
    painted_art: Vec<Arc<RenderImage>>,
    /// QR code of `address`, for opening the remote on a phone.
    code: Option<Arc<RenderImage>>,
    latest: Update,
    painted: Option<Arc<RenderImage>>,
    /// Last mouse movement or key press; the play bar hides once this is old enough.
    activity: Instant,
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
                            v.scene = scene;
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
            painted_art: Vec::new(),
            code,
            latest: Update::default(),
            painted: None,
            activity: Instant::now(),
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
        self.activity = Instant::now();
        if !self.bar_visible {
            cx.notify();
        }
    }

    /// True when the state changed in a way only a command explains: play/pause, volume,
    /// mute, a new title, or a seek. The remote drives the player directly, so this is how
    /// its input is noticed here.
    fn commanded(&self, state: &PlayerState) -> bool {
        let Some((before, at)) = &self.seen else { return false };
        let moved = state.position - before.position;
        let seeked = moved < -1.0 || moved > at.elapsed().as_secs_f64() * 4.0 + 2.0;
        state.active
            && (state.paused != before.paused
                || state.muted != before.muted
                || state.volume != before.volume
                || state.title != before.title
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

fn video(picture: &Picture, mono: f32) -> Div {
    let frame = div().relative().size_full().bg(rgb(0x000000));
    match picture {
        #[cfg(target_os = "macos")]
        Picture::Metal(surface) => frame.child(gpui::surface(surface.0.clone()).size_full()),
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
        // Minimized windows may skip many scene updates. Retain only artwork
        // from the last render, not every intermediate thumbnail.
        self.painted_art.retain(|image| {
            let present = self.scene.images.values().any(|next| Arc::ptr_eq(next, image));
            if !present {
                cx.drop_image(image.clone(), Some(window));
            }
            present
        });
        let state = self.latest.state.clone();
        // Retire only images that actually reached GPUI. Several worker
        // notifications may have been coalesced before this render.
        if let Some(old) = self.painted.take()
            && !matches!(&self.latest.picture,Some(Picture::Image(new)) if Arc::ptr_eq(&old,new))
        {
            cx.drop_image(old, Some(window));
        }
        if let Some(Picture::Image(frame)) = &self.latest.picture {
            self.painted = Some(frame.clone());
        }
        if state.active {
            self.show_admin = false;
        }
        let progress = if state.duration > 0.0 { (state.position / state.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };

        if self.commanded(&state) {
            self.activity = Instant::now();
        }
        self.seen = Some((state.clone(), Instant::now()));
        // The bar stays up whenever nothing is playing, and briefly after any activity.
        let was_visible = self.bar_visible;
        self.bar_visible = !state.active || state.paused || self.activity.elapsed() < BAR_LINGER;
        // The pointer goes away together with the bar, and any movement brings both back.
        if was_visible && !self.bar_visible {
            self.hide_pointer(window);
        }

        let display = &self.scene.display;
        let shared = display.browse.as_deref().filter(|_| {
            !state.active && !self.show_admin && self.scene.next.is_none() && display.phones > 0
        });
        let live = self.latest.picture.is_some() || shared.is_some();
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let reduced = cx.reduce_motion() || ((!live || !matches!(self.camera, Camera::Inside)) && pairing::reduce_motion());
        // Presence alone stays at home. A stream needs a picture, regardless of duration.
        let view = if live {
            pairing::View::Live
        } else if state.active || self.scene.next.is_some() || self.show_admin {
            pairing::View::Hold
        } else {
            pairing::View::Home
        };
        let shot = self.camera.update(view, Instant::now(), w, h, reduced);
        self.projecting.store(!matches!(self.camera, Camera::Inside) && !reduced, Ordering::Relaxed);
        if shot.is_some() {
            window.request_animation_frame();
        }
        let (width, height, mono) = shot.map_or((w, h, 0.), |s| (s.width, s.height, s.mono));
        if state.active || self.scene.next.is_some() || self.show_admin || display.phones > 0 || display.invite {
            self.projector.skip_intro();
        }
        // Keep transport available for audio-only playback on the home screen.
        let show_bar = state.active && self.bar_visible && shot.is_none()
            && (!matches!(self.camera, Camera::Home) || (state.duration > 0. && state.width == 0));
        let stage = div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x000000))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::stage_click));
        let project = |content| match shot {
            Some(s) => s.compose(content),
            None => content,
        };
        let stage = match (&self.latest.picture, &self.error, shared) {
            (Some(picture), _, _) => stage.child(project(video(picture, mono))),
            (_, Some(error), _) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (_, _, Some(page)) => {
                self.painted_art = self.scene.images.values().cloned().collect();
                stage.child(project(self.scene.render(page, width, height, mono)))
            }
            _ if state.active => {
                let status = if state.paused { "Paused" } else if state.duration > 0. && state.width == 0 { "Playing" } else { "Loading…" };
                if matches!(self.camera, Camera::Home) {
                    stage.child(self.projector.render(window, Card::Waiting { title: &state.title, status }, reduced))
                } else {
                    stage.child(div().flex().flex_col().items_center().gap_2().px_8()
                        .child(div().text_2xl().text_color(rgb(0xe6e8ec)).child(state.title.clone()))
                        .child(div().text_color(rgb(0x8a8f98)).child(status)))
                }
            }
            _ if let Some(next) = &self.scene.next => {
                self.painted_art = self.scene.images.values().cloned().collect();
                stage.child(self.scene.render_next(next, window))
            }
            _ if !self.show_admin && display.phones > 0 && !display.invite => {
                stage.child(self.projector.render(window, Card::Connected(display.phones), reduced))
            }
            _ if !self.show_admin && let (Some(qr), Some((remote, _)), Some(url)) = (&self.code, &self.codes, &self.address) => {
                let card = Card::Pair { code: qr.clone(), remote, address: url };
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
        let notice = self.notice.as_ref().map(|(text, _)| {
            div()
                .absolute()
                .top_4()
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(div().px_4().py_2().rounded_lg().bg(rgba(0x15171ce6)).text_color(rgb(0xe6e8ec)).child(text.clone()))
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
            .children(show_bar.then_some(bar))
            .children(((state.active || shared.is_some()) && display.invite).then(|| {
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
