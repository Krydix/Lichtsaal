//! One worker owns libmpv rendering. A slow window always picks up the latest
//! picture without accumulating a backlog of full-resolution images.
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use player::{Player, PlayerState};
use std::{
    sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}, mpsc},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone)]
pub enum Picture {
    Image(Arc<RenderImage>),
    #[cfg(target_os = "macos")]
    Metal(crate::surface::Picture),
}

#[derive(Clone, Default)]
pub struct Update {
    pub state: PlayerState,
    pub picture: Option<Picture>,
    pub error: Option<String>,
}

/// The size of the window in real pixels, for the worker.
#[derive(Default)]
pub struct WindowPixels(AtomicU64);

impl WindowPixels {
    pub fn set(&self, width: f32, height: f32) {
        self.0.store((width.ceil() as u64) << 32 | u64::from(height.ceil() as u32), Ordering::Relaxed);
    }

    fn get(&self) -> (usize, usize) {
        let size = self.0.load(Ordering::Relaxed);
        ((size >> 32) as usize, (size & u64::from(u32::MAX)) as usize)
    }
}

#[derive(Default)]
struct Renderer {
    #[cfg(target_os = "macos")]
    transfer: Option<crate::surface::Transfer>,
    output: Output,
    pixels: Vec<u8>,
}

impl Renderer {
    fn draw(&mut self, player: &Player, width: usize, height: usize, _projecting: bool) -> anyhow::Result<Option<Picture>> {
        #[cfg(target_os = "macos")]
        // GPUI can desaturate images, but not NV12 surfaces. Use the existing
        // image path for the projected picture, then resume pooled surfaces.
        if !_projecting && width.is_multiple_of(2) && height.is_multiple_of(2) {
            while self.output != Output::Image {
                let result = (|| {
                    if self.transfer.as_ref().map(|t| t.size) != Some((width, height)) {
                        self.transfer = Some(crate::surface::Transfer::new(width, height, self.output == Output::Wgpu)?);
                    }
                    self.transfer.as_mut().unwrap().draw(player)
                })();
                match result {
                    Ok(frame) => return Ok(frame.map(Picture::Metal)),
                    Err(error) => {
                        let next = self.output.fallback();
                        eprintln!("{:?} video output unavailable ({error:#}). Switching to {next:?}.", self.output);
                        self.transfer = None;
                        self.output = next;
                    }
                }
            }
        }
        self.pixels.resize(width * height * 4, 0);
        if !player.render_frame(&mut self.pixels, width, height)? {
            return Ok(None);
        }
        let buffer = RgbaImage::from_raw(width as u32, height as u32, std::mem::take(&mut self.pixels)).unwrap();
        Ok(Some(Picture::Image(Arc::new(RenderImage::new(smallvec::smallvec![Frame::new(buffer)])))))
    }
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
enum Output {
    #[cfg_attr(target_os = "macos", default)]
    Metal,
    Wgpu,
    #[cfg_attr(not(target_os = "macos"), default)]
    Image,
}

impl Output {
    fn configured() -> Self {
        match std::env::var("LICHTSAAL_VIDEO_OUTPUT")
            .or_else(|_| std::env::var("KODIYT_VIDEO_OUTPUT"))
            .as_deref()
        {
            Ok("wgpu") => Self::Wgpu,
            Ok("image") => Self::Image,
            Ok("metal") => Self::Metal,
            _ => Self::default(),
        }
    }

