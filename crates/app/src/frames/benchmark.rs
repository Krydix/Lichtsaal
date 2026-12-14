//! Exercise the real frame worker's draw path, without starting the window or
//! HTTP server. No GPUI composition, display scanout or user account access.
use super::{Output, Player, Renderer};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::time::{Duration, Instant};

pub fn run() -> Result<()> {
    let path = std::env::args_os()
        .nth(2)
        .context("Usage: Lichtsaal --benchmark-renderer <local video>")?;
    let path = std::fs::canonicalize(path)?;
    ensure!(path.is_file(), "Expected a local video file");
    let requested = match std::env::var("LICHTSAAL_VIDEO_OUTPUT").as_deref() {
        Ok("metal") => Output::Metal,
        Ok("wgpu") => Output::Wgpu,
        Ok("image") => Output::Image,
        Err(_) => Output::configured(),
        _ => bail!("Choose metal, wgpu or image for LICHTSAAL_VIDEO_OUTPUT"),
    };
    #[cfg(not(target_os = "macos"))]
    ensure!(requested == Output::Image, "Only image output is available on this platform");
    let mut renderer = Renderer {
        output: requested,
        ..Default::default()
    };
    let player = Player::for_render_benchmark()?;
    let (wake, ready) = std::sync::mpsc::sync_channel(1);
    player.enable_video(move || {
        let _ = wake.try_send(());
    })?;
    let cpu = super::metrics::Cpu::start();
    let mut video = serde_json::Value::Null;
    let start = Instant::now();
    player.play(path.to_str().context("Non-UTF8 file name")?, None, 0., None)?;
    let mut samples = Vec::new();
    let mut presented = Vec::new();
    let mut size = (0, 0);
    let mut decoder = None;
    let mut fps = None;
    let mut output_drops = None;
    let mut decoder_drops = None;
    let mut last = None;
    while start.elapsed() < Duration::from_secs(30) {
        let _ = ready.recv_timeout(Duration::from_millis(100));
        if player.take_finished() {
            break;
        }
        let state = player.playback();
        if !state.active || state.width <= 0 || state.height <= 0 {
            if !samples.is_empty() {
                break;
            }
            if start.elapsed() > Duration::from_secs(8) {
                bail!("No decoded frames");
            }
            player.discard_frame();
            continue;
        }
        if !player.has_new_frame() {
            continue;
        }
        ensure!(
            state.width <= 7680 && state.height <= 4320,
            "Video exceeds supported resolution"
        );
        let (w, h) = (state.width as usize, state.height as usize);
        ensure!(
            requested == Output::Image || (w.is_multiple_of(2) && h.is_multiple_of(2)),
            "NV12 needs even dimensions"
        );
        ensure!(size == (0, 0) || size == (w, h), "Resolution changed during benchmark");
        size = (w, h);
        let before = Instant::now();
        let picture = renderer.draw(&player, w, h, false)?;
        ensure!(
            requested == renderer.output,
            "{requested:?} unavailable. Refusing to report timings from {:?}",
            renderer.output
        );
        if let Some(frame) = picture {
            let at = Instant::now();
            samples.push((at - before).as_secs_f64() * 1000.);
            presented.push((at - start).as_secs_f64() * 1000.);
            last = Some(frame);
            // Counters can disappear at EOF. Retain the last available sample,
            // including startup drops that the warm draw timings don't capture.
            for (name, counter) in [
                ("frame-drop-count", &mut output_drops),
                ("decoder-frame-drop-count", &mut decoder_drops),
            ] {
                if let Some(value) = player.property(name).and_then(|v| v.parse::<u64>().ok()) {
                    *counter = Some(value);
                }
            }
            if samples.len() == 1 {
                video = super::metrics::details(&player);
                decoder = player.property("hwdec-current");
                fps = player.property("container-fps").and_then(|s| s.parse::<f64>().ok());
            }
        }
    }
    let cpu_percent = cpu.percent();
    drop(last);
    player.stop()?;
    ensure!(samples.len() > 10, "Need more than ten frames. Use a longer video.");
    let warmup = 5;
    let mut draws = samples[warmup..].to_vec();
    let mut gaps: Vec<_> = presented[warmup..].windows(2).map(|p| p[1] - p[0]).collect();
    let over = fps.map(|f| draws.iter().filter(|ms| **ms * f > 1000.).count());
    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "processCpuPercent": cpu_percent,
        "codec": video["codec"],
        "pixelFormat": video["pixelFormat"],
        "transfer": video["transfer"],
        "output": format!("{requested:?}"),
        "width": size.0,
        "height": size.1,
        "hwdec": decoder,
        "sourceFps": fps,
        "frames": samples.len(),
        "mpvOutputDrops": output_drops,
        "mpvDecoderDrops": decoder_drops,
        "firstDrawMs": samples[0],
        "warmupFrames": warmup,
        "firstFrameMs": presented[0],
        "drawMedianMs": percentile(&mut draws, 50),
        "drawP95Ms": percentile(&mut draws, 95),
        "drawsOverFrameBudget": over,
        "workerGapP95Ms": percentile(&mut gaps, 95),
        "workerFps": 1000. * gaps.len() as f64 / (presented.last().unwrap() - presented[warmup])
    });
    println!("{report}");
    Ok(())
}

pub(super) fn percentile(samples: &mut [f64], p: usize) -> f64 {
    samples.sort_unstable_by(f64::total_cmp);
    samples[(samples.len() * p).div_ceil(100) - 1]
}

#[test]
fn percentile_uses_nearest_rank() {
    let mut samples = [4., 1., 3., 2.];
    assert_eq!(percentile(&mut samples, 50), 2.);
    assert_eq!(percentile(&mut samples, 95), 4.);
}
