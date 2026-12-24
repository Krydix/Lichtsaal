//! Ghost light: an episode still suspended in the projector beam. Only the
//! exposure changes during playback. Titles and the timer stay independent.
mod artwork;
pub use artwork::develop;
use artwork::{smooth, wide};

use super::Layout;
use crate::browse::Scene;
use gpui::{
    Div, FontWeight, MouseButton, ObjectFit, RenderImage, Transformation, div,
    img, point, prelude::*, px, rgb, svg,
};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

// Coordinates in the 1672 by 940 auditorium. Keep the clock and hit target
// clear of the lens (470) and the left edge of the live credits (836).
const CENTER: f32 = 638.;
const WIDTH: f32 = 390.;
const IVORY: u32 = 0xfff9ec;
const FADE_IN: f32 = 1.26;
const DISSOLVE: f32 = 0.55;

#[derive(Default)]
pub struct GhostLight(Option<Showing>);

struct Showing {
    scene: Arc<Scene>,
    started: Instant,
    artwork: Option<Instant>,
    dismissed: Option<Instant>,
    reel_opacity: f32,
    seconds: u32,
}

pub struct Projection {
    pub scene: Arc<Scene>,
    pub moving: bool,
    art: Option<Arc<RenderImage>>,
    seconds: u32,
    exposure: f32,
    lettering: f32,
    mix: f32,
    dust: f32,
    interactive: bool,
}

impl GhostLight {
    /// Keep a single exposure across the handoff from look-ahead to countdown.
    /// The last second follows the reel clock, even across a pause or seek.
    pub fn frame(
        &mut self,
        now: Instant,
        scene: Option<&Arc<Scene>>,
        seconds: u32,
        exchange: Option<f32>,
        reduced: bool,
    ) -> Option<Projection> {
        if let Some(scene) = scene {
            let token = scene.upcoming()?.token;
            let active = self.0.get_or_insert_with(|| Showing::new(scene, now));
            if active.scene.upcoming()?.token != token || active.dismissed.is_some() {
                *active = Showing::new(scene, now);
            }
            active.scene = scene.clone();
            active.seconds = seconds;
        }
        let active = self.0.as_mut()?;
        // A cancellation during a fade must never make the image brighter.
        // Freeze the entrance and continue from the last reel exposure.
        let mut exit = if scene.is_none() {
            let at = *active.dismissed.get_or_insert(now);
            let t = now.saturating_duration_since(at).as_secs_f32() / DISSOLVE;
            active.reel_opacity * (1. - smooth(t))
        } else {
            active.reel_opacity = 1. - smooth(exchange.unwrap_or(0.) - 9.);
            active.reel_opacity
        };
        if exit <= 0. || (reduced && scene.is_none()) {
            self.0 = None;
            return None;
        }
        let now = active.dismissed.unwrap_or(now);
        let token = active.scene.upcoming()?.token;
        let art = active.scene.images.get(&format!("ghost:{token}")).cloned();
        let age = if reduced {
            FADE_IN
        } else {
            now.saturating_duration_since(active.started).as_secs_f32()
        };
        let mix = if art.is_some() {
            let at = *active.artwork.get_or_insert(now);
            if reduced || at == active.started {
                1.
            } else {
                smooth(now.saturating_duration_since(at).as_secs_f32() / DISSOLVE)
            }
        } else {
            0.
        };
        if reduced {
            exit = 1.;
        }
        Some(Projection {
            scene: active.scene.clone(),
            seconds: active.seconds,
            exposure: smooth(age / FADE_IN) * exit,
            lettering: smooth((age - 0.36) / 0.75) * exit,
            mix,
            dust: age,
            interactive: scene.is_some() && age > 0.3 && active.seconds > 0,
            moving: !reduced && (age < FADE_IN || (art.is_some() && mix < 1.) || scene.is_none()),
            art,
        })
    }
}

impl Showing {
    fn new(scene: &Arc<Scene>, now: Instant) -> Self {
        Self {
            scene: scene.clone(),
            started: now,
            artwork: None,
            dismissed: None,
            reel_opacity: 1.,
            seconds: 0,
        }
    }
}

fn radial(value: u8) -> Arc<RenderImage> {
    let pixels = image::RgbaImage::from_fn(256, 256, |x, y| {
        let r = (x as f32 - 127.5).hypot(y as f32 - 127.5) / 127.5;
        image::Rgba([value, value, value, (255. * (1. - r)) as u8])
    });
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]))
}

static LIGHT: LazyLock<Arc<RenderImage>> = LazyLock::new(|| radial(240));
static SHADE: LazyLock<Arc<RenderImage>> = LazyLock::new(|| radial(12));

/// How far a layer of dust has risen, from 0 to 1, and its opacity there.
fn drift(seconds: f32, layer: usize) -> (f32, f32) {
    let rise = (seconds / 8. + layer as f32 / 3.).fract();
    (rise, (rise * std::f32::consts::PI).sin().powi(2))
}

