//! Keep the real scroll position clamped. Only translate the clipped viewport
//! for the part of a gesture that travels beyond an edge.
use gpui::{Context, Div, ScrollEvent, ScrollHandle, TouchPhase, Window, div, prelude::*, px};
use std::{cell::Cell, rc::Rc, time::Instant};

use super::Desktop;

#[derive(Default, Clone)]
pub(super) struct Scroll {
    handle: ScrollHandle,
    edge: Rc<Cell<Edge>>,
    activity: Rc<Cell<Option<Instant>>>,
}

#[derive(Clone, Copy, Default)]
struct Edge {
    pull: f32,
    last: Option<Instant>,
    released: bool,
}

impl Edge {
    // A critically damped return, evaluated in wall time regardless of frame rate.
    // Plain wheel events have no Ended phase, so allow a small gap between ticks.
    fn remaining(self, now: Instant) -> f32 {
        let Some(last) = self.last else { return 0. };
        let age = now.saturating_duration_since(last).as_secs_f32();
        let t = (age - if self.released { 0. } else { 0.065 }).max(0.) * 24.;
        self.pull * (1. + t) * (-t).exp()
    }

    fn advance(&mut self, offset: f32, max: f32, delta: f32, phase: TouchPhase, now: Instant, extent: f32) -> f32 {
        if matches!(phase, TouchPhase::Started | TouchPhase::Cancelled) {
            self.released = false;
        }
        let release = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
        let mut pull = self.remaining(now);
        // Reverse through the displacement actually on screen. A long drag
        // should never require a long gesture to get back into the list.
        let mut delta = delta;
        if extent > 0. && pull * delta < 0. {
            let returned = delta.abs().min(pull.abs()).copysign(delta);
            pull += returned;
            self.pull = pull;
            self.last = Some(now);
            delta -= returned;
        }
        let target = offset + delta;
        let clamped = target.clamp(-max, 0.);
        let excess = target - clamped;
        if extent <= 0. || max <= 0. {
            *self = Self::default();
        } else if excess != 0. {
            // macOS supplies its own momentum after finger-up. Allow one
            // impact, but don't keep re-starting the spring on every tail tick.
            if !self.released
                || self.pull.signum() != excess.signum()
                || self.pull == 0.
                || self.last.is_none_or(|last| now.duration_since(last).as_secs_f32() > 0.65)
            {
                let limit = (extent * 0.18).clamp(1., 88.);
                // Resistance grows as the viewport approaches its travel limit.
                let resistance = (1. - pull.abs() / limit).max(0.).powi(2);
                let movement = excess * 0.48 / (1. + excess.abs() * 0.48 / limit);
                self.pull = (pull + movement * resistance).clamp(-limit, limit);
                self.last = Some(now);
            }
        } else if delta != 0. {
            self.pull = 0.;
        }
        if release {
            self.pull = self.remaining(now);
            self.last = Some(now);
            self.released = true;
        }
        clamped
    }
}

impl Scroll {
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
        let thumb = div()
            .absolute()
            .rounded_full()
            .bg(gpui::rgba(0xffffff88))
            .opacity(((0.48 - age) / 0.24).clamp(0., 1.));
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
        let shift = self.edge.get().remaining(Instant::now());
        let shift = if shift.abs() > 0.25 {
            window.request_animation_frame();
            px(shift)
        } else {
            px(0.)
        };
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
                let (at, limit) = if horizontal {
                    (&mut offset.x, max.x)
                } else {
                    (&mut offset.y, max.y)
                };
                let mut edge = scroll.edge.get();
                *at = px(edge.advance(
                    (*at).into(),
                    limit.into(),
                    amount,
                    event.touch_phase,
                    Instant::now(),
                    if cx.reduce_motion() || crate::pairing::reduce_motion() {
                        0.
                    } else {
                        extent.into()
                    },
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

    #[test]
    fn edges_resist_and_settle_without_changing_the_scroll_range() {
        let now = Instant::now();
        for (start, delta, end) in [(-20., 80., 0.), (-80., -80., -100.)] {
            let mut edge = Edge::default();
            assert_eq!(edge.advance(start, 100., delta, TouchPhase::Started, now, 300.), end);
            let shift = edge.remaining(now);
            assert_eq!(shift.signum(), delta.signum());
            assert!(shift.abs() > 0. && shift.abs() < 30.);
            edge.advance(end, 100., 0., TouchPhase::Ended, now, 300.);
            edge.advance(end, 100., delta, TouchPhase::Moved, now + Duration::from_millis(50), 300.);
            assert!(edge.remaining(now + Duration::from_millis(50)).abs() < shift.abs());
            assert!(edge.remaining(now + Duration::from_millis(500)).abs() < 0.1);
        }
    }

    #[test]
    fn reverse_is_immediate_and_reduced_motion_and_short_lists_stay_still() {
        let now = Instant::now();
        let mut edge = Edge::default();
        edge.advance(0., 500., 2000., TouchPhase::Moved, now, 300.);
        assert!(edge.remaining(now) < 54.);
        let before = edge.remaining(now);
        assert_eq!(edge.advance(0., 500., -5., TouchPhase::Moved, now, 300.), 0.);
        assert!((edge.remaining(now) - (before - 5.)).abs() < 0.01);
        assert!(edge.advance(0., 500., -200., TouchPhase::Moved, now, 300.) < 0.);
        assert_eq!(edge.remaining(now), 0.);
        for (max, extent) in [(0., 300.), (50., 0.)] {
            edge.advance(0., max, 10., TouchPhase::Moved, now, extent);
            assert_eq!(edge.remaining(now), 0.);
        }
    }
}
