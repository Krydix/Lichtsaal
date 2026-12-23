//! Multiplane artwork. The clean auditorium fills the space revealed behind
//! the original machine. Cut the silhouettes once, never on a playback frame.
use super::{
    Card, HEIGHT, LIT, Layout, Projection, Reels, WIDTH,
    camera::{Plane, Shot},
    exchange, exchange_time, plate,
};
use gpui::{Div, RenderImage, div, img, prelude::*, px, rgb};
use std::sync::{Arc, LazyLock};

struct Layers {
    room: Arc<RenderImage>,
    machine: Arc<RenderImage>,
    // The same silhouette with the supply reel lifted off its spindle.
    spindle: Arc<RenderImage>,
    curtain: Arc<RenderImage>,
    right: Arc<RenderImage>,
    light: Arc<RenderImage>,
    shutter: Arc<RenderImage>,
    grain: Arc<RenderImage>,
}

fn mask(
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    alpha: impl Fn(u32, u32, u8) -> (u8, u8),
) -> Arc<RenderImage> {
    let source = LIT.as_bytes(0).unwrap();
    mask_from(
        |x, y| source[4 * (y * WIDTH as u32 + x) as usize],
        x0,
        y0,
        w,
        h,
        alpha,
    )
}

fn mask_from(
    source: impl Fn(u32, u32) -> u8,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    alpha: impl Fn(u32, u32, u8) -> (u8, u8),
) -> Arc<RenderImage> {
    let buf = image::RgbaImage::from_fn(w, h, |i, j| {
        let (x, y) = (x0 + i, y0 + j);
        let (v, a) = alpha(x, y, source(x, y));
        image::Rgba([v, v, v, a])
    });
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        buf
    )]))
}

static LAYERS: LazyLock<Layers> = LazyLock::new(|| {
    let room = plate(include_bytes!("auditorium.jpg"));
    let silhouette = |x: u32, y: u32, l: u8| {
        let cut = match y {
            240..=316 => (134..312).contains(&x),
            317..=455 => (134..454).contains(&x),
            456..=617 => {
                (103..431).contains(&x) || ((480..545).contains(&y) && x <= 469 && x > 430)
            }
            618..=710 => (95..410).contains(&x),
            _ => true,
        };
        let solid = ((166..389).contains(&x) && (483..576).contains(&y))
            || ((391..461).contains(&x) && (494..535).contains(&y))
            || ((448..470).contains(&x)
                && (x as f32 - 449.).powi(2) / 420. + (y as f32 - 515.).powi(2) / 620. <= 1.);
        let threshold: u8 = if y < 620 {
            84
        } else if x < 90 {
            30
        } else {
            54
        };
        let alpha = if solid {
            255
        } else if cut {
            threshold.saturating_sub(l).saturating_mul(9)
        } else {
            0
        };
        (l, alpha)
    };
    let machine = mask(0, 240, 480, 700, silhouette);
    // Cut the empty spindle with the same thresholds, so the balcony shows
    // through where the reel was instead of the lit plate's sky.
    let lit = LIT.as_bytes(0).unwrap();
    let empty = exchange::EMPTY.as_bytes(0).unwrap();
    let (left, top, pw, ph) = exchange::PATCH;
    let spindle = mask_from(
        |x, y| {
            if (left..left + pw).contains(&x) && (top..top + ph).contains(&y) {
                empty[4 * ((y - top) * pw + x - left) as usize]
            } else {
                lit[4 * (y * WIDTH as u32 + x) as usize]
            }
        },
        0,
        240,
        480,
        700,
        silhouette,
    );
    let edge = |l: u8| (l, 68u8.saturating_sub(l).saturating_mul(9));
    let curtain = mask(0, 0, 320, 450, |x, y, l| {
        if (x < 145 || y < 157) && x + y / 2 < 323 && !(x < 58 && y < 55) {
            edge(l)
        } else if x < 58 && y < 55 {
            (l, 255)
        } else {
            (0, 0)
        }
    });
    let right = mask(1510, 0, 162, 352, |x, y, l| {
        // The shadow beside the screen belongs to the far wall, not the drape.
        let inset = (x as f32 - 1525. - (0.25 * y as f32).min(53.)).max(0.);
        if inset == 0. {
            (0, 0)
        } else if x > 1579 && y < 95 {
            (l, 255)
        } else {
            let feather = (inset / 25.).min(1.) * ((352 - y) as f32 / 130.).min(1.);
            (l, (edge(l).1 as f32 * feather) as u8)
        }
    });
    // Recover the light as a translucent layer over the unlit architecture.
    // Its origin follows the moving lens and its far end stays on the screen.
    let bg = room.as_bytes(0).unwrap();
    let light = mask(454, 110, 356, 650, |x, y, l| {
        let base = bg[4 * (y * WIDTH as u32 + x) as usize] as f32;
        let lift = (l as f32 - base) / (255. - base).max(1.);
        let dx = x as f32 - 466.;
        let dy = y as f32 - 515. + 0.24 * dx;
        let falloff = ((dx * 0.78 + 53. - dy.abs()) / 27.).clamp(0., 1.);
        let edge = ((810. - x as f32) / 28.).clamp(0., 1.) * ((dx + 12.) / 16.).clamp(0., 1.);
        (255, (lift * falloff * edge * 255.) as u8)
    });
    // Close the aperture around the incoming widescreen image. Use the
    // existing distressed paper edges so the matte follows the old screen.
    let shutter = mask(780, 56, 840, 738, |x, y, l| {
        let edge = (x - 780).min(1619 - x).min(y - 56).min(793 - y);
        let fade = (edge as f32 / 30.).min(1.);
        (9, ((l as f32 - 24.) * 1.7 * fade) as u8)
    });
    let grain = mask(820, 117, 742, 615, |x, y, l| {
        let hash = (x + y * 1672).wrapping_mul(2654435761);
        let dust = ((hash ^ (hash >> 11)) >> 27) as u8;
        let edge = (x - 820).min(1561 - x).min(y - 117).min(731 - y);
        let shade = 225u8.saturating_sub(l) / 2 + 38u8.saturating_sub(edge.min(38) as u8);
        if shade > 12 {
            (0, shade)
        } else {
            (215, dust / 2)
        }
    });
    Layers {
        shutter,
        grain,
        room,
        machine,
        spindle,
        curtain,
        right,
        light,
    }
});

