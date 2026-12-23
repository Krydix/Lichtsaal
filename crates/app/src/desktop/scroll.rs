//! Keep the real scroll position clamped. Only translate the clipped viewport
//! for the part of a gesture that travels beyond an edge.
//!
//! The edge follows the model AppKit uses for `NSScrollView`, as WebKit mirrors
//! it in `ScrollingEffectsController` and `ScrollAnimationRubberBand`:
//! - While a finger pushes past an edge, the raw travel accumulates as a force
//!   and the stretch on screen is the hyperbolic rubber band curve
//!   `(1 - 1 / (force * c / d + 1)) * d`, with `d` the viewport length.
//! - Travel back toward the content moves the stretch one to one.
//! - On release, or when momentum reaches an edge, the stretch springs back
//!   along `(x0 + v0 * 0.31 * t) * e^(-t * 20 / 1.6)`, carrying the velocity of
//!   the last events, and the rest of that momentum is ignored.
//! - Wheel notches never stretch.
//!
//! All three platforms share this one model. It reads the gesture phases the
//! platform reports, and infers the end of a gesture where none are reported.
use gpui::{Context, Div, ScrollDelta, ScrollEvent, ScrollHandle, TouchPhase, Window, div, prelude::*, px};
use std::{cell::Cell, rc::Rc, time::Instant};

use super::Desktop;

#[derive(Default, Clone)]
pub(super) struct Scroll {
    handle: ScrollHandle,
    edge: Rc<Cell<Edge>>,
    activity: Rc<Cell<Option<Instant>>>,
}

/// The hyperbolic coefficient of the stretch curve, as in `UIScrollView`.
const COEFFICIENT: f32 = 0.55;
/// AppKit's rubber band spring.
const STIFFNESS: f32 = 20.;
const AMPLITUDE: f32 = 0.31;
const PERIOD: f32 = 1.6;
/// Events further apart than this carry no velocity into the spring.
const VELOCITY_TIMEOUT: f32 = 0.1;
/// Without phases, a gesture has ended once its events pause this long.
const PHASELESS_GAP: f32 = 0.05;

fn elastic(force: f32, extent: f32) -> f32 {
    (1. - 1. / (force.abs() * COEFFICIENT / extent + 1.)) * extent * force.signum()
}

fn rebound(stretch: f32, extent: f32) -> f32 {
    let stretch_abs = stretch.abs().min(extent * 0.999);
    stretch_abs * extent / (COEFFICIENT * (extent - stretch_abs)) * stretch.signum()
}

#[derive(Clone, Copy)]
struct Spring {
    from: f32,
    velocity: f32,
    start: Instant,
}

