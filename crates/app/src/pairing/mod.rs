//! The screen supplies the light behind the transparent guest QR code.
mod camera;
mod exchange;
mod ghost_light;
mod intermission;
mod layers;
pub use camera::{Camera, View};
pub use exchange::{ReelClock, Reels};
pub use ghost_light::{GhostLight, Projection, develop};
pub use layers::{grain, prepare};

pub enum Card {
    Next(Arc<crate::browse::Scene>),
    Pair(Arc<RenderImage>),
    Connected(usize),
    Waiting {
        title: String,
        status: &'static str,
    },
}

use gpui::{
    Div, Easing, FontWeight, RenderImage, TimedTransformation, Transformation, Window, div, img, point,
    prelude::*, px, radians, rgb, size, svg,
};
use std::f32::consts::TAU;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

const WIDTH: f32 = 1672.;
const HEIGHT: f32 = 940.;
const CENTER: f32 = 1190.;
const READY: u32 = 60;
// In plate pixels per second. Advance less than half a pitch per frame
// at 24 fps so the perforations never appear to run backwards.
const FILM_SPEED: f32 = 120.;
const PITCH: f32 = 14.;
// The idle scene only moves sprites, without drawing the view again.
const IDLE_FPS: f32 = 60.;

static CLOCK: OnceLock<Instant> = OnceLock::new();

/// Call right after creating the application. GPUI starts its animation clock
/// there, and this one has to agree with it when a reel change takes over.
pub fn start_clock() {
    CLOCK.get_or_init(Instant::now);
}

fn film_clock() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64() * f64::from(FILM_SPEED)
}

struct FilmRun {
    // First visible point outside the winding, then the guide wheel center.
    // These follow the tangents drawn by design/pairing/projector.m.
    exit: (f32, f32),
    guide: (f32, f32),
    // Radius of wound film. Negative unwinds, positive takes up.
    roll: f32,
}

const SUPPLY: FilmRun = FilmRun {
    exit: (152.73, 349.26),
    guide: (149., 507.),
    roll: -72.,
};
const TAKE_UP: FilmRun = FilmRun {
    exit: (373.52, 373.58),
    guide: (350., 474.),
    roll: 35.,
};

impl FilmRun {
    // The local y axis of the strip points down from the reel to the guide.
    fn angle(&self) -> f32 {
        (self.exit.0 - self.guide.0).atan2(self.guide.1 - self.exit.1)
    }

    fn travel(&self) -> (f32, f32) {
        let (sin, cos) = self.angle().sin_cos();
        let distance = -self.roll.signum() * PITCH;
        (-sin * distance, cos * distance)
    }
}

static DARK: LazyLock<Arc<RenderImage>> = LazyLock::new(|| plate(include_bytes!("dark.jpg")));
static LIT: LazyLock<Arc<RenderImage>> = LazyLock::new(|| plate(include_bytes!("lit.jpg")));

#[derive(Default)]
pub struct Projector {
    started: Option<Instant>,
    finished: bool,
    pub card: Option<Card>,
    pub reels: Reels,
}

fn plate(bytes: &[u8]) -> Arc<RenderImage> {
    // Both assets are monochrome, so the RGBA and BGRA values are identical.
    let pixels = image::load_from_memory(bytes)
        .expect("embedded projector plate")
        .into_rgba8();
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]))
}

#[cfg(target_os = "macos")]
pub fn reduce_motion() -> bool {
    // SAFETY: render runs on the main thread. NSWorkspace returns its shared
    // singleton and the accessibility preference is a BOOL property.
    unsafe {
        let workspace: *mut objc2::runtime::AnyObject =
            objc2::msg_send![objc2::class!(NSWorkspace), sharedWorkspace];
        objc2::msg_send![workspace, accessibilityDisplayShouldReduceMotion]
    }
}

#[cfg(not(target_os = "macos"))]
pub fn reduce_motion() -> bool {
    platform::reduce_motion()
}

