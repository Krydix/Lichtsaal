//! Video surface plus transport controls for the built-in player.

use std::sync::Arc;

use gpui::{
    Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, RenderImage, Window, div, img, prelude::*, px, rgb, rgba,
};
use image::{Frame, RgbaImage};
use player::{Player, PlayerState};
use smallvec::smallvec;

const BAR_HEIGHT: f32 = 56.0;
const BAR_PADDING: f32 = 16.0;
const TIME_WIDTH: f32 = 132.0;
const BUTTON_WIDTH: f32 = 44.0;

pub struct PlayerView {
    player: Option<Player>,
    error: Option<String>,
    /// Where the remote and library are reachable from a browser or phone.
    address: Option<String>,
    /// QR code of `address`, for opening the remote on a phone.
    code: Option<Arc<RenderImage>>,
    frame: Option<Arc<RenderImage>>,
    frame_size: (usize, usize),
    ticks: u32,
    pub focus: FocusHandle,
}

/// Renders `text` as a QR code: light modules on the dark surface, with a quiet border.
fn qr_image(text: &str) -> Option<Arc<RenderImage>> {
    const SCALE: usize = 8;
    const BORDER: usize = 3;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let side = (modules + BORDER * 2) * SCALE;
    let mut pixels: Vec<u8> = [0x00, 0x00, 0x00, 0xFF].repeat(side * side);
    for (index, colour) in code.to_colors().into_iter().enumerate() {
        if colour != qrcode::Color::Dark {
            continue;
        }
        let (column, row) = ((index % modules + BORDER) * SCALE, (index / modules + BORDER) * SCALE);
        for y in row..row + SCALE {
            for x in column..column + SCALE {
                let offset = (y * side + x) * 4;
                pixels[offset..offset + 3].fill(0xF2);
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
    pub fn new(player: Option<Player>, error: Option<String>, address: Option<String>, cx: &mut Context<Self>) -> Self {
        let code = address.as_deref().and_then(qr_image);
        // Playback is started remotely and the window may be in the background, where the
        // system delivers no animation frames, so a timer keeps the picture moving.
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                if view.update(cx, |view: &mut Self, cx| if view.needs_redraw() { cx.notify() }).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self { player, error, address, code, frame: None, frame_size: (0, 0), ticks: 0, focus: cx.focus_handle() }
    }

    /// True when the picture or the idle/playing state changed since the last draw.
    fn needs_redraw(&mut self) -> bool {
        let Some(player) = &self.player else { return false };
        if player.has_new_frame() {
            return true;
        }
        self.ticks = self.ticks.wrapping_add(1);
        // A few times a second is enough for the clock and for noticing start and stop.
        self.ticks % 15 == 0
    }

    /// Pulls the newest decoded frame, at the video's own resolution.
    fn refresh_frame(&mut self, state: &PlayerState, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = &self.player else { return };
        let (width, height) = (state.width.clamp(0, 7680) as usize, state.height.clamp(0, 4320) as usize);
        if !state.active || width == 0 || height == 0 {
            if let Some(old) = self.frame.take() {
                cx.drop_image(old, Some(window));
            }
            return;
        }
        if self.frame.is_some() && self.frame_size == (width, height) && !player.has_new_frame() {
            return;
        }
        let mut pixels = vec![0u8; width * height * 4];
        match player.render_frame(&mut pixels, width, height) {
            Ok(true) => {}
            Ok(false) => return,
            Err(problem) => {
                self.error = Some(problem.to_string());
                return;
            }
        }
        // GPUI images are BGRA, which is what the player produces.
        let Some(buffer) = RgbaImage::from_raw(width as u32, height as u32, pixels) else { return };
        let next = Arc::new(RenderImage::new(smallvec![Frame::new(buffer)]));
        if let Some(old) = self.frame.replace(next) {
            cx.drop_image(old, Some(window));
        }
        self.frame_size = (width, height);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = &self.player else { return };
        let state = player.state();
        let result = match event.keystroke.key.as_str() {
            "space" => player.set_paused(!state.paused),
            "left" => player.seek_by(-10.0),
            "right" => player.seek_by(10.0),
            "up" => player.set_volume(state.volume + 5.0),
            "down" => player.set_volume(state.volume - 5.0),
            "m" => player.set_muted(!state.muted),
            "f" => {
                window.toggle_fullscreen();
                Ok(())
            }
            _ => return,
        };
        if let Err(problem) = result {
            self.error = Some(problem.to_string());
        }
        cx.notify();
    }

    fn bar_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = &self.player else { return };
        let state = player.state();
        let x: f32 = event.position.x.into();
        let width: f32 = window.bounds().size.width.into();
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
            self.error = Some(problem.to_string());
        }
        cx.notify();
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.player.as_ref().map(Player::state).unwrap_or_default();
        self.refresh_frame(&state, window, cx);
        let progress = if state.duration > 0.0 { (state.position / state.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };

        let stage = div().flex_1().w_full().flex().items_center().justify_center().bg(rgb(0x000000)).overflow_hidden();
        let stage = match (&self.frame, &self.error) {
            (Some(frame), _) => stage.child(img(frame.clone()).size_full().object_fit(ObjectFit::Contain)),
            (None, Some(error)) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (None, None) if state.active => stage.child(div().text_color(rgb(0x8a8f98)).child("Loading…")),
            (None, None) => stage.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(div().text_3xl().text_color(rgb(0xe6e8ec)).child("KodiYT"))
                    .child(div().text_color(rgb(0x8a8f98)).child("Scan to browse and control from your phone"))
                    .children(self.code.clone().map(|code| div().mt_4().rounded_xl().overflow_hidden().child(img(code).size(px(220.0)))))
                    .children(self.address.clone().map(|address| div().mt_3().text_sm().text_color(rgb(0x6b727c)).child(address))),
            ),
        };

        let bar = div()
            .h(px(BAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(BAR_PADDING))
            .px(px(BAR_PADDING))
            .bg(rgb(0x15171c))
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
                div().flex_1().h(px(6.0)).rounded_full().bg(rgba(0xffffff26)).child(div().h_full().rounded_full().bg(rgb(0xff4d4f)).w(gpui::relative(progress))),
            )
            .child(div().w(px(TIME_WIDTH)).flex().justify_end().text_sm().child(format!("{} / {}", clock(state.position), clock(state.duration))));

        div().size_full().flex().flex_col().bg(rgb(0x000000)).track_focus(&self.focus).on_key_down(cx.listener(Self::key)).child(stage).child(bar)
    }
}