    #[cfg(target_os = "macos")]
    fn fallback(self) -> Self {
        match self {
            Self::Wgpu => Self::Metal,
            _ => Self::Image,
        }
    }
}

mod metrics;
pub use metrics::Diagnostics;
mod benchmark;
pub use benchmark::run as benchmark;

fn projection_size(size: (usize, usize)) -> (usize, usize) {
    fit(size, (1920, 1080))
}

/// The largest size of the same shape inside `bounds`, never larger than the video.
fn fit((w, h): (usize, usize), bounds: (usize, usize)) -> (usize, usize) {
    let factor = (bounds.0 as f64 / w as f64).min(bounds.1 as f64 / h as f64).min(1.);
    let scale = |v| (v as f64 * factor).round().max(1.) as usize;
    (scale(w), scale(h))
}

pub fn start(player: Player, projecting: Arc<AtomicBool>, window: Arc<WindowPixels>, diagnostics: Diagnostics) -> anyhow::Result<watch::Receiver<Update>> {
    let (wake, signals) = mpsc::sync_channel(1);
    let events = wake.clone();
    player.enable_video(move || {
        let _ = wake.try_send(());
    })?;
    let failure = Arc::new(std::sync::Mutex::new(None));
    let failed = failure.clone();
    player.on_event(move |event| {
        if let player::PlayerEvent::Failed(reason) = event {
            *failed.lock().unwrap() = Some(format!("This video could not be played ({reason})."));
        }
        let _ = events.try_send(());
    });
    let (send, receive) = watch::channel(Update::default());
    std::thread::Builder::new().name("video-render".into()).spawn(move || {
        let mut renderer = Renderer::default();
        #[cfg(target_os = "macos")]
        {
            renderer.output = Output::configured();
        }
        let mut update = Update::default();
        let mut first_frame = None;
        let mut metrics = None;
        let mut drawn = (0, 0);
        while !send.is_closed() {
            let state = player.playback();
            let size = (state.width.clamp(0, 7680) as usize, state.height.clamp(0, 4320) as usize);
            let mut changed = state != update.state;
            if let Some(reason) = failure.lock().unwrap().take() {
                update.error = Some(reason);
                changed = true;
            }
            if !state.active || state.paused || state.buffering { metrics = None; }
            if !state.active || size.0 == 0 || size.1 == 0 {
                if !state.active {
                    first_frame = None;
                }
                changed |= update.picture.take().is_some();
                player.discard_frame();
            } else {
                // Keep projection live for the entire roll. Bound the upload
                // after entry, including while a window is minimized. A 4K
                // surface readback on the UI thread would stall the camera.
                let projected = projecting.load(Ordering::Relaxed);
                let size = if projected && first_frame.is_some_and(|t: std::time::Instant| t.elapsed() >= Duration::from_secs(2)) {
                    projection_size(size)
                } else {
                    size
                };
                // Images are copied to the graphics card for every frame. More
                // pixels than the window shows only cost time and memory.
                let size = if renderer.output == Output::Image && window.get().0 > 0 && window.get().1 > 0 {
                    fit(size, window.get())
                } else {
                    size
                };
                // A paused picture follows the window as well.
                if update.picture.is_some() && drawn != size && state.paused && renderer.output == Output::Image {
                    player.redraw();
                }
                drawn = size;
                if player.has_new_frame() {
                    let before = std::time::Instant::now();
                    match renderer.draw(&player, size.0, size.1, projected) {
                        Ok(Some(picture)) => {
                            // mpv can still report seeking when it delivers the first
                            // decoded frame. Capture its format before timing steady playback.
                            if first_frame.is_none() || (!state.paused && !state.buffering) {
                                metrics.get_or_insert_with(metrics::Window::new)
                                    .record(&diagnostics, &player, &state, &picture, renderer.output, before.elapsed());
                            }
                            first_frame.get_or_insert_with(std::time::Instant::now);
                            update.picture = Some(picture);
                            changed = true;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            update.error = Some(e.to_string());
                            changed = true;
                        }
                    }
                }
            }
            update.state = state;
            if changed {
                if send.send(update.clone()).is_err() {
                    break;
                }
                update.error = None;
            }
            // Also refresh state during pause and when callbacks are suppressed.
            let _ = signals.recv_timeout(Duration::from_millis(if update.state.active { 250 } else { 750 }));
        }
    })?;
    Ok(receive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, time::Instant};

    #[cfg(target_os = "macos")]
    #[test]
    fn wgpu_is_opt_in_and_falls_back_to_system_before_images() {
        assert_eq!(Output::default(), Output::Metal);
        assert_eq!(Output::Wgpu.fallback(), Output::Metal);
        assert_eq!(Output::Metal.fallback(), Output::Image);
    }

    #[test]
    fn projection_keeps_the_whole_frame_at_bounded_resolution() {
        assert_eq!(projection_size((3840, 2160)), (1920, 1080));
        assert_eq!(projection_size((1440, 1080)), (1440, 1080));
        assert_eq!(projection_size((3840, 1600)), (1920, 800));
        assert_eq!(projection_size((1080, 1920)), (608, 1080));
    }

    #[test]
    fn worker_publishes_decoded_frames_and_clears_on_stop() {
        let path = std::env::temp_dir().join(format!("lichtsaal-frames-{}.mkv", std::process::id()));
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=duration=3:size=320x180:rate=24"])
            .arg(&path)
            .status();
        if matches!(&status,Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            eprintln!("ffmpeg unavailable, skipping");
            return;
        }
        assert!(status.unwrap().success());
        let player = Player::new().unwrap();
        let projecting = Arc::new(AtomicBool::new(true));
        let window = Arc::new(WindowPixels::default());
        let diagnostics = Diagnostics::default();
        let receiver = start(player.clone(), projecting.clone(), window.clone(), diagnostics.clone()).unwrap();
        player.play(path.to_str().unwrap(), Some("Lichtsaal, Teil 1 — 35 mm"), 0., None).unwrap();
        let wait = |active| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(8) {
                {
                    let current = receiver.borrow();
                    assert!(current.error.is_none(), "{:?}", current.error);
                    if current.state.active == active && current.picture.is_some() == active {
                        if active {
                            assert_eq!((current.state.width, current.state.height), (320, 180));
                            #[cfg(target_os = "macos")]
                            if Output::configured() == Output::Image {
                                assert!(matches!(current.picture, Some(Picture::Image(_))));
                            }
                        }
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timeout waiting for active={active}");
        };
        wait(true);
        let sample = diagnostics.snapshot();
        assert_eq!(sample["output"], "Image");
        assert_eq!(sample["width"], 320);
        assert!(!sample.to_string().contains("Lichtsaal"));
        assert!(matches!(receiver.borrow().picture, Some(Picture::Image(_))));
        assert_eq!(receiver.borrow().state.title, "Lichtsaal, Teil 1 — 35 mm");
        let first = receiver.borrow().state.position;
        projecting.store(false, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let frame = receiver.borrow();
            assert!(frame.error.is_none());
            if frame.state.position > first + 0.05 && frame.picture.is_some() {
                #[cfg(target_os = "macos")]
                if let Some(Picture::Metal(picture)) = &frame.picture {
                    let still = picture.monochrome().expect("retain the last projected frame");
                    assert_eq!(still.dimensions(), (320, 180));
                    assert!(still.pixels().all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255));
                }
                break;
            }
            assert!(Instant::now() < deadline, "playback stalled after the projection");
            drop(frame);
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(not(target_os = "macos"))]
        {
            // The picture follows the window, even while it is paused.
            let width = || match &receiver.borrow().picture {
                Some(Picture::Image(image)) => image.size(0).width.0,
                None => 0,
            };
            player.set_paused(true).unwrap();
            for (window_size, expected) in [((160., 200.), 160), ((1000., 1000.), 320)] {
                window.set(window_size.0, window_size.1);
                let deadline = Instant::now() + Duration::from_secs(3);
                while width() != expected {
                    assert!(Instant::now() < deadline, "picture is {} pixels wide, not {expected}", width());
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        player.stop().unwrap();
        wait(false);
        std::fs::remove_file(path).unwrap();
    }
}
