//! Low-frequency snapshots of the frame worker. Never include a path, URL,
//! media title, account, adapter serial number or free-form error text.
use super::{Output, Picture, Player, PlayerState};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
fn process_seconds() -> Option<f64> {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage writes a complete rusage on success.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    Some(seconds(usage.ru_utime) + seconds(usage.ru_stime))
}

#[cfg(windows)]
fn process_seconds() -> Option<f64> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: all four out-pointers are valid and the process pseudo-handle is borrowed.
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut start, &mut end, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some((ticks(kernel) + ticks(user)) as f64 / 1e7)
}

pub(super) struct Cpu {
    at: Instant,
    seconds: Option<f64>,
}

impl Cpu {
    pub fn start() -> Self {
        Self {
            at: Instant::now(),
            seconds: process_seconds(),
        }
    }

    /// Process-wide. A fully occupied logical CPU counts as 100%.
    pub fn percent(&self) -> Option<f64> {
        let used = process_seconds()? - self.seconds?;
        let elapsed = self.at.elapsed().as_secs_f64();
        (elapsed > 0. && used >= 0.).then(|| (1000. * used / elapsed).round() / 10.)
    }
}

fn number(player: &Player, name: &str) -> Option<f64> {
    player.property(name)?.parse().ok().filter(|n: &f64| n.is_finite())
}

pub(super) fn details(player: &Player) -> Value {
    json!({
        "codec": player.property("video-format"),
        "pixelFormat": player.property("video-params/pixelformat"),
        "transfer": player.property("video-params/gamma"),
        "hwdec": player.property("hwdec-current"),
        "sourceFps": number(player, "container-fps"),
        "mpvOutputDrops": number(player, "frame-drop-count"),
        "mpvDecoderDrops": number(player, "decoder-frame-drop-count"),
        "audioCodec": player.property("audio-codec-name"),
        "audioOutput": player.property("current-ao"),
        "avSyncMs": number(player,"avsync").map(|s| (s * 1000.).round()),
    })
}

#[derive(Clone, Default)]
pub struct Diagnostics(Arc<Mutex<Value>>);

impl Diagnostics {
    pub fn snapshot(&self) -> Value {
        self.0.lock().unwrap().clone()
    }
}

pub(super) struct Window {
    cpu: Cpu,
    draws: Vec<f64>,
    published: bool,
}

impl Window {
    pub fn new() -> Self {
        Self {
            cpu: Cpu::start(),
            draws: Vec::with_capacity(120),
            published: false,
        }
    }

    pub fn record(
        &mut self,
        snapshot: &Diagnostics,
        player: &Player,
        state: &PlayerState,
        frame: &Picture,
        output: Output,
        draw: Duration,
    ) {
        self.draws.push(draw.as_secs_f64() * 1000.);
        let elapsed = self.cpu.at.elapsed().as_secs_f64();
        if self.published && elapsed < 1. {
            return;
        }
        let actual = match frame {
            Picture::Image(_) => Output::Image,
            #[cfg(target_os = "macos")]
            Picture::Metal(_) => output,
        };
        let mut info = details(player);
        info["width"] = state.width.into();
        info["height"] = state.height.into();
        info["output"] = format!("{actual:?}").into();
        info["renderer"] = format!("{output:?}").into();
        if self.published {
            info["processCpuPercent"] = json!(self.cpu.percent());
            info["workerFps"] = json!((10. * self.draws.len() as f64 / elapsed).round() / 10.);
            info["drawP95Ms"] = json!(super::benchmark::percentile(&mut self.draws, 95));
        }
        *snapshot.0.lock().unwrap() = info;
        self.draws.clear();
        self.published = true;
        self.cpu = Cpu::start();
    }
}

#[test]
fn process_clock_is_monotonic() {
    let cpu = Cpu::start();
    assert!(cpu.percent().is_some_and(|p| p.is_finite() && p >= 0.));
}