fn clock(seconds: u32) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

impl Layout {
    pub(super) fn ghost_light(self, p: &Projection, window: &gpui::Window) -> Div {
        let Some(next) = p.scene.upcoming() else {
            return div();
        };
        let u = self.0;
        let area = |x: f32, y: f32, w: f32, h: f32| {
            div()
                .absolute()
                .left(px((x - w / 2.) * u))
                .top(px((y - h / 2.) * u))
                .w(px(w * u))
                .h(px(h * u))
        };
        let halo = |art: &Arc<RenderImage>, y, w, h, opacity| {
            area(CENTER, y, w, h)
                .opacity(opacity)
                .child(img(art.clone()).size_full().object_fit(ObjectFit::Fill))
        };
        let mut beam = div()
            .absolute()
            .inset_0()
            .opacity(p.exposure)
            .child(halo(&LIGHT, 407., 444., 520., 0.46));
        let mut lift = 0.;
        if let Some(art) = &p.art {
            let size = art.size(0);
            let ratio = i32::from(size.width) as f32 / i32::from(size.height) as f32;
            let wide = wide(ratio);
            let h = 458_f32.min(428. / ratio) * (0.96 + 0.04 * p.exposure);
            lift = 41. * wide * p.mix;
            beam = beam.child(
                area(CENTER, 413. + 18. * wide, h * ratio, h)
                    .opacity(p.mix)
                    .child(img(art.clone()).size_full().object_fit(ObjectFit::Contain)),
            );
        }
        if p.mix < 1. {
            let long = p.seconds >= 60;
            let time = if long {
                clock(p.seconds)
            } else {
                p.seconds.to_string()
            };
            beam = beam.child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(1. - p.mix)
                    .child(halo(&SHADE, 418., 370., 370., 0.86))
                    .child(
                        area(CENTER, 418., 254., 254.).child(
                            svg()
                                .data(include_bytes!("leader.svg"))
                                .size_full()
                                .text_color(rgb(IVORY))
                                .opacity(0.7),
                        ),
                    )
                    .child(
                        area(CENTER, 418., 202., 170.)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(if long { 56. } else { 122. } * u))
                            .line_height(px(150. * u))
                            .child(time),
                    ),
            );
        }
        // Dust only ever rises. Each layer fades out before it starts again
        // lower down, while the others carry on. The film frames and the reel
        // change already draw this view, so the dust asks for no extra frames.
        for (i, dx) in [9., -11., 4.].into_iter().enumerate() {
            let (rise, opacity) = drift(p.dust, i);
            let sprite = svg()
                .data(include_bytes!("motes.svg"))
                .size_full()
                .text_color(rgb(IVORY))
                .opacity(0.62 * opacity)
                .with_transformation(Transformation::translate(point(
                    px(dx * (0.5 - rise) * u),
                    px(46. * (0.5 - rise) * u),
                )));
            beam = beam.child(area(632. - dx, 429. + 2. * dx, 306., 330.).child(sprite));
        }
        let y = 647. - lift + 14. * (1. - p.lettering);
        let text = |offset, height, size| {
            area(CENTER, y + offset, WIDTH, height)
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_size(px(size * u))
        };
        let rule = || div().w(px(61. * u)).h(px(1.3 * u)).bg(rgb(0xeae5da));
        // Measure the actual typeface, including fallback glyphs. Leave room
        // for two lines if squeezing onto one would make the title too small.
        let title: gpui::SharedString = next.title.replace(['\n', '\r'], " ").into();
        let mut style = window.text_style();
        style.font_family = crate::board::PROGRAMME.into();
        style.font_weight = FontWeight::BOLD;
        let run = style.to_run(title.len());
        let line = window
            .text_system()
            .shape_line(title.clone(), px(52. * u), &[run], None);
        let title_size = (52. * (WIDTH - 7.) * u / f32::from(line.width).max(1.)).clamp(30., 52.);
        // Elide a long series name before the season/episode and the clock.
        let (series, episode) = next
            .meta
            .rsplit_once(" · ")
            .map_or((next.meta.as_str(), None), |(series, id)| {
                (series, Some(id))
            });
        let meta = text(109., 32., 19.)
            .gap(px(10. * u))
            .child(div().truncate().child(series.to_uppercase()))
            .when_some(episode, |row, id| {
                row.child(div().flex_none().child(format!("·  {id}")))
            })
            .when(p.art.is_some() && p.seconds > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(1.5 * u))
                        .h(px(21. * u))
                        .bg(rgb(0xb6ad98)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(23. * u))
                        .child(clock(p.seconds)),
                )
            });
        let caption = div()
            .absolute()
            .inset_0()
            .opacity(p.lettering)
            .child(halo(&SHADE, y + 58., 633., 294., 0.92))
            .child(
                text(0., 26., 20.)
                    .gap(px(20. * u))
                    .child(rule())
                    .child("U P   N E X T")
                    .child(rule()),
            )
            .child(
                text(53., 76., title_size).child(
                    div()
                        .w_full()
                        .line_height(px(title_size * 1.04 * u))
                        .font_family(crate::board::PROGRAMME)
                        .font_weight(FontWeight::BOLD)
                        .line_clamp(if title_size > 36. { 1 } else { 2 })
                        .child(title),
                ),
            )
            .child(meta);
        div()
            .absolute()
            .inset_0()
            .font_family(crate::board::PLACARD)
            .text_color(rgb(IVORY))
            .child(beam)
            .child(caption)
            .when(p.interactive, |stage| {
                let scene = p.scene.clone();
                stage.child(
                    area(651., 481. - lift * 0.5, 360., 579. - lift)
                        .id("up-next-projection")
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            scene.play_upcoming();
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn episode(token: u64) -> Arc<Scene> {
        let mut scene = Scene::default();
        scene.following = Some(gateway::NextEpisode {
            token,
            id: 2,
            title: "Test episode".into(),
            meta: "Test show · S1 E2".into(),
            art: String::new(),
            seconds: 0,
            during_credits: false,
        });
        Arc::new(scene)
    }

    #[test]
    fn artwork_dissolves_in_without_restarting_the_title_or_countdown() {
        let mut light = GhostLight::default();
        let mut scene = episode(5);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let first = light.frame(start, Some(&scene), 69, None, false).unwrap();
        assert_eq!(first.exposure, 0.);
        assert!(!first.interactive);
        let fallback = light
            .frame(at(1500), Some(&scene), 68, None, false)
            .unwrap();
        assert!(fallback.interactive && !fallback.moving);
        assert_eq!(fallback.mix, 0.);
        assert_eq!(clock(fallback.seconds), "01:08");
        let s = Arc::make_mut(&mut scene);
        s.images.insert("ghost:5".into(), LIGHT.clone());
        s.next = s.following.take();
        light.frame(at(1600), Some(&scene), 10, Some(0.), false);
        let mid = light
            .frame(at(1810), Some(&scene), 10, Some(0.21), false)
            .unwrap();
        assert!(mid.moving && mid.mix > 0. && mid.mix < 1.);
        assert_eq!(mid.lettering, 1.);
        assert_eq!(clock(mid.seconds), "00:10");
        let done = light
            .frame(at(2300), Some(&scene), 10, Some(0.7), false)
            .unwrap();
        assert_eq!(done.mix, 1.);
        assert!(!done.moving);
        let replacement = light
            .frame(at(2400), Some(&episode(6)), 8, None, false)
            .unwrap();
        assert!(replacement.art.is_none());
        assert_eq!(replacement.exposure, 0.);
    }

    #[test]
    fn pause_seek_and_cancel_preserve_the_reel_fade() {
        let mut light = GhostLight::default();
        let scene = episode(4);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        light.frame(start, Some(&scene), 10, Some(0.), false);
        for time in [10, 40] {
            let p = light
                .frame(at(time), Some(&scene), 1, Some(9.5), false)
                .unwrap();
            assert_eq!(p.exposure, 0.5);
        }
        let back = light
            .frame(at(41), Some(&scene), 4, Some(6.), false)
            .unwrap();
        assert_eq!(back.exposure, 1.);
        light.frame(at(45), Some(&scene), 1, Some(9.5), false);
        let cancel = light.frame(at(46), None, 0, None, false).unwrap();
        assert_eq!(cancel.exposure, 0.5);
        assert!(!cancel.interactive);
        assert!(light.frame(at(47), None, 0, None, false).is_none());
        assert!(
            light
                .frame(at(48), Some(&scene), 0, Some(10.), false)
                .is_none()
        );
    }

    #[test]
    fn dust_rises_without_turning_back_or_popping() {
        for layer in 0..3 {
            let mut last = drift(0., layer);
            for i in 1..1000 {
                let next = drift(i as f32 / 60., layer);
                // It only returns to the bottom while it cannot be seen.
                assert!(next.0 > last.0 || last.1.max(next.1) < 0.001);
                assert!((next.1 - last.1).abs() < 0.01);
                last = next;
            }
        }
    }

    #[test]
    fn reduced_motion_shows_the_intermission_immediately() {
        let mut light = GhostLight::default();
        let now = Instant::now();
        let p = light
            .frame(now, Some(&episode(2)), 10, Some(0.), true)
            .unwrap();
        assert!(p.interactive && !p.moving);
        let later = light
            .frame(now + Duration::from_secs(3), Some(&episode(2)), 7, Some(3.), true)
            .unwrap();
        assert_eq!(later.dust, p.dust);
        assert_eq!((p.exposure, p.lettering), (1., 1.));
        assert!(light.frame(now, None, 0, None, true).is_none());
    }
}