#[derive(Clone, Copy)]
struct Layout(f32);

pub fn has_room(w: f32, h: f32) -> bool {
    Layout::fit(w, h).0 >= 0.5
}

/// The illuminated rectangle on the 1672 × 940 plate. The compact
/// layout replaces the plate with a centred pairing card.
pub fn screen_rect(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let u = Layout::fit(w, h).0;
    if u < 0.5 {
        let side = (h - 106.).min(w - 20.).clamp(72., 260.);
        return ((w - side) / 2., (h - side) / 2., side, side);
    }
    (
        (w - WIDTH * u) / 2. + 800. * u,
        (h - HEIGHT * u) / 2. + 85. * u,
        780. * u,
        670. * u,
    )
}

impl Layout {
    fn fit(w: f32, h: f32) -> Self {
        Self((w / WIDTH).min(h / HEIGHT))
    }

    /// GPUI rasterizes vector art and keeps every size it is asked for. Choose
    /// from a few sizes while the camera moves, and let the GPU do the rest.
    fn raster(self, side: f32) -> f32 {
        let step = 2f32.powf((self.0.log2() * 4.).floor() / 4.);
        (side * step).round().max(1.)
    }

    /// Vector art centered on the plate, and the scale that brings it to size.
    fn art(self, data: &[u8], (x, y): (f32, f32), side: f32) -> (gpui::Svg, f32) {
        let raster = self.raster(side);
        let art = svg()
            .data(data)
            .absolute()
            .size(px(raster))
            .left(px(x * self.0 - raster / 2.))
            .top(px(y * self.0 - raster / 2.));
        (art, side * self.0 / raster)
    }

    fn label(self, y: f32, font: f32, text: impl Into<String>) -> Div {
        div()
            .absolute()
            .left(px((CENTER - 380.) * self.0))
            .top(px((y - font * 0.63) * self.0))
            .w(px(760. * self.0))
            .text_size(px(font * self.0))
            .line_height(px(font * 1.26 * self.0))
            .text_center()
            .text_color(rgb(0x101010))
            .child(text.into())
    }

    fn strip(self, run: &FilmRun, motion: bool, pitch: f32) -> Div {
        let (x, y) = run.exit;
        let (gx, gy) = run.guide;
        let u = self.0;
        // Overscan both ends by more than two pitches. Clip behind the winding
        // and just above the guide so the repeat never exposes a loose end.
        let side = 16. * PITCH;
        let (strip, scale) = self.art(
            include_bytes!("film.svg"),
            ((x - gx) / 2. + 6., (gy - y) / 2.),
            side,
        );
        let strip = strip.text_color(rgb(0x9c9c9c));
        let (dx, dy) = run.travel();
        let at = |pitch: f32| {
            Transformation::rotate(radians(run.angle()))
                .with_scaling(size(scale, scale))
                .with_translation(point(px(dx * u * pitch), px(dy * u * pitch)))
        };
        let strip = if motion {
            strip.with_timed_transformation(
                TimedTransformation::new(Duration::from_secs_f64(f64::from(PITCH / FILM_SPEED)))
                    .from(at(pitch))
                    .to(at(pitch + 1.))
                    .with_max_fps(IDLE_FPS),
            )
        } else {
            strip.with_transformation(at(pitch))
        };
        div()
            .absolute()
            .left(px((gx - 6.) * u))
            .top(px(y * u))
            .w(px((x - gx + 12.) * u))
            .h(px((gy - y - 7.) * u))
            .overflow_hidden()
            .child(strip)
    }