impl Spring {
    fn at(self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        let x = (self.from + self.velocity * AMPLITUDE * t) * (-t * STIFFNESS / PERIOD).exp();
        // A bounce leaves the edge before it returns, so give it a moment.
        if t > 0.024 && x.abs() < 0.5 { 0. } else { x }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Input {
    #[default]
    Idle,
    /// A finger is down, between Started and Ended.
    Finger,
    /// The finger lifted. Further events are the platform's momentum.
    Coasting,
    /// Precise events with no phases. The gesture ends when they pause.
    Phaseless,
}

#[derive(Clone, Copy, Default)]
struct Edge {
    stretch: f32,
    force: f32,
    input: Input,
    spring: Option<Spring>,
    ignore_momentum: bool,
    /// The latest event of any kind, and the latest that moved.
    last: Option<Instant>,
    last_move: Option<Instant>,
    velocity: f32,
}

impl Edge {
    /// The displacement on screen at `now`.
    fn remaining(self, now: Instant) -> f32 {
        let mut edge = self;
        edge.settle(now);
        match edge.spring {
            Some(spring) => spring.at(now),
            None => edge.stretch,
        }
    }

    /// Whether the displacement is still changing on its own.
    fn animating(self, now: Instant) -> bool {
        let mut edge = self;
        edge.settle(now);
        edge.spring.is_some_and(|spring| spring.at(now) != 0.) || (edge.input == Input::Phaseless && edge.stretch != 0.)
    }

    fn spring(&mut self, velocity: f32, now: Instant) {
        self.spring = (self.stretch != 0.).then_some(Spring { from: self.stretch, velocity, start: now });
        self.stretch = 0.;
        self.force = 0.;
    }

    fn velocity_at(&self, now: Instant) -> f32 {
        match self.last_move {
            Some(last) if now.saturating_duration_since(last).as_secs_f32() < VELOCITY_TIMEOUT => self.velocity,
            _ => 0.,
        }
    }

    /// End a phaseless gesture once its events have paused.
    fn settle(&mut self, now: Instant) {
        if self.input != Input::Phaseless {
            return;
        }
        let Some(last) = self.last else { return };
        let end = last + std::time::Duration::from_secs_f32(PHASELESS_GAP);
        if now >= end {
            self.input = Input::Idle;
            self.spring(0., end);
        }
    }

    /// Take hold of whatever is on screen, as a finger landing on a bounce does.
    fn catch(&mut self, now: Instant, extent: f32) {
        let stretch = self.remaining(now);
        self.spring = None;
        self.stretch = stretch;
        self.force = rebound(stretch, extent);
        self.ignore_momentum = false;
        self.last = None;
        self.last_move = None;
        self.velocity = 0.;
    }

    #[allow(clippy::too_many_arguments)]
    fn advance(
        &mut self,
        offset: f32,
        max: f32,
        delta: f32,
        phase: TouchPhase,
        precise: bool,
        now: Instant,
        extent: f32,
    ) -> f32 {
        if extent <= 0. || max <= 0. {
            *self = Self::default();
            return (offset + delta).clamp(-max.max(0.), 0.);
        }
        self.settle(now);
        if !precise {
            // Wheel notches scroll, but never stretch, as on a Mac.
            return (offset + delta).clamp(-max, 0.);
        }
        match phase {
            TouchPhase::Started => {
                self.catch(now, extent);
                self.input = Input::Finger;
            }
            TouchPhase::Moved if self.input == Input::Idle => {
                self.catch(now, extent);
                self.input = Input::Phaseless;
            }
            TouchPhase::Moved
                if self.input == Input::Coasting
                    && self
                        .last
                        .is_none_or(|last| now.saturating_duration_since(last).as_secs_f32() > VELOCITY_TIMEOUT) =>
            {
                // A pause means these are no longer momentum events.
                self.catch(now, extent);
                self.input = Input::Phaseless;
            }
            _ => {}
        }
        if self.ignore_momentum && self.input == Input::Coasting {
            self.last = Some(now);
            return offset.clamp(-max, 0.);
        }
        if delta != 0. {
            if let Some(last) = self.last_move {
                let dt = now.saturating_duration_since(last).as_secs_f32();
                if dt > 0. {
                    self.velocity = if dt < VELOCITY_TIMEOUT { delta / dt } else { 0. };
                }
            } else {
                self.velocity = 0.;
            }
            self.last_move = Some(now);
        }
        self.last = Some(now);
        let mut offset = offset.clamp(-max, 0.);
        let mut delta = delta;
        if self.stretch != 0. && delta * self.stretch < 0. {
            // Travel back toward the content moves the stretch one to one.
            let back = delta.abs().min(self.stretch.abs()).copysign(delta);
            self.stretch += back;
            delta -= back;
            if self.stretch.abs() < 1e-3 {
                self.stretch = 0.;
            }
            self.force = rebound(self.stretch, extent);
        }
        if self.stretch != 0. {
            self.force += delta;
        } else {
            let target = offset + delta;
            offset = target.clamp(-max, 0.);
            self.force = target - offset;
        }
        self.stretch = if self.force == 0. { 0. } else { elastic(self.force, extent) };
        match phase {
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let velocity = if phase == TouchPhase::Ended { self.velocity_at(now) } else { 0. };
                self.input = Input::Coasting;
                self.ignore_momentum = self.stretch != 0.;
                self.spring(velocity, now);
            }
            _ if self.input == Input::Coasting && self.stretch != 0. => {
                // Momentum reached the edge. Bounce, and drop the rest of it.
                self.ignore_momentum = true;
                let velocity = self.velocity_at(now);
                self.spring(velocity, now);
            }
            _ => {}
        }
        offset
    }
}

impl Scroll {
    #[cfg(target_os = "macos")]
    pub fn position(&self) -> [f32; 2] {
        let p = self.handle.offset();
        [p.x.into(), p.y.into()]
    }

