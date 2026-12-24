//! Coordinates are in the same 1672 x 940 space as the projector artwork.
//! The camera glides on every display refresh. Only the gate weave and lamp
//! flicker keep the cadence of film. Playback itself uses its own clock.
use super::{CENTER, HEIGHT, Layout, WIDTH};
use std::time::Instant;

const SCREEN_Y: f32 = 425.;
// Hold the camera still while the lit plate dissolves into the depth
// layers. A moving double exposure would split the lens and curtain edges.
const DISSOLVE: f32 = 0.375;
const LENGTH: f32 = DISSOLVE + 1.12;
// Camera positions per second. Every refresh of a 60 or 120 Hz display gets
// its own position.
const GRID: f32 = 120.;

#[derive(Default)]
pub enum Camera {
    #[default]
    Home,
    Moving {
        since: Instant,
        from: f32,
        returning: bool,
    },
    Inside,
    Projected,
}

pub enum View {
    Home,
    // Stop at the live image on the paper, before the dissolve to a card.
    Credits,
    // Loading and seeking do not change the camera position.
    Hold,
    Live,
}

impl Camera {
    pub fn update(
        &mut self,
        view: View,
        now: Instant,
        w: f32,
        h: f32,
        reduced: bool,
    ) -> Option<Shot> {
        let credits = matches!(view, View::Credits);
        let returning = match view {
            View::Credits => !matches!(self, Self::Home),
            View::Home => true,
            View::Live => false,
            View::Hold => {
                // A prompt or a new load supersedes an outgoing still immediately.
                if self.returning() {
                    *self = Self::Home;
                }
                return None;
            }
        };
        // Use the very same path and film cadence in both directions. If the
        // destination changes midway, reverse at the current camera position.
        let position = match *self {
            Self::Home => 0.,
            Self::Inside => LENGTH,
            Self::Projected => DISSOLVE,
            Self::Moving {
                since,
                from,
                returning,
            } => {
                let elapsed = now.duration_since(since).as_secs_f32();
                (if returning {
                    from - elapsed
                } else {
                    from + elapsed
                })
                .clamp(0., LENGTH)
            }
        };
        if credits
            && !reduced
            && Layout::fit(w, h).0 >= 0.5
            && ((returning && position <= DISSOLVE) || (!returning && position >= DISSOLVE))
        {
            *self = Self::Projected;
            return Some(Shot::at(w, h, DISSOLVE));
        }
        let target = if returning { 0. } else { LENGTH };
        if position == target || reduced || Layout::fit(w, h).0 < 0.5 {
            *self = if returning { Self::Home } else { Self::Inside };
            return None;
        }
        if !matches!(self, Self::Moving { returning: direction, .. } if *direction == returning) {
            *self = Self::Moving {
                since: now,
                from: position,
                returning,
            };
        }
        Some(Shot::at(w, h, position))
    }