    fn reel(self, center: (f32, f32), radius: f32, roll: f32, motion: bool, start: f32) -> impl IntoElement {
        let (reel, scale) = self.art(include_bytes!("reel.svg"), center, 2. * radius);
        let reel = reel.text_color(rgb(0x0d0d0d));
        let at = |angle: f32| Transformation::rotate(radians(angle)).with_scaling(size(scale, scale));
        // Both spools transport the same length of film per second. GPUI
        // moves just the sprites after the initial countdown finishes.
        if motion {
            let turn = f64::from(TAU * roll.abs() / FILM_SPEED);
            reel.with_timed_transformation(
                TimedTransformation::new(Duration::from_secs_f64(turn))
                    .from(at(start))
                    .to(at(start + TAU * roll.signum()))
                    .with_max_fps(IDLE_FPS),
            )
        } else {
            reel.with_transformation(at(start))
        }
    }

    fn transport(self, stage: Div, motion: bool, reels: Reels) -> Div {
        let pitch = exchange::pitch(reels.offset);
        let turn = |roll| exchange::turn(reels.offset, roll);
        stage
            .child(self.strip(&SUPPLY, motion, pitch))
            .child(self.strip(&TAKE_UP, motion, pitch))
            .child(self.reel((221., 321.), 116., SUPPLY.roll, motion, turn(SUPPLY.roll)))
            .child(self.reel((409., 363.), 75., TAKE_UP.roll, motion, turn(TAKE_UP.roll)))
    }

    fn beam(self, stage: Div, exposure: f32) -> Div {
        let u = self.0;
        if exposure <= 0. {
            return stage;
        }
        let sprite = |data: &[u8], x: f32, y: f32, w: f32, h: f32, period, from, to| {
            svg()
                .data(data)
                .absolute()
                .left(px(x * u))
                .top(px(y * u))
                .w(px(w * u))
                .h(px(h * u))
                .text_color(rgb(0xffffff))
                .opacity(exposure)
                .with_timed_transformation(
                    TimedTransformation::new(Duration::from_millis(period))
                        .from(from)
                        .to(to)
                        .with_easing(Easing::EaseInOut)
                        .alternate()
                        .with_max_fps(IDLE_FPS),
                )
        };
        // Unequal rhythms that take hours to line up again, so the lamp wavers
        // instead of pulsing.
        let light = [(2300, 0.02, 0.05), (3700, 0.01, 0.045), (830, 0., 0.018)].map(|(period, low, high)| {
            let (from, to) = (Transformation::alpha(low), Transformation::alpha(high));
            sprite(include_bytes!("beam.svg"), 465., 170., 360., 560., period, from, to)
        });
        // Dust floats back and forth and comes gently to rest at either end.
        let dust = [(17_000, 7., -19.), (23_000, -9., -13.)].map(|(period, dx, dy)| {
            let to = Transformation::translate(point(px(dx * u), px(dy * u))).with_alpha(0.12);
            sprite(include_bytes!("motes.svg"), 479. - dx, 270. - dy, 306., 330., period, Transformation::alpha(0.4), to)
        });
        stage.children(light).children(dust)
    }

    fn intertitle(self, count: usize) -> Div {
        let u = self.0;
        let status = if count == 1 {
            "1 remote connected".to_owned()
        } else {
            format!("{count} remotes connected")
        };
        let serif = |y, text| {
            self.label(y, 94., text)
                .font_family(crate::board::PROGRAMME)
                .font_weight(FontWeight::BOLD)
        };
        div()
            .absolute()
            .inset_0()
            .child(
                svg()
                    .data(include_bytes!("intertitle.svg"))
                    .absolute()
                    .left(px((CENTER - 320.) * u))
                    .top(px(165. * u))
                    .w(px(640. * u))
                    .h(px(504. * u))
                    .text_color(rgb(0x282828)),
            )
            .child(
                self.label(168., 23., "L I C H T S A A L")
                    .font_family(crate::board::PLACARD),
            )
            .child(serif(300., "What should"))
            .child(serif(394., "we watch?"))
            .child(self.label(537., 34., status).font_family(crate::board::PLACARD))
            .child(self.label(600., 25., "Tap the screen icon and choose “Show on TV”."))
            .child(self.label(668., 20., "◆"))
    }

