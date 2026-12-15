//! Opportunistic, local-only library analysis. Nothing here changes the playhead.
use super::{Core, LibraryNowPlaying, PlayerChoice};
use std::{path::Path, sync::Arc, time::Duration};

type Span = (f64, f64);

#[derive(Clone, Debug, Default)]
pub struct Segments {
    pub token: u64,
    pub intro: Option<Span>,
    pub credits: Vec<Span>,
    pub(super) full_screen: bool,
}

impl Segments {
    pub fn in_credits(&self, time: f64) -> bool {
        !self.full_screen && self.credits.iter().any(|&(a, b)| (a..b).contains(&time))
    }
}

impl Core {
    pub(super) fn analyse(self: &Arc<Self>, item: &LibraryNowPlaying, duration: f64) {
        let Some(s) = self.switch.as_ref().filter(|s| s.choice() == PlayerChoice::Builtin) else {
            return;
        };
        let Some(id) = item.id.as_i64() else { return };
        let mut rt = self.runtime.lock();
        if rt.analysis.is_some() || !duration.is_finite() || rt.stopped {
            return;
        }
        let episode = item.media_type == "episode";
        let local = s.local().clone();
        let token = rt.play_generation;
        rt.segments.send_replace(Segments {
            token,
            ..Default::default()
        });
        if episode {
            self.look_ahead(id, token);
        }
        let weak = Arc::downgrade(self);
        let bin = self.settings.ffmpeg_bin.clone();
        rt.analysis = Some(tokio::spawn(async move {
            let Some((file, peer)) = local.analysis_files(episode, id).await else {
                return;
            };
            let publish = |result: &Segments| {
                let Some(core) = weak.upgrade() else { return };
                let rt = core.runtime.lock();
                if rt.play_generation == token && rt.analysis.is_some() {
                    rt.segments.send_modify(|current| {
                        current.token = token;
                        current.intro = result.intro;
                        current.credits.clone_from(&result.credits);
                    });
                }
            };
            let meta = extract(&bin, &file, &[], &["-map_chapters", "0", "-f", "ffmetadata"]).await;
            let mut cues = chapters(&meta.map(|o| o.stdout).unwrap_or_default(), duration);
            publish(&cues);
            if cues.intro.is_none()
                && let Some(peer) = peer
            {
                let limit = (duration * 0.25).min(300.);
                if let Some(a) = audio(&bin, &file, limit).await
                    && let Some(b) = audio(&bin, &peer, limit).await
                {
                    cues.intro = tokio::task::spawn_blocking(move || theme(&a, &b)).await.ok().flatten();
                    publish(&cues);
                }
            }
            if cues.credits.is_empty() {
                cues.credits = scan_tail(&bin, &file, duration).await;
                publish(&cues);
            }
        }));
    }

    pub(crate) async fn next_still(&self, token: u64) -> Option<Vec<u8>> {
        let id = {
            let rt = self.runtime.lock();
            let offer = rt.next.borrow().as_ref().filter(|n| n.token == token).map(|n| n.id);
            offer.or_else(|| rt.following.borrow().as_ref().filter(|n| n.token == token).map(|n| n.id))?
        };
        let (file, _) = self.switch.as_ref()?.local().analysis_files(true, id).await?;
        let out = extract(
            &self.settings.ffmpeg_bin,
            &file,
            &["-ss", "12"],
            &[
                "-map",
                "0:V:0",
                "-frames:v",
                "1",
                "-vf",
                "scale=720:-2",
                "-c:v",
                "mjpeg",
                "-f",
                "image2pipe",
            ],
        )
        .await?;
        (!out.stdout.is_empty()).then_some(out.stdout)
    }
}

async fn extract(bin: &str, file: &Path, before: &[&str], after: &[&str]) -> Option<std::process::Output> {
    let mut cmd = ytsession::media_command(bin);
    cmd.kill_on_drop(true)
        .args([
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-threads",
            "1",
            "-filter_threads",
            "1",
        ])
        .args(before)
        .arg("-i")
        .arg(file)
        .args(after)
        .arg("pipe:1");
    tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .ok()?
        .ok()
        .filter(|o| o.status.success())
}

fn chapters(raw: &[u8], duration: f64) -> Segments {
    let mut cues = Segments::default();
    let text = String::from_utf8_lossy(raw);
    for chapter in text.split("[CHAPTER]").skip(1) {
        let get = |key: &str| {
            chapter
                .lines()
                .filter_map(|line| line.split_once('='))
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.trim())
                .unwrap_or("")
        };
        let number = |s: &str| s.parse::<f64>().unwrap_or(f64::NAN);
        let Some((p, q)) = get("TIMEBASE").split_once('/') else {
            continue;
        };
        let unit = number(p) / number(q);
        let a = number(get("START")) * unit;
        let b = number(get("END")) * unit;
        if !(a >= 0. && a < b && b <= duration + 2.) {
            continue;
        }
        match get("title").to_lowercase().as_str() {
            "intro" | "opening" | "opening credits" | "main titles" | "vorspann" | "op"
                if a < duration * 0.35 && b - a <= 180. =>
            {
                cues.intro = Some((a, b))
            }
            "credits" | "end credits" | "closing credits" | "outro" | "ending" | "abspann" | "ed"
                if a > duration * 0.6 =>
            {
                cues.credits
                    .push((a, if b >= duration - 0.5 { duration + 1. } else { b }))
            }
            _ => {}
        }
    }
    cues
}