    pub fn returning(&self) -> bool {
        matches!(
            self,
            Self::Moving {
                returning: true,
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

impl Plane {
    pub fn x(self, x: f32) -> f32 {
        self.x + self.scale * x
    }
    pub fn y(self, y: f32) -> f32 {
        self.y + self.scale * y
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Shot {
    pub room: Plane,
    pub booth: Plane,
    pub drape: Plane,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub mono: f32,
    pub veil: f32,
    pub plate: f32,
    pub ink: f32,
    pub phase: f32,
    pub elapsed: f32,
}

fn smooth(t: f32) -> f32 {
    let v = t.clamp(0., 1.);
    v * v * (3. - 2. * v)
}

impl Shot {
    pub fn at(w: f32, h: f32, elapsed: f32) -> Self {
        let start = Layout::fit(w, h).0;
        // The entire window, including any letterboxing, fits on the paper.
        // No reflow or stretching as the image takes over the viewport.
        let end = (w / 708.).max(h / 592.);
        let tick = (elapsed * 24.).floor();
        // Text on the moving screen is rasterized once for each size, and GPUI
        // keeps those glyphs. A fixed grid of times bounds the number of sizes.
        let t = (elapsed * GRID).round() / GRID;
        let phase = smooth((t - DISSOLVE) / 1.07);
        // Fade the type first. Keep exposure continuous between film ticks
        // and give the renderer a frame to upload the incoming artwork.
        let ink = 1. - smooth((elapsed - 0.025) / 0.15);
        let plate = 1. - smooth((elapsed - 0.08) / (DISSOLVE - 0.08));
        let zoom = start * (end / start).powf(phase);
        let shift = (end - zoom) / (end - start);
        let weave = (phase * std::f32::consts::PI).sin();
        let cx = w * 0.5
            + (CENTER - WIDTH * 0.5) * start * shift
            + (tick * 2.7).sin() * weave * start;
        let cy = h * 0.5
            + (SCREEN_Y - HEIGHT * 0.5) * start * shift
            + (tick * 4.9).sin() * weave * start * 1.6;
        let room = Plane {
            x: cx - CENTER * zoom,
            y: cy - SCREEN_Y * zoom,
            scale: zoom,
        };
        // The lens and the beam share a vertical anchor. The foreground
        // housing travels faster than the balcony, and the drapes faster still.
        let near = zoom * (1. + 1.45 * phase);
        let booth = Plane {
            x: cx - CENTER * near,
            y: room.y(515.) - 515. * near,
            scale: near,
        };
        let front = zoom * (1. + 4. * phase);
        let drape = Plane {
            x: cx - CENTER * front,
            y: cy - SCREEN_Y * front,
            scale: front,
        };
        let width = w * zoom / end;
        let height = h * zoom / end;
        let mono = 1. - smooth((elapsed - DISSOLVE - 0.61) / 0.48);
        let veil = mono * (0.105 + 0.02 * (tick * 2.3).sin());
        Self {
            room,
            booth,
            drape,
            x: cx - width / 2.,
            y: cy - height / 2.,
            width,
            height,
            mono,
            veil,
            plate,
            ink,
            phase,
            elapsed: t,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn credits_stay_live_until_a_stinger_or_the_next_card() {
        let start = Instant::now();
        for end in [View::Live, View::Home] {
            let mut camera = Camera::Inside;
            for secs in [0, 2, 90] {
                let shot = camera
                    .update(
                        View::Credits,
                        start + Duration::from_secs(secs),
                        1120.,
                        680.,
                        false,
                    )
                    .unwrap();
                assert_eq!(shot.plate, 0.);
                if secs > 0 {
                    assert_eq!(shot.phase, 0.);
                }
            }
            assert!(matches!(camera, Camera::Projected));
            let shot = camera
                .update(end, start + Duration::from_secs(91), 1120., 680., false)
                .unwrap();
            assert_eq!(shot.phase, 0.);
        }
    }

    #[test]
    fn only_a_new_departure_moves_the_camera() {
        let t = Instant::now();
        let mut camera = Camera::Home;
        assert!(camera.update(View::Live, t, 1120., 680., false).is_some());
        assert!(
            camera
                .update(
                    View::Live,
                    t + Duration::from_millis(1200),
                    1120.,
                    680.,
                    false
                )
                .unwrap()
                .phase
                > 0.7
        );
        assert!(
            camera
                .update(View::Live, t + Duration::from_secs(2), 1120., 680., false)
                .is_none()
        );
        assert!(
            camera
                .update(View::Live, t + Duration::from_secs(5), 1120., 680., false)
                .is_none()
        );
        assert!(
            Camera::Home
                .update(View::Live, t, 1120., 680., true)
                .is_none()
        );
        assert!(
            Camera::Home
                .update(View::Live, t, 600., 400., false)
                .is_none()
        );
    }

    #[test]
    fn connecting_and_buffering_do_not_start_or_repeat_the_shot() {
        let start = Instant::now();
        let mut camera = Camera::Home;
        let mut update = |view, second| {
            camera.update(
                view,
                start + Duration::from_secs(second),
                1120.,
                680.,
                false,
            )
        };
        assert!(update(View::Home, 0).is_none());
        assert!(update(View::Home, 1).is_none());
        assert!(update(View::Hold, 2).is_none());
        assert_eq!(update(View::Live, 10).unwrap().phase, 0.);
        assert!(update(View::Live, 12).is_none());
        assert!(update(View::Hold, 13).is_none());
        assert!(update(View::Live, 15).is_none());
        assert_eq!(update(View::Home, 16).unwrap().phase, 1.);
        assert!(update(View::Home, 18).is_none());
        assert_eq!(update(View::Live, 19).unwrap().mono, 1.);
    }

    #[test]
    fn stop_retraces_the_exact_path_and_can_be_interrupted() {
        let start = Instant::now();
        let mut camera = Camera::Home;
        let mut step =
            |view, ms| camera.update(view, start + Duration::from_millis(ms), 1120., 680., false);
        step(View::Live, 0);
        let forward = step(View::Live, 695).unwrap();
        assert!(step(View::Live, 1500).is_none());
        assert_eq!(step(View::Home, 2000).unwrap().mono, 0.);
        let back = step(View::Home, 2800).unwrap();
        assert!((forward.phase - back.phase).abs() < 0.0001);
        assert!((forward.booth.x - back.booth.x).abs() < 0.01);
        assert_eq!(step(View::Live, 2800).unwrap().width, back.width);
        let interrupted = step(View::Live, 3010).unwrap();
        assert_eq!(step(View::Home, 3010).unwrap().width, interrupted.width);
        assert!(step(View::Home, 4000).is_none());
        assert!(matches!(camera, Camera::Home));
        camera = Camera::Inside;
        assert!(
            camera
                .update(View::Home, start, 1120., 680., true)
                .is_none()
        );
        assert!(matches!(camera, Camera::Home));
    }

    #[test]
    fn the_camera_moves_on_every_refresh_without_stepping() {
        for hz in [60, 120] {
            let widths: Vec<_> = (0..=(LENGTH * hz as f32) as u32)
                .map(|i| Shot::at(1920., 1080., i as f32 / hz as f32).width)
                .collect();
            let first = (DISSOLVE * hz as f32).ceil() as usize + 1;
            let last = ((DISSOLVE + 1.07) * hz as f32) as usize - 1;
            for pair in widths[first..last].windows(2) {
                let step = pair[1] - pair[0];
                assert!(step > 0. && step < 30. * 60. / hz as f32, "{hz} Hz: {step}");
            }
        }
    }

    #[test]
    fn both_cuts_match_the_idle_plate_before_any_parallax() {
        let start = Instant::now();
        for (w, h) in [(1672., 940.), (1120., 680.), (1920., 810.)] {
            let mut camera = Camera::Home;
            let mut prev = (1., 1.);
            let mut back = Camera::Inside;
            back.update(View::Home, start, w, h, false);
            let end = start + Duration::from_secs_f32(LENGTH);
            for ms in 0..=(DISSOLVE * 1000.) as u64 {
                let t = Duration::from_millis(ms);
                let shot = camera.update(View::Live, start + t, w, h, false).unwrap();
                if ms == 0 {
                    assert_eq!((shot.plate, shot.ink), (1., 1.));
                }
                assert!(shot.plate <= prev.0 && shot.ink <= prev.1);
                assert!(shot.ink <= shot.plate);
                assert_eq!(shot.phase, 0.);
                let scale = Layout::fit(w, h).0;
                for layer in [shot.booth, shot.room, shot.drape] {
                    assert_eq!(layer.scale, scale);
                    assert!((layer.x - (w - WIDTH * scale) / 2.).abs() < 0.001);
                    assert!((layer.y - (h - HEIGHT * scale) / 2.).abs() < 0.001);
                }
                let elapsed = Duration::from_secs_f32(DISSOLVE) - t;
                let at = end - elapsed;
                if let Some(reverse) = back.update(View::Home, at, w, h, false) {
                    let forward = Shot::at(w, h, elapsed.as_secs_f32());
                    assert!((reverse.plate - forward.plate).abs() < 0.00001);
                    assert!((reverse.ink - forward.ink).abs() < 0.00001);
                } else {
                    assert_eq!(at, end);
                }
                prev = (shot.plate, shot.ink);
            }
            assert_eq!(prev, (0., 0.));
        }
    }

    #[test]
    fn live_image_stays_on_the_screen_and_ends_edge_to_edge() {
        for (w, h) in [(1120., 680.), (3840., 2160.), (1920., 810.), (920., 1100.)] {
            let first = Shot::at(w, h, 0.);
            let mut last_width = 0.;
            for i in 0..=(LENGTH * 24.).ceil() as u32 {
                let s = Shot::at(w, h, i as f32 / 24.);
                assert!(s.width + 0.001 >= last_width);
                assert!((s.width / s.height - w / h).abs() < 0.001);
                assert!((s.x + s.width / 2. - s.room.x(CENTER)).abs() < 0.01);
                assert!((s.booth.y(515.) - s.room.y(515.)).abs() < 0.01);
                assert!(s.drape.scale >= s.booth.scale && s.booth.scale >= s.room.scale);
                last_width = s.width;
            }
            assert_eq!(first.mono, 1.);
            assert!(first.x >= first.room.x(830.) && first.y >= first.room.y(120.));
            let end = Shot::at(w, h, LENGTH);
            assert!(end.x.abs() < 0.01 && end.y.abs() < 0.01);
            assert!((end.width - w).abs() < 0.01 && (end.height - h).abs() < 0.01);
            assert_eq!((end.mono, end.veil), (0., 0.));
        }
    }
}