    fn leader(self, frame: u32) -> Div {
        let step = frame - 10;
        let dial = |data: &[u8]| {
            svg()
                .data(data)
                .absolute()
                .size(px(500. * self.0))
                .left(px((CENTER - 250.) * self.0))
                .top(px(177. * self.0))
                .text_color(rgb(0x444444))
        };
        div()
            .absolute()
            .size_full()
            .child(dial(include_bytes!("leader.svg")))
            .child(
                dial(include_bytes!("hand.svg")).with_transformation(Transformation::rotate(
                    radians(TAU * (step % 16) as f32 / 16.),
                )),
            )
            .child(
                self.label(427., 350., (3 - step / 16).to_string())
                    .font_weight(FontWeight::BOLD),
            )
            .child(self.label(148., 24., "L I C H T S A A L"))
            .child(self.label(706., 21., "35 MM    /    24 FPS"))
    }
}

impl Projector {
    /// Carries the film across the camera shot, where the video position can
    /// drive the reel change instead of a card.
    pub fn follow(&mut self, live_exchange: Option<f32>) {
        self.reels.follow(film_clock(), exchange_time(live_exchange, self.card.as_ref()));
    }

    pub fn skip_intro(&mut self) {
        self.finished = true;
    }

    fn frame(&mut self, now: Instant) -> u32 {
        if self.finished {
            return READY;
        }
        let start = *self.started.get_or_insert(now);
        let frame = (now.duration_since(start).as_secs_f32() * 24.) as u32;
        self.finished = frame >= READY;
        frame.min(READY)
    }

    pub fn render(&mut self, window: &Window, card: Card, reduced: bool, projection: Option<&Projection>) -> Div {
        let size = window.viewport_size();
        let layout = Layout::fit(f32::from(size.width), f32::from(size.height));
        let u = layout.0;
        let motion = !reduced;
        if !motion || u < 0.5 {
            self.skip_intro();
        }
        let frame = self.frame(Instant::now());

        if u < 0.5 {
            // In a narrow window the projection would be too small to scan.
            let side = (f32::from(size.height) - 106.)
                .min(f32::from(size.width) - 20.)
                .clamp(72., 260.);
            let compact = div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .text_color(rgb(0xeeeeee))
                .child(div().text_lg().child("Lichtsaal"));
            return match card {
                Card::Next(scene) => {
                    let scale = (f32::from(size.width) / 740.).min(f32::from(size.height) / 640.);
                    Layout(scale).program(&scene).bg(rgb(0xe4e4e4))
                }
                Card::Pair(code) => compact
                    .bg(rgb(0xe4e4e4))
                    .text_color(rgb(0x101010))
                    .child(img(code).size(px(side)))
                    .child(div().text_sm().child("Scan to join")),
                Card::Connected(n) => compact
                    .child("What should we watch?")
                    .child(format!("Connected remotes · {n}"))
                    .child("Choose “Show on TV” on your phone."),
                Card::Waiting { title, status } => {
                    compact.child(title.to_owned()).child(status.to_owned())
                }
            };
        }
        if frame < READY {
            window.request_animation_frame();
        }
        let t = ((frame as f32 - 3.) / 5.).clamp(0., 1.);
        let exposure = t * t * (3. - 2. * t);
        let stage = div()
            .relative()
            .flex_none()
            .w(px(WIDTH * u))
            .h(px(HEIGHT * u))
            .overflow_hidden()
            .when(exposure < 1., |d| {
                d.child(img(DARK.clone()).absolute().size_full())
            })
            .child(img(LIT.clone()).absolute().size_full().opacity(exposure));
        let elapsed = card.exchange_time().filter(|_| motion);
        self.reels.follow(film_clock(), elapsed);
        let stage = if let Some(elapsed) = elapsed {
            window.request_animation_frame();
            layout.exchange(stage, elapsed, 1., self.reels)
        } else {
            layout.transport(stage, motion, self.reels)
        };
        let stage = layout.beam(stage, if motion && frame >= 8 { 1. } else { 0. });
        if frame < READY {
            return stage.when((10..58).contains(&frame), |d| d.child(layout.leader(frame)));
        }
        // Keep exactly what was painted, including the last loading title.
        // The player state already refers to the first live frame on entry.
        let stage = stage
            .child(card.draw(layout))
            .children(projection.map(|p| layout.ghost_light(p, window)));
        self.card = Some(card);
        stage
    }
}

