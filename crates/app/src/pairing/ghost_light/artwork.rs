//! Meter and feather the complete still on the artwork worker. No subject
//! detection, cropping, or image processing in the video render loop.
use gpui::RenderImage;
use image::{Frame, Rgba, RgbaImage};
use std::sync::Arc;

pub(super) fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub(super) fn wide(ratio: f32) -> f32 {
    ((ratio - 1.) / 0.7).clamp(0., 1.)
}

pub fn develop(still: &RenderImage) -> Option<Arc<RenderImage>> {
    let size = still.size(0);
    let w = i32::from(size.width) as u32;
    let h = i32::from(size.height) as u32;
    let ratio = w as f32 / h as f32;
    if w.min(h) < 16 || !(0.3..=4.).contains(&ratio) {
        return None;
    }

    // GPUI uses BGRA. Meter transparency against the unlit room so hidden
    // RGB in a transparent PNG can't skew the exposure.
    let mut histogram = [0u32; 256];
    let mut pixels = RgbaImage::from_raw(w, h, still.as_bytes(0)?.to_vec())?;
    for p in pixels.pixels_mut() {
        let [b, g, r, a] = p.0.map(u32::from);
        let y = (26 * r + 64 * g + 10 * b + 50) / 100;
        let luma = (y * a + 34 * (255 - a) + 127) / 255;
        histogram[luma as usize] += 1;
        p[0] = luma as u8;
    }
    let percentile = |p: f32| {
        let mut count = 0u32;
        let rank = (w * h) as f32 * p;
        for (i, n) in histogram.iter().enumerate() {
            count += n;
            if count as f32 >= rank {
                return i as f32;
            }
        }
        255.
    };
    let white = percentile(0.997).min(percentile(0.965) + 52.);
    let black = percentile(0.045);
    if white - black < 8. {
        return None;
    }
    // Limit gain on murky frames and hold back highlights in bright art.
    let span = (white - black).max(86.);
    let low = black.min(255. - span);
    let gain = 238. - 44. * ((percentile(0.5) - 117.) / 85.).clamp(0., 1.);
    let tone: [f32; 256] = std::array::from_fn(|i| {
        let z = ((i as f32 - low) / span).clamp(0., 1.);
        10. + gain * (0.7 * z + 0.3 * smooth(z))
    });

    // Open the oval towards a rounded rectangle for widescreen stills.
    let wide = wide(ratio);
    let power = 2. + wide * 1.6;
    let feather = 0.55 * (1. - 0.26 * wide);
    let axis = |n: u32| {
        (0..n)
            .map(|x| (2. * x as f32 / (n - 1) as f32 - 1.).abs().powf(power))
            .collect::<Vec<_>>()
    };
    let (xs, ys) = (axis(w), axis(h));
    for (x, y, p) in pixels.enumerate_pixels_mut() {
        let r = (xs[x as usize] + ys[y as usize]).powf(1. / power);
        let opacity = smooth((1. - r) / feather);
        let hash = (x + y * w).wrapping_mul(2654435761);
        let noise = ((hash ^ (hash >> 11)) & 255) as f32 / 255. - 0.5;
        let gray = (tone[p[0] as usize] + 8.75 * noise).round() as u8;
        *p = Rgba([gray, gray, gray, (247. * opacity).round() as u8]);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![Frame::new(
        pixels
    )])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> RenderImage {
        let buf = RgbaImage::from_fn(w, h, |x, y| Rgba(pixel(x, y)));
        RenderImage::new(smallvec::smallvec![Frame::new(buf)])
    }

    #[test]
    fn keep_the_original_and_fade_all_four_edges() {
        for (w, h) in [(160, 90), (90, 160), (107, 107), (240, 100)] {
            let source = image(w, h, |x, y| [x as u8, y as u8, 41, 255]);
            let ghost = develop(&source).unwrap();
            assert_eq!(source.size(0), ghost.size(0));
            let bytes = ghost.as_bytes(0).unwrap();
            let alpha = |x: u32, y: u32| bytes[((x + y * w) * 4 + 3) as usize];
            for x in 0..w {
                assert_eq!(alpha(x, 0), 0);
                assert_eq!(alpha(x, h - 1), 0);
            }
            for y in 0..h {
                assert_eq!(alpha(0, y), 0);
                assert_eq!(alpha(w - 1, y), 0);
            }
            assert_eq!(alpha(w / 2, h / 2), 247);
            assert!((1..247).contains(&alpha(w / 10, h / 2)));
            assert!(bytes.chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2]));
            assert_eq!(&source.as_bytes(0).unwrap()[..4], &[0, 0, 41, 255]);
        }
    }

    #[test]
    fn blank_transparent_and_placeholder_images_fall_back() {
        assert!(develop(&image(80, 60, |_, _| [0, 0, 0, 255])).is_none());
        assert!(develop(&image(80, 60, |x, y| [x as u8, y as u8, 200, 0])).is_none());
        assert!(develop(&image(1, 1, |_, _| [255; 4])).is_none());
    }

    #[test]
    fn dark_and_bright_art_retain_detail_and_use_bgra_channels() {
        for base in [0, 170] {
            let art = image(100, 100, |x, _| {
                if x < 50 {
                    [base + 85, base, base, 255]
                } else {
                    [base, base, base + 85, 255]
                }
            });
            let ghost = develop(&art).unwrap();
            let p = ghost.as_bytes(0).unwrap();
            assert!(p[4 * 5051] > p[4 * 5049] + 12);
        }
    }
}
