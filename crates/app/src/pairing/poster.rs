//! The next episode hangs between the projector and the screen while the
//! credits roll. Stagehands lower it from the dark above the stage and pull
//! it back up as the projector restarts with the new reel.
use super::Layout;
use crate::browse::Scene;
use gpui::{
    Div, FontWeight, MouseButton, ObjectFit, RenderImage, StyledImage, div, img, prelude::*, px,
    rgb,
};
use std::f32::consts::TAU;
use std::sync::{Arc, LazyLock};

// Plate pixels. The frame clears the lens on the left and the paper on the right.
const X: f32 = 532.;
const Y: f32 = 266.;
const W: f32 = 252.;
const H: f32 = 418.;
const HOOK: f32 = 36.;
const DROP: f32 = 1.6;
/// Seconds the hoist needs to clear the top of the plate.
pub const LIFT: f32 = 1.3;
/// The sway has died away and the poster no longer needs new frames.
pub const SETTLED: f32 = 9.;
/// Into the reel change. The film restarts just as the poster leaves.
pub const HOIST_AT: f32 = 6.5;
// It hangs clear of the lens and never covers the picture.
const _: () = assert!(X - 9. > 470. && X + W + 9. < 800.);

#[derive(Clone)]
pub struct Poster {
    pub scene: Arc<Scene>,
    /// Seconds since the stagehands let go.
    pub hung: f32,
    /// Seconds since they started to pull it back up.
    pub lifting: Option<f32>,
    pub seconds: u32,
}

static GRAIN: LazyLock<Arc<RenderImage>> = LazyLock::new(|| {
    let buf = image::RgbaImage::from_fn(252, 288, |x, y| {
        let hash = (x + y * 7919).wrapping_mul(2654435761);
        let noise = (hash ^ (hash >> 13)).wrapping_mul(0x9e3779b1);
        let speck = (noise >> 24) as u8;
        // Mostly fine silver grain, with an occasional scratch of dust.
        let (value, alpha) = match speck {
            0..=2 => (235, 150),
            3..=120 => (255, speck / 5),
            _ => (0, (speck - 120) / 4),
        };
        // A long vertical scratch every few dozen columns, as on old stock.
        let scratch = x.wrapping_mul(2246822519) >> 27 == 0 && (noise >> 9) & 7 != 0;
        if scratch {
            image::Rgba([230, 230, 230, 46])
        } else {
            image::Rgba([value, value, value, alpha])
        }
    });
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        buf
    )]))
});

/// Offset of the frame from where it comes to rest, in plate pixels.
pub fn offset(hung: f32, lifting: Option<f32>) -> (f32, f32) {
    let travel = Y + H + 24.;
    let fall = 1. - (hung / DROP).clamp(0., 1.);
    let rise = (lifting.unwrap_or(0.) / LIFT).clamp(0., 1.);
    // Let go a little early: it arrives under its own weight and swings out.
    let swing = 9. * (-hung / 2.3).exp() * (TAU * hung / 2.1).sin();
    let tug = lifting.map_or(0., |t| 4. * (-t / 0.5).exp() * (TAU * t / 0.9).sin());
    (swing + tug, -travel * (fall * fall * fall + rise * rise * rise))
}

impl Poster {
    pub fn gone(&self) -> bool {
        self.lifting.is_some_and(|t| t >= LIFT)
    }

    pub fn moving(&self) -> bool {
        self.hung < SETTLED || self.lifting.is_some()
    }
}