// Ten signatures per second. Split each 100ms of mono PCM into sixteen
// wavelet bands and compare relative energy, independent of recording gain.
async fn audio(bin: &str, path: &Path, limit: f64) -> Option<Vec<u8>> {
    let out = extract(
        bin,
        path,
        &[],
        &[
            "-map",
            "0:a:0",
            "-t",
            &limit.to_string(),
            "-ac",
            "1",
            "-ar",
            "5120",
            "-f",
            "s16le",
        ],
    )
    .await?;
    Some(out.stdout)
}

fn theme(a: &[u8], b: &[u8]) -> Option<Span> {
    let a = fingerprint(a);
    // The episode cuts may be between samples. Retry half a window later.
    repeated(&a, &fingerprint(b)).or_else(|| repeated(&a, &fingerprint(b.get(512..)?)))
}

fn fingerprint(bytes: &[u8]) -> Vec<u32> {
    let mut last = [0.; 16];
    bytes
        .chunks_exact(1024)
        .map(|block| {
            let mut bands = [0f32; 16];
            for chunk in block.chunks_exact(32) {
                let mut x: [f32; 16] =
                    std::array::from_fn(|i| i16::from_le_bytes([chunk[i * 2], chunk[i * 2 + 1]]) as f32);
                for step in [1, 2, 4, 8] {
                    for pair in x.chunks_exact_mut(2 * step) {
                        for i in 0..step {
                            let (a, b) = (pair[i], pair[i + step]);
                            pair[i] = a + b;
                            pair[i + step] = a - b;
                        }
                    }
                }
                for (sum, sample) in bands.iter_mut().zip(x) {
                    *sum += sample * sample;
                }
            }
            let mut sig = 0;
            if bands.iter().sum::<f32>() > 2_000_000. {
                for i in 0..16 {
                    sig |= u32::from(bands[i] > bands[i ^ 8]) << i;
                    sig |= u32::from(bands[i] > last[i]) << (16 + i);
                }
            }
            last = bands;
            sig
        })
        .collect()
}

// Search diagonals so different cold opens do not shift the match. Reward
// near-identical audio, tolerate short glitches, reject silence and steady tones.
fn repeated(a: &[u32], b: &[u32]) -> Option<Span> {
    const MIN: usize = 150;
    let mut best = 0;
    let mut span = None;
    for offset in -(b.len() as isize)..a.len() as isize {
        let x = offset.max(0) as usize;
        let y = (-offset).max(0) as usize;
        let (mut score, mut begin) = (0i32, 0);
        for (i, (&l, &r)) in a[x..].iter().zip(&b[y..]).enumerate() {
            let distance = (l ^ r).count_ones();
            score += match distance {
                _ if l == 0 || r == 0 => -4,
                0..=3 => 4,
                4..=6 => 2,
                7..=9 => 0,
                _ => -4,
            };
            if score <= 0 {
                score = 0;
                begin = i + 1;
                continue;
            }
            let len = i + 1 - begin;
            if score > best && len >= MIN && score >= len as i32 {
                best = score;
                span = Some((x + begin, x + i + 1));
            }
        }
    }
    let (a0, a1) = span?;
    let distinct = a[a0..a1].iter().collect::<std::collections::HashSet<_>>();
    (a1 - a0 <= 1500 && distinct.len() > 45).then_some((a0 as f64 / 10., a1 as f64 / 10.))
}

const FRAME: usize = 160 * 90;

fn text_on_black(pixels: &[u8]) -> bool {
    let dark = pixels.iter().filter(|&&v| v < 32).count();
    let light = pixels.iter().filter(|&&v| v > 95).count();
    let rows = pixels
        .chunks_exact(160)
        .take(74)
        .skip(8)
        .filter(|row| row.windows(2).filter(|p| p[0].abs_diff(p[1]) > 50).count() >= 4)
        .count();
    dark > FRAME * 86 / 100 && (18..FRAME / 10).contains(&light) && rows >= 4
}

