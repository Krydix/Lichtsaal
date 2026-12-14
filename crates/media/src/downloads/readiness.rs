//! Decides whether a film that is still downloading can be watched now.
//!
//! A film plays without pauses when the download stays ahead of the player
//! until the end. With a download faster than the film's bitrate a short
//! buffer is enough. With a slower one the player has to start late enough
//! that the last byte arrives just before it is shown; how late follows from
//! the two rates. That moment is what "you can watch it in one go from …"
//! means here.

/// What is known about one file while it downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamInputs {
    pub file_bytes: u64,
    /// Verified bytes anywhere in the file.
    pub have_bytes: u64,
    /// Verified bytes without a gap from the start of the file.
    pub buffered_bytes: u64,
    /// The end of the file, where most containers keep their index, is there.
    pub tail_ready: bool,
    /// Average download rate in bytes per second.
    pub rate: u64,
    /// Running time of the film; zero when unknown.
    pub runtime_seconds: u64,
    /// The rate was measured for too short a time to judge the swarm by it.
    pub warming_up: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Everything is on disk.
    Complete,
    /// Playing now should not pause.
    Ready,
    /// Playing can start shortly.
    Buffering,
    /// The download is slower than the film; playing now would keep pausing.
    Slow,
    /// Nothing is arriving.
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamPlan {
    pub verdict: Verdict,
    /// Bytes per second the film consumes while playing.
    pub bitrate: u64,
    /// How much of the buffer needed before starting is there, `0.0..=1.0`.
    pub buffer_progress: f64,
    /// Seconds until the film can play in one go; `None` while nothing arrives.
    pub starts_in: Option<u64>,
    /// Seconds until the whole film is on disk; `None` while nothing arrives.
    pub completes_in: Option<u64>,
}

/// Assumed when the catalog does not know the running time.
const DEFAULT_RUNTIME: u64 = 110 * 60;
/// Seconds of film that must be buffered before playing starts.
const BUFFER_SECONDS: u64 = 45;
const MIN_BUFFER: u64 = 8 << 20;
const MAX_BUFFER: u64 = 96 << 20;
/// Swarms slow down more often than they speed up; plan with part of the measured rate.
const RATE_CONFIDENCE: f64 = 0.85;
/// A wait up to this long is ordinary buffering, not a reason to warn.
pub const SOON: u64 = 150;

pub fn plan(inputs: StreamInputs) -> StreamPlan {
    let file = inputs.file_bytes.max(1);
    let runtime = if inputs.runtime_seconds >= 60 { inputs.runtime_seconds } else { DEFAULT_RUNTIME };
    let bitrate = (file / runtime).max(1);
    let remaining = file.saturating_sub(inputs.have_bytes);
    if remaining == 0 {
        return StreamPlan { verdict: Verdict::Complete, bitrate, buffer_progress: 1.0, starts_in: Some(0), completes_in: Some(0) };
    }
    let target = (bitrate * BUFFER_SECONDS).clamp(MIN_BUFFER, MAX_BUFFER).min(file);
    let missing = target.saturating_sub(inputs.buffered_bytes);
    let buffered = missing == 0 && inputs.tail_ready;
    // The index at the end is a few megabytes at most; it counts as the last tenth of the buffer.
    let buffer_progress = if buffered { 1.0 } else { (inputs.buffered_bytes.min(target) as f64 / target as f64) * if inputs.tail_ready { 1.0 } else { 0.9 } };

    let rate = inputs.rate as f64 * RATE_CONFIDENCE;
    let completes_in = (inputs.rate > 0).then(|| (remaining as f64 / inputs.rate as f64).ceil() as u64);
    let starts_in = (rate >= 1.0).then(|| {
        // Starting after `wait`, the player reaches the end `runtime` later; the download must be done by then.
        let wait = remaining as f64 / rate - runtime as f64;
        let buffer = if buffered { 0.0 } else { missing as f64 / rate + if inputs.tail_ready { 0.0 } else { 2.0 } };
        wait.max(buffer).max(0.0).ceil() as u64
    });
    let verdict = match starts_in {
        Some(0) if buffered => Verdict::Ready,
        _ if inputs.warming_up => Verdict::Buffering,
        None => Verdict::Stalled,
        Some(wait) if wait <= SOON => Verdict::Buffering,
        Some(_) => Verdict::Slow,
    };
    StreamPlan { verdict, bitrate, buffer_progress, starts_in, completes_in }
}

