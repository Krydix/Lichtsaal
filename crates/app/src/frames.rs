//! One worker owns libmpv rendering. A slow window always picks up the latest
//! picture without accumulating a backlog of full-resolution images.
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use player::{Player, PlayerState};
use std::{
    sync::{Arc, mpsc},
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

#[derive(Default)]
struct Renderer {
    #[cfg(target_os = "macos")]
    transfer: Option<crate::surface::Transfer>,
    #[cfg(target_os = "macos")]
    fallback: bool,
    pixels: Vec<u8>,
}

impl Renderer {
    fn draw(&mut self, player: &Player, width: usize, height: usize) -> anyhow::Result<Option<Picture>> {
        #[cfg(target_os = "macos")]
        if !self.fallback && width.is_multiple_of(2) && height.is_multiple_of(2) {
            let result = (|| {
                if self.transfer.as_ref().map(|t| t.size) != Some((width, height)) {
                    self.transfer = Some(crate::surface::Transfer::new(width, height)?);
                }
                self.transfer.as_mut().unwrap().draw(player)
            })();
            match result {
                Ok(frame) => return Ok(frame.map(Picture::Metal)),
                Err(error) => {
                    eprintln!("Using image presentation instead of Metal surfaces: {error}");
                    self.transfer = None;
                    self.fallback = true;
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

pub fn start(player: Player) -> anyhow::Result<watch::Receiver<Update>> {
    let (wake, signals) = mpsc::sync_channel(1);
    let events = wake.clone();
    player.enable_video(move || {
        let _ = wake.try_send(());
    })?;
    player.on_event(move |_| {
        let _ = events.try_send(());
    });
    let (send, receive) = watch::channel(Update::default());
    std::thread::Builder::new().name("video-render".into()).spawn(move || {
        let mut renderer = Renderer::default();
        #[cfg(target_os = "macos")]
        {
            renderer.fallback = std::env::var("KODIYT_VIDEO_OUTPUT").as_deref() == Ok("image");
        }
        let mut update = Update::default();
        while !send.is_closed() {
            let state = player.playback();
            let size = (state.width.clamp(0, 7680) as usize, state.height.clamp(0, 4320) as usize);
            let mut changed = state != update.state;
            if !state.active || size.0 == 0 || size.1 == 0 {
                changed |= update.picture.take().is_some();
                player.discard_frame();
            } else if player.has_new_frame() {
                match renderer.draw(&player, size.0, size.1) {
                    Ok(Some(picture)) => {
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

    #[test]
    fn worker_publishes_decoded_frames_and_clears_on_stop() {
        let path = std::env::temp_dir().join(format!("kodiyt-frames-{}.mkv", std::process::id()));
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
        let receiver = start(player.clone()).unwrap();
        player.play(path.to_str().unwrap(), None, 0., None).unwrap();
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
                            if std::env::var("KODIYT_VIDEO_OUTPUT").as_deref() == Ok("image") {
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
        player.stop().unwrap();
        wait(false);
        std::fs::remove_file(path).unwrap();
    }
}