    #[cfg(target_os = "macos")]
    pub fn restore(&self, [x, y]: [f32; 2]) {
        self.handle.set_offset(gpui::point(px(x), px(y)));
    }

    pub fn key(&self, key: &str) {
        self.edge.set(Edge::default());
        self.activity.set(Some(Instant::now()));
        let mut offset = self.handle.offset();
        let max = self.handle.max_offset().y;
        let page = self.handle.bounds().size.height * 0.9;
        offset.y = match key {
            "home" => px(0.),
            "end" => -max,
            "up" => offset.y + px(56.),
            "down" => offset.y - px(56.),
            "pageup" => offset.y + page,
            "pagedown" => offset.y - page,
            _ => return,
        }
        .clamp(-max, px(0.));
        self.handle.set_offset(offset);
    }

    /// Whether the end of the content is within `distance` of the bottom of the view.
    pub fn near_end(&self, distance: f32) -> bool {
        let size = self.handle.bounds().size;
        if size.height <= px(0.) {
            return false;
        }
        f32::from(self.handle.max_offset().y + self.handle.offset().y) < distance
    }

    pub fn bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        self.handle.bounds()
    }

    /// Scroll just far enough to show `target`, given in window coordinates.
    pub fn reveal(&self, target: gpui::Bounds<gpui::Pixels>, horizontal: bool) {
        let view = self.handle.bounds();
        let (start, end, low, high, margin) = if horizontal {
            (target.left(), target.right(), view.left(), view.right(), px(24.))
        } else {
            (target.top(), target.bottom(), view.top(), view.bottom(), px(56.))
        };
        if high - low <= margin * 2. {
            return;
        }
        let shift = if start < low + margin || end - start > high - low - margin * 2. {
            low + margin - start
        } else if end > high - margin {
            high - margin - end
        } else {
            return;
        };
        let mut offset = self.handle.offset();
        let max = self.handle.max_offset();
        if horizontal {
            offset.x = (offset.x + shift).clamp(-max.x, px(0.));
        } else {
            offset.y = (offset.y + shift).clamp(-max.y, px(0.));
        }
        self.edge.set(Edge::default());
        self.activity.set(Some(Instant::now()));
        self.handle.set_offset(offset);
    }

    fn indicator(&self, horizontal: bool, extent: f32, window: &Window) -> Option<Div> {
        let age = self.activity.get()?.elapsed().as_secs_f32();
        let max = self.handle.max_offset();
        let offset = self.handle.offset();
        let (max, offset) = if horizontal { (max.x, offset.x) } else { (max.y, offset.y) };
        let max = f32::from(max);
        if age >= 0.48 || max <= 0. || extent < 32. {
            return None;
        }
        window.request_animation_frame();
        let track = extent - 6.;
        let length = (track * extent / (extent + max)).max(24.);
        let at = 3. + (track - length) * (-f32::from(offset) / max).clamp(0., 1.);
        let thumb =
            div().absolute().rounded_full().bg(gpui::rgba(0xffffff88)).opacity(((0.48 - age) / 0.24).clamp(0., 1.));
        Some(if horizontal {
            thumb.bottom(px(2.)).left(px(at)).w(px(length)).h(px(3.))
        } else {
            thumb.right(px(2.)).top(px(at)).h(px(length)).w(px(4.))
        })
    }

    fn projected_offset(&self, scale: f32) -> gpui::Point<gpui::Pixels> {
        self.handle.offset() * scale
    }