/// "about 40 seconds", "about 25 minutes", "about 1 hour 20 minutes".
pub fn about(seconds: u64) -> String {
    let plural = |count: u64, unit: &str| format!("{count} {unit}{}", if count == 1 { "" } else { "s" });
    match seconds {
        0..=9 => "a few seconds".to_string(),
        10..=89 => format!("about {} seconds", seconds.div_ceil(10) * 10),
        90..=3_299 => format!("about {}", plural(seconds.div_ceil(60), "minute")),
        _ => {
            let minutes = seconds.div_ceil(300) * 5;
            match (minutes / 60, minutes % 60) {
                (hours, 0) => format!("about {}", plural(hours, "hour")),
                (hours, minutes) => format!("about {} {}", plural(hours, "hour"), plural(minutes, "minute")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;
    /// A two-hour film of 6 GiB plays at about 0.85 MiB/s.
    fn film() -> StreamInputs {
        StreamInputs { file_bytes: 6 * GB, runtime_seconds: 2 * 60 * 60, ..StreamInputs::default() }
    }

    #[test]
    fn a_fast_download_plays_after_a_short_buffer() {
        let start = plan(StreamInputs { rate: 5 * MB, ..film() });
        assert_eq!(start.verdict, Verdict::Buffering);
        assert_eq!(start.bitrate, 6 * GB / 7200);
        assert!(start.starts_in.unwrap() <= 12, "{start:?}");
        assert_eq!(start.buffer_progress, 0.0);
        // The buffer alone is not enough while the index at the end is missing.
        let no_index = plan(StreamInputs { rate: 5 * MB, buffered_bytes: 60 * MB, have_bytes: 60 * MB, ..film() });
        assert_eq!(no_index.verdict, Verdict::Buffering);
        assert!(no_index.buffer_progress < 1.0);
        let ready = plan(StreamInputs { rate: 5 * MB, buffered_bytes: 60 * MB, have_bytes: 64 * MB, tail_ready: true, ..film() });
        assert_eq!((ready.verdict, ready.starts_in, ready.buffer_progress), (Verdict::Ready, Some(0), 1.0));
        assert!((1150..=1250).contains(&ready.completes_in.unwrap()));
    }

    #[test]
    fn a_slow_download_says_when_the_film_plays_in_one_go() {
        // 0.5 MiB/s against 0.85 MiB/s: the film takes 3 h 25 min to arrive and 2 h to play.
        let slow = StreamInputs { rate: MB / 2, buffered_bytes: 60 * MB, have_bytes: 64 * MB, tail_ready: true, ..film() };
        let plan_now = plan(slow);
        assert_eq!(plan_now.verdict, Verdict::Slow);
        let wait = plan_now.starts_in.unwrap();
        // Planned with 85 % of the rate: 6080 MiB / 0.425 MiB/s - 7200 s.
        assert!((7000..=7200).contains(&wait), "{wait}");
        assert!(plan_now.completes_in.unwrap() > wait);
        // Later, with enough on disk, the same slow download is ready although it is far from done.
        let later = plan(StreamInputs { have_bytes: 3 * GB + 200 * MB, ..slow });
        assert_eq!(later.verdict, Verdict::Ready);
        // Close to that point it is ordinary buffering, not a warning.
        let nearly = plan(StreamInputs { have_bytes: 3 * GB - 8 * MB, ..slow });
        assert_eq!(nearly.verdict, Verdict::Buffering);
        assert!(nearly.starts_in.unwrap() <= SOON);
    }

    #[test]
    fn nothing_arriving_is_a_stall_only_after_the_swarm_had_time() {
        let silent = StreamInputs { have_bytes: 10 * MB, buffered_bytes: 10 * MB, ..film() };
        assert_eq!(plan(StreamInputs { warming_up: true, ..silent }).verdict, Verdict::Buffering);
        let stalled = plan(silent);
        assert_eq!((stalled.verdict, stalled.starts_in, stalled.completes_in), (Verdict::Stalled, None, None));
        // A slow start is not judged either while the rate is still settling.
        assert_eq!(plan(StreamInputs { warming_up: true, rate: 50_000, ..silent }).verdict, Verdict::Buffering);
    }

    #[test]
    fn complete_files_and_odd_inputs() {
        let done = plan(StreamInputs { have_bytes: 6 * GB, buffered_bytes: 6 * GB, tail_ready: true, ..film() });
        assert_eq!((done.verdict, done.starts_in, done.completes_in), (Verdict::Complete, Some(0), Some(0)));
        // Unknown running time falls back to a usual one; tiny files need all of themselves.
        let small = plan(StreamInputs { file_bytes: 2 * MB, runtime_seconds: 0, rate: MB, ..StreamInputs::default() });
        assert_eq!(small.bitrate, 2 * MB / DEFAULT_RUNTIME);
        assert_eq!(small.verdict, Verdict::Buffering);
        assert_eq!(plan(StreamInputs::default()).verdict, Verdict::Stalled);
        assert_eq!(
            [5, 40, 61, 600, 1500, 3600, 4800, 7260].map(about),
            ["a few seconds", "about 40 seconds", "about 70 seconds", "about 10 minutes", "about 25 minutes", "about 1 hour", "about 1 hour 20 minutes", "about 2 hours 5 minutes"]
        );
    }
}