impl Layout {
    pub(super) fn poster(self, poster: &Poster) -> Div {
        let u = self.0;
        let scene = &poster.scene;
        let Some(next) = scene.upcoming() else {
            return div();
        };
        let (dx, dy) = offset(poster.hung, poster.lifting);
        let ink = rgb(0x181818);
        let mut stage = div().absolute().inset_0();
        // Two ropes from fixed points in the flies to the hooks on the frame.
        let top = Y + dy;
        for anchor in [X + HOOK, X + W - HOOK] {
            let steps = 28;
            for i in 0..steps {
                let t = i as f32 / steps as f32;
                let y = top * t;
                if y + top / steps as f32 <= 0. {
                    continue;
                }
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px((anchor + dx * t - 1.25) * u))
                        .top(px(y * u))
                        .w(px(2.5 * u))
                        .h(px((top / steps as f32 + 0.6) * u))
                        .bg(rgb(if i % 2 == 0 { 0x6e6e6e } else { 0x585858 })),
                );
            }
            stage = stage.child(
                div()
                    .absolute()
                    .left(px((anchor + dx - 6.) * u))
                    .top(px((top - 10.) * u))
                    .size(px(12. * u))
                    .rounded_full()
                    .border(px(2.5 * u))
                    .border_color(rgb(0x8a8a8a)),
            );
        }
        let still = scene.images.get(&format!("next:{}", next.token));
        let rule = || div().w(px(26. * u)).h(px(1.5 * u)).bg(ink);
        let long = next.title.chars().count() > 18;
        let scene = scene.clone();
        let paper = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0xdcdad3))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(7. * u))
            .pt(px(11. * u))
            .font_family("Futura")
            .text_color(ink)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9. * u))
                    .child(rule())
                    .child(div().text_size(px(15. * u)).child("U P   N E X T"))
                    .child(rule()),
            )
            .child(
                div()
                    .w(px(204. * u))
                    .h(px(226. * u))
                    .p(px(3. * u))
                    .border_1()
                    .border_color(ink)
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .overflow_hidden()
                            .bg(ink)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(still, |d, art| {
                                d.child(
                                    img(art.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .grayscale(true)
                                        .opacity(0.9),
                                )
                            })
                            .when(still.is_none(), |d| {
                                d.text_color(rgb(0xeeeeee))
                                    .text_size(px(20. * u))
                                    .font_family("Bodoni 72")
                                    .child("L i c h t s a a l")
                            }),
                    ),
            )
            .child(
                div()
                    .w(px(214. * u))
                    .h(px(if long { 46. } else { 30. } * u))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_size(px(if long { 18. } else { 24. } * u))
                    .line_height(px(if long { 22. } else { 29. } * u))
                    .line_clamp(2)
                    .font_family("Bodoni 72")
                    .font_weight(FontWeight::BOLD)
                    .child(next.title.clone()),
            )
            .child(
                div()
                    .w(px(214. * u))
                    .text_center()
                    .text_size(px(12. * u))
                    .line_height(px(15. * u))
                    .truncate()
                    .child(next.meta.clone()),
            )
            .child(div().w(px(150. * u)).h(px(1.5 * u)).bg(ink))
            .child(div().text_size(px(13. * u)).child(if poster.seconds == 0 {
                "N O W   S H O W I N G".to_owned()
            } else {
                format!(
                    "S T A R T I N G   I N   {:02}:{:02}",
                    poster.seconds / 60,
                    poster.seconds % 60
                )
            }))
            // The same worn stock as the screen, over artwork and paper alike.
            .child(
                img(GRAIN.clone())
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );
        stage.child(
            div()
                .id("up-next-poster")
                .absolute()
                .left(px((X + dx) * u))
                .top(px(top * u))
                .w(px(W * u))
                .h(px(H * u))
                .p(px(8. * u))
                .bg(rgb(0x141414))
                .border(px(1.5 * u))
                .border_color(rgb(0x4a4a4a))
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(0xd8d8d8)))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    scene.play_upcoming();
                })
                .child(paper),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_enters_from_above_the_plate_settles_and_leaves_the_same_way() {
        let (_, start) = offset(0., None);
        assert!(Y + H + start < 0.);
        let mut last = start;
        for i in 1..=(DROP * 24.) as u32 {
            let (dx, dy) = offset(i as f32 / 24., None);
            assert!(dy >= last && dy <= 0.);
            assert!(dx.abs() <= 9.);
            last = dy;
        }
        let (dx, dy) = offset(SETTLED, None);
        assert_eq!(dy, 0.);
        assert!(dx.abs() < 0.2);
        let (_, lifted) = offset(SETTLED, Some(LIFT));
        assert!(Y + H + lifted < 0.);
    }

    #[test]
    fn grain_keeps_the_artwork_visible() {
        let pixels = GRAIN.as_bytes(0).unwrap();
        let alpha: u32 = pixels.chunks(4).map(|p| p[3] as u32).sum();
        assert!(alpha / (pixels.len() as u32 / 4) < 40);
    }
}