    pub fn pane(
        &self, id: &'static str, horizontal: bool, content: Div, window: &Window, cx: &Context<Desktop>, projected: bool,
    ) -> Div {
        if projected {
            // A second scroll handle would clamp to a different maximum at
            // every scale, especially on the last row. Translate the contents
            // once within a stationary clip and leave the live handle alone.
            let offset = self.projected_offset(f32::from(window.rem_size()) / 16.);
            return div().relative().overflow_hidden().child(
                div().relative().w_full().when(!horizontal, |s| s.h_full())
                    .left(offset.x).top(offset.y).child(content),
            );
        }
        let size = self.handle.bounds().size;
        let extent = if horizontal { size.width } else { size.height };
        let now = Instant::now();
        let edge = self.edge.get();
        if edge.animating(now) {
            window.request_animation_frame();
        }
        let shift = px(edge.remaining(now));
        let scroll = self.clone();
        div()
            .relative()
            .overflow_hidden()
            .on_scroll(cx.listener(move |_, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                let (x, y) = (f32::from(delta.x), f32::from(delta.y));
                let sideways = x.abs() > y.abs() || event.modifiers.shift;
                if (x != 0. || y != 0.) && horizontal != sideways {
                    return;
                }
                let amount = if horizontal && x != 0. { x } else { y };
                let mut offset = scroll.handle.offset();
                let max = scroll.handle.max_offset();
                let (at, limit) = if horizontal { (&mut offset.x, max.x) } else { (&mut offset.y, max.y) };
                let mut edge = scroll.edge.get();
                *at = px(edge.advance(
                    (*at).into(),
                    limit.into(),
                    amount,
                    event.touch_phase,
                    matches!(event.delta, ScrollDelta::Pixels(_)),
                    Instant::now(),
                    if cx.reduce_motion() || crate::pairing::reduce_motion() { 0. } else { extent.into() },
                ));
                scroll.edge.set(edge);
                scroll.handle.set_offset(offset);
                if amount != 0. {
                    scroll.activity.set(Some(Instant::now()));
                    cx.stop_propagation();
                }
                cx.notify();
            }))
            .child(
                div()
                    .id(id)
                    .relative()
                    .w_full()
                    .when(horizontal, |s| s.left(shift))
                    .when(!horizontal, |s| s.h_full().top(shift))
                    .track_scroll(&self.handle)
                    .overflow_hidden()
                    .child(content),
            )
            .children(self.indicator(horizontal, extent.into(), window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_scales_both_scroll_axes_without_mutating_the_live_offset() {
        let pane = Scroll::default();
        for original in [gpui::point(px(-725.5), px(0.)), gpui::point(px(0.), px(-1580.25))] {
            pane.handle.set_offset(original);
            for tick in (1..=36).chain((1..=36).rev()) {
                let scale = tick as f32 / 36.;
                assert_eq!(pane.projected_offset(scale), original * scale);
                assert_eq!(pane.handle.offset(), original);
            }
        }
    }
    use std::time::Duration;

    fn ms(now: Instant, ms: u64) -> Instant {
        now + Duration::from_millis(ms)
    }

    #[test]
    fn a_drag_past_the_edge_follows_the_hyperbolic_curve() {
        let now = Instant::now();
        let mut edge = Edge::default();
        assert_eq!(edge.advance(-20., 500., 0., TouchPhase::Started, true, now, 300.), -20.);
        // Twenty points reach the edge, the other three hundred stretch it.
        assert_eq!(edge.advance(-20., 500., 320., TouchPhase::Moved, true, ms(now, 16), 300.), 0.);
        let expected = (1. - 1. / (0.55 + 1.)) * 300.;
        assert!((edge.remaining(ms(now, 16)) - expected).abs() < 0.01);
        // The stretch holds while the finger stays down.
        assert!((edge.remaining(ms(now, 900)) - expected).abs() < 0.01);
        // The bottom edge stretches the other way.
        let mut edge = Edge::default();
        edge.advance(-500., 500., 0., TouchPhase::Started, true, now, 300.);
        assert_eq!(edge.advance(-500., 500., -300., TouchPhase::Moved, true, now, 300.), -500.);
        assert!((edge.remaining(now) + expected).abs() < 0.01);
    }

    #[test]
    fn travel_back_moves_the_stretch_one_to_one_then_scrolls() {
        let now = Instant::now();
        let mut edge = Edge::default();
        edge.advance(0., 500., 0., TouchPhase::Started, true, now, 300.);
        edge.advance(0., 500., 2000., TouchPhase::Moved, true, now, 300.);
        let before = edge.remaining(now);
        assert_eq!(edge.advance(0., 500., -5., TouchPhase::Moved, true, ms(now, 10), 300.), 0.);
        assert!((edge.remaining(now) - (before - 5.)).abs() < 0.01);
        assert!((edge.advance(0., 500., -before, TouchPhase::Moved, true, ms(now, 20), 300.) + 5.).abs() < 0.01);
        assert_eq!(edge.remaining(ms(now, 20)), 0.);
    }

    #[test]
    fn release_springs_back_along_appkits_curve() {
        let now = Instant::now();
        let mut edge = Edge::default();
        edge.advance(0., 500., 0., TouchPhase::Started, true, now, 300.);
        edge.advance(0., 500., 100., TouchPhase::Moved, true, now, 300.);
        let held = edge.remaining(now);
        // The finger rests before it lifts, so no velocity carries over.
        edge.advance(0., 500., 0., TouchPhase::Ended, true, ms(now, 500), 300.);
        for t in [0.05f32, 0.1, 0.2] {
            let at = ms(now, 500 + (t * 1000.) as u64);
            assert!((edge.remaining(at) - held * (-t * 12.5).exp()).abs() < 0.05);
        }
        assert_eq!(edge.remaining(ms(now, 1000)), 0.);
        assert!(!edge.animating(ms(now, 1000)));
        // Momentum after the release is ignored.
        assert_eq!(edge.advance(0., 500., 30., TouchPhase::Moved, true, ms(now, 510), 300.), 0.);
        assert!(edge.remaining(ms(now, 520)) < held);
    }

    #[test]
    fn momentum_into_an_edge_bounces_out_and_back() {
        let now = Instant::now();
        let mut edge = Edge::default();
        edge.advance(-200., 500., 0., TouchPhase::Started, true, now, 300.);
        edge.advance(-200., 500., 40., TouchPhase::Moved, true, ms(now, 10), 300.);
        assert_eq!(edge.advance(-160., 500., 0., TouchPhase::Ended, true, ms(now, 20), 300.), -160.);
        let mut offset = -160.;
        let mut t = 20;
        while offset < 0. && t < 400 {
            t += 10;
            offset = edge.advance(offset, 500., 45., TouchPhase::Moved, true, ms(now, t), 300.);
        }
        assert_eq!(offset, 0.);
        let hit = ms(now, t);
        let first = edge.remaining(hit);
        assert!(first > 0.);
        // The momentum of 4500 points per second carries it further out first.
        let peak = (1..30).map(|step| edge.remaining(hit + Duration::from_millis(step * 5))).fold(0f32, f32::max);
        assert!(peak > first + 5. && peak < 60.);
        // The remaining momentum events don't move anything.
        assert_eq!(edge.advance(0., 500., 40., TouchPhase::Moved, true, hit + Duration::from_millis(10), 300.), 0.);
        assert_eq!(edge.remaining(hit + Duration::from_millis(700)), 0.);
    }

    #[test]
    fn phaseless_gestures_settle_after_a_pause_and_notches_never_stretch() {
        let now = Instant::now();
        let mut edge = Edge::default();
        edge.advance(0., 500., 60., TouchPhase::Moved, true, now, 300.);
        let held = edge.remaining(ms(now, 40));
        assert!(held > 0.);
        assert!(edge.remaining(ms(now, 150)) < held);
        assert_eq!(edge.remaining(ms(now, 800)), 0.);
        let mut edge = Edge::default();
        assert_eq!(edge.advance(0., 500., 3., TouchPhase::Moved, false, now, 300.), 0.);
        assert_eq!(edge.remaining(now), 0.);
    }

    #[test]
    fn reduced_motion_and_short_lists_stay_still() {
        let now = Instant::now();
        for (max, extent) in [(0., 300.), (50., 0.)] {
            let mut edge = Edge::default();
            edge.advance(0., max, 10., TouchPhase::Started, true, now, extent);
            edge.advance(0., max, 10., TouchPhase::Moved, true, now, extent);
            assert_eq!(edge.remaining(now), 0.);
        }
    }
}
