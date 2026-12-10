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
    frame: Option<Arc<RenderImage>>,
    frame_size: (usize, usize),
    pub focus: FocusHandle,
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{secs:02}") } else { format!("{minutes}:{secs:02}") }
}

impl PlayerView {
    pub fn new(source: Option<&str>, cx: &mut Context<Self>) -> Self {
        let mut error = None;
        let player = match Player::new().and_then(|player| {
            player.enable_video(|| {})?;
            if let Some(source) = source {
                player.play(source, None, 0.0, None)?;
            }
            Ok(player)
        }) {
            Ok(player) => Some(player),
            Err(problem) => {
                error = Some(problem.to_string());
                None
            }
        };
        Self { player, error, frame: None, frame_size: (0, 0), focus: cx.focus_handle() }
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
        if state.active {
            // Redraw at display rate while something is loaded; frames arrive from the decoder.
            window.request_animation_frame();
        }
        let progress = if state.duration > 0.0 { (state.position / state.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };

        let stage = div().flex_1().w_full().flex().items_center().justify_center().bg(rgb(0x000000)).overflow_hidden();
        let stage = match (&self.frame, &self.error) {
            (Some(frame), _) => stage.child(img(frame.clone()).size_full().object_fit(ObjectFit::Contain)),
            (None, Some(error)) => stage.child(div().text_color(rgb(0xff8a80)).child(error.clone())),
            (None, None) => stage.child(div().text_color(rgb(0x8a8f98)).child(if state.active { "Loading…" } else { "Nothing is playing" })),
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