async fn scan_tail(bin: &str, path: &Path, duration: f64) -> Vec<Span> {
    let from = duration - (duration * 0.18).min(480.);
    let Some(out) = extract(
        bin,
        path,
        &["-ss", &from.to_string(), "-skip_frame", "nokey", "-loglevel", "info"],
        &[
            "-map",
            "0:V:0",
            "-vf",
            "select='isnan(prev_selected_t)+gte(t-prev_selected_t,1)',scale=160:90,format=gray,showinfo",
            "-fps_mode",
            "passthrough",
            "-frames:v",
            "600",
            "-f",
            "rawvideo",
        ],
    )
    .await
    else {
        return vec![];
    };
    let log = String::from_utf8_lossy(&out.stderr);
    let times = log.lines().filter(|s| s.contains("Parsed_showinfo")).filter_map(|s| {
        let t = s
            .split_once("pts_time:")?
            .1
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()?;
        Some(from + t)
    });
    let mut result = vec![];
    let mut run = None;
    let mut count = 0;
    for (t, frame) in times
        .zip(out.stdout.chunks_exact(FRAME))
        .chain(std::iter::once((duration + 1., &[][..])))
    {
        if text_on_black(frame) {
            run.get_or_insert(t);
            count += 1;
        } else if let Some(start) = run.take() {
            if count >= 3 && t - start >= 10. {
                result.push((start, t));
            }
            count = 0;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_chapters_stop_at_the_stinger() {
        let cues = chapters(b"[CHAPTER]\nTIMEBASE=1/1000\nSTART=51000\nEND=93000\ntitle=Vorspann\n[CHAPTER]\nTIMEBASE=1/1\nSTART=950\nEND=990\nTITLE=End Credits\n[CHAPTER]\nTIMEBASE=1/0\nSTART=0\nEND=1\ntitle=Intro",1000.);
        assert_eq!(cues.intro, Some((51., 93.)));
        assert!(cues.in_credits(965.));
        assert!(!cues.in_credits(990.));
        assert!(!cues.in_credits(949.));
    }

    #[test]
    fn matches_a_theme_with_different_cold_opens_and_gain() {
        let samples = |delay: usize, gain: f32, seed: u32| {
            let mut rng = seed;
            let mut buf = Vec::new();
            for i in 0..(5120 * 55) {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let mut v = (rng as i32 as f32 / i32::MAX as f32) * 0.6;
                if (delay..delay + 5120 * 24).contains(&i) {
                    let t = (i - delay) as f32 / 5120.;
                    let note = (t * 5.).floor();
                    v = (t * (560. + (note * 347.) % 2310.)).sin() + 0.4 * (t * (2470. + note * 27.)).cos() + v * 0.003;
                }
                buf.extend_from_slice(&((v * gain) as i16).to_le_bytes());
            }
            buf
        };
        let a = samples(5120 * 12, 11300., 7);
        for offset in [0, 80, 170, 250, 378] {
            let b = samples(5120 * 3 + offset, 6800., 24);
            let (start, end) = theme(&a, &b).unwrap_or_else(|| panic!("theme offset {offset}"));
            assert!((start - 12.).abs() < 0.5 && (end - 36.).abs() < 0.5, "{start}..{end}");
            assert_eq!(theme(&a[..130 * 1024], &b), None);
        }
        assert_eq!(repeated(&[0; 400], &[0; 400]), None);
        assert_eq!(repeated(&[233; 400], &[233; 400]), None);
        assert_eq!(theme(&a, &samples(5120 * 60, 11200., 122)), None);
    }

    #[test]
    fn black_leader_and_subtitles_are_not_credits() {
        let mut frame = vec![0; FRAME];
        assert!(!text_on_black(&frame));
        for row in frame.chunks_mut(160).skip(76) {
            row[40..120].fill(200);
        }
        assert!(!text_on_black(&frame));
        for y in (18..60).step_by(4) {
            for x in (45..115).step_by(3) {
                frame[y * 160 + x] = 192;
            }
        }
        assert!(text_on_black(&frame));
        assert!(!text_on_black(&vec![128; FRAME]));
    }

    #[tokio::test]
    async fn ffmpeg_decodes_credit_cards_and_keeps_post_credit_scene() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("episode.mkv");
        let meta = dir.path().join("chapters.txt");
        std::fs::write(
            &meta,
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=3000\nEND=21000\ntitle=Intro\n",
        )
        .unwrap();
        let Ok(result) = Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=160x90:r=2:d=120,drawgrid=w=20:h=40:t=1:c=white:enable='between(t,100,114)'",
                "-i",
            ])
            .arg(&meta)
            .args(["-map_chapters", "1", "-c:v", "mpeg4", "-g", "4"])
            .arg(&file)
            .status()
        else {
            return;
        };
        assert!(result.success());
        let meta = extract("ffmpeg", &file, &[], &["-map_chapters", "0", "-f", "ffmetadata"])
            .await
            .unwrap();
        assert_eq!(chapters(&meta.stdout, 120.).intro, Some((3., 21.)));
        let spans = scan_tail("ffmpeg", &file, 120.).await;
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert!(
            (spans[0].0 - 100.).abs() < 2.1 && (spans[0].1 - 115.).abs() < 2.1,
            "{spans:?}"
        );
    }
}