/// How far a reel change has come. Over the credits the video position drives
/// it, and the card then leaves the time to the video.
fn exchange_time(live: Option<f32>, card: Option<&Card>) -> Option<f32> {
    live.or_else(|| card.and_then(Card::exchange_time))
}

impl Card {
    fn exchange_time(&self) -> Option<f32> {
        let Card::Next(scene) = self else { return None };
        // A live exchange is driven by the current video position instead.
        if scene.next.as_ref()?.during_credits { return None; }
        Some(scene.next_started?.elapsed().as_secs_f32())
    }

    fn draw(&self, layout: Layout) -> Div {
        let stage = div().absolute().inset_0();
        let u = layout.0;
        let code = match self {
            // The next episode appears in the beam during the reel change.
            Card::Next(_) => return stage,
            Card::Connected(n) => return stage.child(layout.intertitle(*n)),
            Card::Waiting { title, status } => {
                return stage
                    .child(
                        layout
                            .label(230., 36., "L I C H T S A A L")
                            .font_family(crate::board::PLACARD),
                    )
                    .child(
                        layout
                            .label(390., 54., title.as_str())
                            .font_family(crate::board::PROGRAMME)
                            .font_weight(FontWeight::BOLD)
                            .truncate(),
                    )
                    .child(
                        layout
                            .label(if title.is_empty() { 425. } else { 565. }, 33., *status)
                            .font_family(crate::board::PLACARD),
                    );
            }
            Card::Pair(code) => code,
        };
        let side = (380. * u).round();
        stage
            .child(
                layout
                    .label(202., 145., "Lichtsaal")
                    .font_family(crate::board::PROGRAMME)
                    .font_weight(FontWeight::BOLD),
            )
            .child(
                img(code.clone())
                    .absolute()
                    .left(px((CENTER * u - side / 2.).round()))
                    .top(px((459. * u - side / 2.).round()))
                    .size(px(side)),
            )
            .child(
                layout
                    .label(683., 43., "Scan to join")
                    .font_family(crate::board::PLACARD),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_target_tracks_the_projected_screen() {
        for (w, h) in [(1672., 940.), (1120., 680.), (2048., 940.), (960., 1080.)] {
            let (x, y, width, height) = screen_rect(w, h);
            let u = Layout::fit(w, h).0;
            let qr_x = w / 2. + (CENTER - WIDTH / 2.) * u;
            assert!((x + width / 2. - qr_x).abs() < 0.01);
            assert!(y > 0. && y + height < h && x > w / 3. && x + width < w);
        }
        assert_eq!(screen_rect(480., 400.), (110., 70., 260., 260.));
    }

    #[test]
    fn a_live_reel_change_lifts_the_reel_off_the_plate() {
        let mut scene = crate::browse::Scene::default();
        scene.next = Some(gateway::NextEpisode {
            token: 1,
            id: 1,
            title: String::new(),
            meta: String::new(),
            art: String::new(),
            seconds: 6,
            during_credits: true,
        });
        let card = Card::Next(Arc::new(scene));
        let lifted = |live| exchange_time(live, Some(&card)).is_some_and(exchange::reel_lifted);
        assert!(!lifted(Some(1.)) && lifted(Some(4.)) && !lifted(Some(9.)));
        assert!(!lifted(None));
    }

    #[test]
    fn the_camera_only_rasterizes_a_few_sizes() {
        let sizes: std::collections::BTreeSet<_> = (0..14_000)
            .map(|i| camera::Shot::at(1920., 1080., i as f32 / 10_000.).booth.scale)
            .map(|scale| Layout(scale).raster(232.) as u32)
            .collect();
        assert!(sizes.len() < 16, "{sizes:?}");
    }

    #[test]
    fn countdown_plays_once_and_can_be_bypassed() {
        let start = Instant::now();
        let mut projector = Projector::default();
        assert_eq!(projector.frame(start), 0);
        assert_eq!(projector.frame(start + Duration::from_secs(1)), 24);
        assert_eq!(projector.frame(start + Duration::from_millis(2500)), READY);
        assert_eq!(projector.frame(start + Duration::from_secs(60)), READY);

        let mut invite = Projector::default();
        invite.skip_intro();
        assert_eq!(invite.frame(start), READY);
        assert!(invite.started.is_none());
    }

    #[test]
    fn screen_lights_up_from_the_same_size_dark_theatre() {
        let width = WIDTH as usize;
        let dark = DARK.as_bytes(0).unwrap();
        let lit = LIT.as_bytes(0).unwrap();
        assert_eq!(dark.len(), width * HEIGHT as usize * 4);
        assert_eq!(lit.len(), dark.len());
        // Along the beam from the lens to the center of the projection.
        for (x, y) in [(475, 515), (661, 493), (790, 470), (1190, 430)] {
            let pixel = 4 * (y * width + x);
            assert!(lit[pixel] > dark[pixel]);
        }
    }

    #[test]
    fn film_advances_one_pitch_down_the_supply_and_up_the_take_up() {
        for run in [&SUPPLY, &TAKE_UP] {
            let (dx, dy) = run.travel();
            assert!((dx.hypot(dy) - PITCH).abs() < 0.001);
            let along = (run.guide.0 - run.exit.0, run.guide.1 - run.exit.1);
            assert!((dx * along.1 - dy * along.0).abs() < 0.001);
            assert!(along.0.hypot(along.1) + 4. * PITCH < 16. * PITCH);
        }
        assert!(SUPPLY.travel().1 > 0.);
        assert!(TAKE_UP.travel().1 < 0.);
    }

    #[test]
    fn background_has_no_fixed_perforations_under_the_moving_film() {
        for run in [&SUPPLY, &TAKE_UP] {
            let (x, y) = run.exit;
            let (gx, gy) = run.guide;
            for row in y.ceil() as usize..(gy - 7.) as usize {
                let col = (x + (gx - x) * (row as f32 - y) / (gy - y)) as usize;
                let pixel = 4 * (row * WIDTH as usize + col);
                for plate in [&DARK, &LIT] {
                    assert!(plate.as_bytes(0).unwrap()[pixel] < 60);
                }
            }
        }
    }

    #[test]
    fn gpui_rasterizes_the_moving_parts() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        for part in [
            include_bytes!("reel.svg").as_slice(),
            include_bytes!("gear.svg"),
            include_bytes!("jaw.svg"),
            include_bytes!("finger.svg"),
            include_bytes!("leader-strip.svg"),
            include_bytes!("linkage.svg"),
            include_bytes!("winding.svg"),
            include_bytes!("leader.svg"),
            include_bytes!("hand.svg"),
            include_bytes!("beam.svg"),
            include_bytes!("film.svg"),
            include_bytes!("intertitle.svg"),
        ] {
            let svg = renderer.parse_svg(part).unwrap();
            let image = renderer.render_parsed(&svg, 1.0).unwrap();
            let pixels = image.as_bytes(0).unwrap();
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 128));
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
        }
    }

    #[test]
    fn artwork_fits_both_letterbox_and_pillarbox_windows() {
        for (w, h) in [(1120., 680.), (3840., 2160.), (1366., 500.), (500., 920.)] {
            let scale = Layout::fit(w, h).0;
            assert!(WIDTH * scale <= w + 0.01 && HEIGHT * scale <= h + 0.01);
            assert!((WIDTH * scale - w).abs() < 0.01 || (HEIGHT * scale - h).abs() < 0.01);
        }
    }
}