/// The screen's film grain, for pages drawn without the projector.
pub fn grain() -> Arc<RenderImage> {
    LAYERS.grain.clone()
}

pub fn prepare() {
    std::thread::spawn(|| {
        LazyLock::force(&LAYERS);
    });
}

fn sprite(art: &Arc<RenderImage>, plane: Plane, x: f32, y: f32) -> impl IntoElement {
    let size = art.size(0);
    img(art.clone())
        .absolute()
        .left(px(plane.x(x)))
        .top(px(plane.y(y)))
        .w(px(i32::from(size.width) as f32 * plane.scale))
        .h(px(i32::from(size.height) as f32 * plane.scale))
}

impl Shot {
    pub fn compose(self, window: &gpui::Window, content: Div, card: Option<&Card>, projection: Option<&Projection>, live_exchange: Option<f32>, reels: Reels) -> Div {
        let l = &*LAYERS;
        let room = self.room;
        let booth = self.booth;
        let u = booth.scale;
        let mut stage = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(rgb(0x000000))
            .child(sprite(&l.room, room, 0., 0.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(0.94 * (1. - self.veil))
                    .child(sprite(&l.shutter, room, 780., 56.)),
            );
        if room.x(810.) > 0. {
            stage = stage.child(
                img(l.light.clone())
                    .absolute()
                    .left(px(booth.x(454.)))
                    .top(px(room.y(110.)))
                    .w(px(room.x(810.) - booth.x(454.)))
                    .h(px(650. * room.scale))
                    .object_fit(gpui::ObjectFit::Fill),
            );
        }
        // Over the credits the video position drives the change, not the card.
        let exchange_time = exchange_time(live_exchange, card);
        let lifted = exchange_time.is_some_and(exchange::reel_lifted);
        if booth.x(490.) > 0. {
            let machine = if lifted { &l.spindle } else { &l.machine };
            stage = stage.child(sprite(machine, booth, 0., 240.));
        }
        // Dust close to the camera travels more quickly than the projected image.
        if room.x(810.) > 0. {
            for i in 0..34 {
                let depth = (i % 7) as f32 / 7.;
                let x = room.x(510. + (i * 137 % 300) as f32 - 460. * depth * self.phase);
                let y = room.y(384. + (i * 79 % 201) as f32 - self.elapsed * 24. * (0.2 + depth));
                if x > 0. && x < room.x(800.) {
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .size(px((1. + depth * 2.7) * room.scale))
                            .rounded_full()
                            .bg(rgb(0xffffff))
                            .opacity(0.13 + 0.38 * depth),
                    );
                }
            }
        }
        // The beam and its projection sit behind the live credit screen.
        if let Some(projection) = projection {
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(room.x))
                    .top(px(room.y))
                    .w(px(WIDTH * room.scale))
                    .h(px(HEIGHT * room.scale))
                    .child(Layout(room.scale).ghost_light(projection, window)),
            );
        }
        stage = stage
            .child(sprite(&l.curtain, self.drape, 0., 0.))
            .child(sprite(&l.right, self.drape, 1510., 0.))
            .child(
                div()
                    .absolute()
                    .left(px(self.x))
                    .top(px(self.y))
                    .w(px(self.width))
                    .h(px(self.height))
                    .overflow_hidden()
                    .rounded(px(9. * self.mono * room.scale))
                    .bg(rgb(0x030303))
                    .child(content)
                    .child(
                        img(l.grain.clone())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(gpui::ObjectFit::Fill)
                            .opacity(self.mono),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(rgb(0xeeeeec))
                            .opacity(self.veil),
                    ),
            );
        // The same projector sprites run continuously, above the dissolve.
        // At the home endpoint this is the exact idle stack (lit plate,
        // film, lamp, card). Only the parallax scene underneath changes.
        if booth.x(490.) > 0. {
            let layout = Layout(u);
            let foreground = div()
                .absolute()
                .left(px(booth.x))
                .top(px(booth.y))
                .w(px(WIDTH * u))
                .h(px(HEIGHT * u))
                // Keep the arms out of the letterbox, as in the idle scene.
                .overflow_hidden()
                .when(self.plate > 0., |d| {
                    d.child(img(LIT.clone()).absolute().size_full().opacity(self.plate))
                });
            let foreground = if let Some(elapsed) = exchange_time {
                layout.exchange(foreground, elapsed, self.plate, reels)
            } else {
                layout.transport(foreground, true, reels)
            };
            let foreground = layout.beam(foreground, self.plate);
            stage = stage.child(foreground.when(self.ink > 0., |d| {
                d.children(card.map(|card| card.draw(layout).opacity(self.ink)))
            }));
        }
        stage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifted_reel_reveals_the_room_instead_of_the_lit_sky() {
        let l = &*LAYERS;
        let (machine, spindle) = (
            l.machine.as_bytes(0).unwrap(),
            l.spindle.as_bytes(0).unwrap(),
        );
        let alpha = |bytes: &[u8], x: u32, y: u32| bytes[4 * ((y - 240) * 480 + x) as usize + 3];
        // Inside the wound coil, clear of the arm: opaque reel, then open sky.
        assert_eq!(alpha(machine, 271, 291), 255);
        assert_eq!(alpha(spindle, 271, 291), 0);
        // The arm under the reel and the projector body stay solid.
        assert_eq!(alpha(spindle, 200, 470), alpha(machine, 200, 470));
        let (left, top, w, h) = exchange::PATCH;
        let differs = (240..700 + 240)
            .flat_map(|y| (0..480).map(move |x| (x, y)))
            .filter(|&(x, y)| alpha(machine, x, y) != alpha(spindle, x, y))
            .all(|(x, y)| (left..left + w).contains(&x) && (top..top + h).contains(&y));
        assert!(differs, "only the spindle patch may change the silhouette");
    }
}
