//! The projector is only scenery. The sharp, opaque QR is the same session
//! image used for an in-playback invitation and never enters the artwork.
use gpui::{
    Div, FontWeight, RenderImage, TimedTransformation, Transformation, Window, div, img,
    prelude::*, px, radians, rgb, svg,
};
use std::f32::consts::TAU;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const WIDTH: f32 = 1672.;
const HEIGHT: f32 = 940.;
const CENTER: f32 = 1190.;
const READY: u32 = 60;

static DARK: LazyLock<Arc<RenderImage>> = LazyLock::new(|| plate(include_bytes!("dark.jpg")));
static LIT: LazyLock<Arc<RenderImage>> = LazyLock::new(|| plate(include_bytes!("lit.jpg")));

#[derive(Default)]
pub struct Projector {
    started: Option<Instant>,
    finished: bool,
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
fn reduce_motion() -> bool {
    // SAFETY: render runs on the main thread. NSWorkspace returns its shared
    // singleton and the accessibility preference is a BOOL property.
    unsafe {
        let workspace: *mut objc2::runtime::AnyObject =
            objc2::msg_send![objc2::class!(NSWorkspace), sharedWorkspace];
        objc2::msg_send![workspace, accessibilityDisplayShouldReduceMotion]
    }
}

#[cfg(not(target_os = "macos"))]
fn reduce_motion() -> bool {
    false
}

#[derive(Clone, Copy)]
struct Layout(f32);

impl Layout {
    fn fit(w: f32, h: f32) -> Self {
        Self((w / WIDTH).min(h / HEIGHT))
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

    fn reel(self, x: f32, y: f32, radius: f32, roll: f32, motion: bool) -> impl IntoElement {
        let reel = svg()
            .data(include_bytes!("reel.svg"))
            .absolute()
            .left(px((x - radius) * self.0))
            .top(px((y - radius) * self.0))
            .size(px(2. * radius * self.0))
            .text_color(rgb(0x0d0d0d));
        // Both spools transport the same length of film per second. GPUI
        // moves just the sprites after the initial countdown finishes.
        reel.when(motion, |r| {
            r.with_timed_transformation(
                TimedTransformation::new(Duration::from_secs_f32(TAU * roll.abs() / 164.))
                    .to(Transformation::rotate(radians(TAU * roll.signum())))
                    .with_max_fps(24.),
            )
        })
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

    pub fn render(
        &mut self,
        window: &Window,
        code: Arc<RenderImage>,
        remote: &str,
        address: &str,
        reduced: bool,
    ) -> Div {
        let size = window.viewport_size();
        let layout = Layout::fit(f32::from(size.width), f32::from(size.height));
        let u = layout.0;
        let motion = !reduced && !reduce_motion();
        if !motion || u < 0.5 {
            self.skip_intro();
        }
        let frame = self.frame(Instant::now());
        let manual = format!("Pair with {remote}   ·   P for admin code");
        if u < 0.5 {
            // In a narrow window the projection would be too small to scan.
            let side = (f32::from(size.height) - 106.)
                .min(f32::from(size.width) - 20.)
                .clamp(72., 260.);
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .text_color(rgb(0xeeeeee))
                .child(div().text_lg().child("Lichtsaal"))
                .child(img(code).size(px(side)))
                .child(div().text_sm().child(manual))
                .child(div().text_xs().child(address.to_owned()));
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
            .when(exposure < 1., |d| {
                d.child(img(DARK.clone()).absolute().size_full())
            })
            .child(img(LIT.clone()).absolute().size_full().opacity(exposure))
            .child(layout.reel(221., 321., 119., -72., motion))
            .child(layout.reel(409., 363., 77., 35., motion))
            .when(motion && frame >= 8, |d| {
                d.child(
                    svg()
                        .data(include_bytes!("beam.svg"))
                        .absolute()
                        .left(px(465. * u))
                        .top(px(170. * u))
                        .w(px(360. * u))
                        .h(px(560. * u))
                        .text_color(rgb(0xffffff))
                        .with_timed_transformation(
                            TimedTransformation::new(Duration::from_millis(317))
                                .from(Transformation::alpha(0.01))
                                .to(Transformation::alpha(0.12))
                                .alternate()
                                .with_max_fps(24.),
                        ),
                )
            });
        if frame < READY {
            return stage.when((10..58).contains(&frame), |d| d.child(layout.leader(frame)));
        }
        let side = (380. * u).round();
        stage
            .child(
                layout
                    .label(202., 145., "Lichtsaal")
                    .font_family("Bodoni 72")
                    .font_weight(FontWeight::BOLD),
            )
            .child(
                img(code)
                    .absolute()
                    .left(px((CENTER * u - side / 2.).round()))
                    .top(px((459. * u - side / 2.).round()))
                    .size(px(side)),
            )
            .child(
                layout
                    .label(683., 43., "Scan to join")
                    .font_family("Futura"),
            )
            .child(layout.label(807., 26., manual).text_color(rgb(0xf0f0f0)))
            .child(layout.label(849., 23., address).text_color(rgb(0xbcbcbc)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn gpui_rasterizes_the_moving_parts() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        for part in [
            include_bytes!("reel.svg").as_slice(),
            include_bytes!("leader.svg"),
            include_bytes!("hand.svg"),
            include_bytes!("beam.svg"),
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
