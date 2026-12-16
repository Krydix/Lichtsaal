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
    pub(super) checked_next: bool,
    pub(super) successor: Option<super::NextEpisode>,
}

impl Segments {
    pub fn credit_next(&self, time: f64) -> Option<&super::NextEpisode> {
        self.successor.as_ref().filter(|_| self.in_credits(time))
    }

    pub fn in_credits(&self, time: f64) -> bool {
        !self.full_screen && self.credits.iter().any(|&(a, b)| (a..b).contains(&time))
    }
}

impl Core {
    pub(super) fn analyse(self: &Arc<Self>, item: &LibraryNowPlaying, duration: f64) {
        let Some(s) = self
            .switch
            .as_ref()
            .filter(|s| s.choice() == PlayerChoice::Builtin)
        else {
            return;
        };
        let Some(id) = item.id.as_i64() else { return };
        let mut rt = self.runtime.lock();
        if rt.analysis.is_some() || !duration.is_finite() || rt.stopped {
            return;
        }
        // The player can report the outgoing duration for a poll after a
        // replacement. Wait until it has loaded this exact library file.
        if s.local().context().is_none() {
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
            let meta = extract(
                &bin,
                &file,
                &[],
                &["-map_chapters", "0", "-f", "ffmetadata"],
            )
            .await;
            let cues = chapters(&meta.map(|o| o.stdout).unwrap_or_default(), duration);
            let publish = |update: &dyn Fn(&mut Segments)| {
                let Some(core) = weak.upgrade() else { return };
                let rt = core.runtime.lock();
                if rt.play_generation == token && rt.analysis.is_some() {
                    rt.segments.send_modify(update);
                }
            };
            if cues.intro.is_some() || !cues.credits.is_empty() {
                publish(&|current| {
                    current.intro = cues.intro;
                    current.credits.clone_from(&cues.credits);
                });
            }
            // Run independently. Seeking into the ending must not wait on two
            // audio decodes and an alignment search at the start of the show.
            let intros = async {
                if cues.intro.is_none()
                    && let Some(peer) = peer
                {
                    let limit = (duration * 0.35).min(480.);
                    if let Some(a) = audio(&bin, &file, limit).await
                        && let Some(b) = audio(&bin, &peer, limit).await
                        && let Ok(Some(span)) =
                            tokio::task::spawn_blocking(move || theme(&a, &b)).await
                    {
                        publish(&|current| current.intro = Some(span));
                    }
                }
            };
            let endings = async {
                if cues.credits.is_empty() {
                    scan_tail(&bin, &file, duration, episode, |spans| {
                        publish(&|current| current.credits = spans.clone());
                    })
                    .await;
                }
            };
            tokio::join!(intros, endings);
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

async fn extract(
    bin: &str,
    file: &Path,
    before: &[&str],
    after: &[&str],
) -> Option<std::process::Output> {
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
        let title = get("title").to_lowercase();
        let name = title.trim_start_matches(|c: char| {
            c.is_ascii_digit() || c.is_whitespace() || ".:-–_".contains(c)
        });
        let words = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        match words.as_str() {
            "intro" | "opening" | "opening credits" | "main titles" | "vorspann" | "op"
            | "opening titles" | "opening theme" | "title sequence"
                if a < duration * 0.35 && b - a <= 180. =>
            {
                cues.intro = Some((a, b))
            }
            "credits" | "end credits" | "closing credits" | "outro" | "ending" | "abspann"
            | "ed" | "closing titles" | "end titles" | "ending credits" | "ending theme"
            | "endcredits" | "schlusstitel"
                if a > duration * 0.6 =>
            {
                cues.credits.push((
                    a,
                    if b >= duration - 0.5 {
                        duration + 1.
                    } else {
                        b
                    },
                ))
            }
            _ => {}
        }
    }
    cues
}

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
    // Compare all four phases. Taking the first match can truncate a theme
    // when the edit falls between two 100 ms analysis windows.
    [0, 256, 512, 768]
        .into_iter()
        .filter_map(|offset| repeated(&a, &fingerprint(b.get(offset..)?)))
        .max_by_key(|&(score, _)| score)
        .map(|(_, span)| span)
}

// Ten signatures per second. Compare changes in normalized autocorrelation
// at 32 short lags. This tracks changing pitch and timbre across encodes
// without depending on gain, waveform phase or a particular sample value.
fn fingerprint(bytes: &[u8]) -> Vec<u32> {
    let mut last = [0.; 32];
    bytes
        .chunks_exact(1024)
        .map(|block| {
            let x: [f32; 512] = std::array::from_fn(|i| {
                i16::from_le_bytes([block[i * 2], block[i * 2 + 1]]) as f32
            });
            let mut bands = [0f32; 32];
            for (i, p) in bands.iter_mut().enumerate() {
                let mut sums = [0.; 8];
                for j in (0..480).step_by(8) {
                    for k in 0..8 {
                        sums[k] += x[j + k] * x[j + k + i + 1];
                    }
                }
                *p = sums.iter().sum();
            }
            let energy = x.iter().map(|v| v * v).sum::<f32>();
            let mut sig = 0;
            if energy > 250_000. {
                for i in 0..32 {
                    bands[i] /= energy;
                    // Retain some absolute pitch information on held notes,
                    // where a pure first difference would be dominated by noise.
                    sig |= u32::from(bands[i] > 0.80 * last[i]) << i;
                }
            }
            last = bands;
            sig
        })
        .collect()
}

// Search diagonals so different cold opens do not shift the match. Reward
// near-identical audio, tolerate short glitches, reject silence and steady tones.
fn repeated(a: &[u32], b: &[u32]) -> Option<(i32, Span)> {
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
    (a1 - a0 <= 1500 && distinct.len() > 45).then_some((best, (a0 as f64 / 10., a1 as f64 / 10.)))
}

const WIDTH: usize = 320;
const FRAME: usize = WIDTH * 180;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sample {
    Text,
    Blank,
    Scene,
}

fn classify(pixels: &[u8]) -> Sample {
    let dark = pixels.iter().filter(|&&v| v < 36).count();
    let light = pixels.iter().filter(|&&v| v > 95).count();
    if dark >= FRAME * 999 / 1000 && light < 12 {
        return Sample::Blank;
    }
    if dark < FRAME * 84 / 100 || !(30..FRAME / 8).contains(&light) {
        return Sample::Scene;
    }
    // Count repeated thin strokes across multiple scanlines. Exclude the
    // subtitle band and letterbox edges. Small credit type loses contrast
    // after downsampling, especially white-on-black cards on Blu-ray.
    let rows = pixels
        .chunks_exact(WIDTH)
        .take(148)
        .skip(16)
        .filter(|row| {
            row.windows(2)
                .filter(|p| p[0].abs_diff(p[1]) > 32)
                .take(6)
                .count()
                == 6
        })
        .take(3)
        .count();
    if rows == 3 {
        Sample::Text
    } else {
        Sample::Scene
    }
}

// Each sample covers one second. A brief cut between cards is harmless,
// but a sustained return to normal footage splits the roll at the first
// non-credit frame, leaving any mid- or post-credit scene full size.
fn credit_runs(samples: &[Sample], from: f64, duration: f64) -> Vec<Span> {
    let mut spans = Vec::new();
    let (mut begin, mut last, mut count) = (0, 0, 0);
    for (i, sample) in samples.iter().copied().chain([Sample::Scene]).enumerate() {
        if sample == Sample::Text {
            if count == 0 {
                begin = i;
            }
            last = i;
            count += 1;
        } else if count > 0 && (i == samples.len() || i - last > 2) {
            let length = last + 1 - begin;
            if count >= 7 && length >= 8 && count * 3 >= length * 2 {
                let end = from + (last + 1) as f64;
                let trailing_black = samples[last + 1..].iter().all(|s| *s == Sample::Blank);
                let end = if trailing_black && duration - end <= 4.01 {
                    duration + 1.
                } else {
                    end
                };
                spans.push((from + begin as f64, end));
            }
            count = 0;
        }
    }
    spans
}

async fn scan_tail(
    bin: &str,
    path: &Path,
    duration: f64,
    episode: bool,
    mut publish: impl FnMut(Vec<Span>),
) {
    // Random-access frames can be twenty seconds apart. Decode reference
    // frames in bounded chunks, then resample by timestamp, including VFR.
    // Analyse the last two minutes first, so a late resume gets cues quickly.
    let limit = (duration * 0.25)
        .min(if episode { 300. } else { 900. })
        .ceil() as usize;
    let mut samples = Vec::new();
    let mut scanned = 0;
    while scanned < limit {
        let length = (limit - scanned).min(120);
        let from = (duration - (scanned + length) as f64).max(0.);
        let Some(out) = extract(
            bin,
            path,
            &[
                "-ss",
                &from.to_string(),
                "-skip_frame",
                "noref",
                "-threads",
                "3",
            ],
            &[
                "-map",
                "0:V:0",
                "-vf",
                "fps=1:start_time=0,scale=320:180,format=gray",
                "-frames:v",
                &length.to_string(),
                "-f",
                "rawvideo",
            ],
        )
        .await
        else {
            break;
        };
        let mut chunk = out
            .stdout
            .chunks_exact(FRAME)
            .map(classify)
            .collect::<Vec<_>>();
        // Never extend a partial decode across an unread region.
        if chunk.len() + 1 < length {
            break;
        }
        chunk.resize(length, Sample::Scene);
        chunk.append(&mut samples);
        samples = chunk;
        scanned += length;
        let spans = credit_runs(&samples, from, duration);
        let bounded = spans.first().is_some_and(|s| s.0 >= from + 15.);
        if !spans.is_empty() {
            publish(spans);
        }
        if bounded && episode {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_bridge_fades_but_never_swallow_a_scene() {
        use Sample::*;
        let mut frames = vec![Scene; 60];
        frames[3..5].fill(Text); // isolated title
        frames[10..31].fill(Text);
        frames[16..18].fill(Blank);
        frames[39..56].fill(Text);
        frames[56..].fill(Blank);
        assert_eq!(credit_runs(&frames, 940., 1000.), [(950., 971.), (979., 1001.)]);
        frames[57..].fill(Scene);
        assert_eq!(credit_runs(&frames, 940., 1000.), [(950., 971.), (979., 996.)]);
    }

    #[test]
    fn chapter_titles_allow_numbers_and_separators_but_reject_post_credits() {
        let cues = chapters(b"[CHAPTER]\nTIMEBASE=1/1\nSTART=45\nEND=105\ntitle=02 - Opening Theme\n[CHAPTER]\nTIMEBASE=1/1\nSTART=950\nEND=985\ntitle=09. END_TITLES\n[CHAPTER]\nTIMEBASE=1/1\nSTART=985\nEND=1000\ntitle=Post-Credits Scene", 1000.);
        assert_eq!(cues.intro, Some((45., 105.)));
        assert_eq!(cues.credits, [(950., 985.)]);
    }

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
                    v = (t * (560. + (note * 347.) % 2310.)).sin()
                        + 0.4 * (t * (2470. + note * 27.)).cos()
                        + v * 0.003;
                }
                buf.extend_from_slice(&((v * gain) as i16).to_le_bytes());
            }
            buf
        };
        let a = samples(5120 * 12, 11300., 7);
        for offset in [0, 80, 170, 250, 378] {
            let b = samples(5120 * 3 + offset, 6800., 24);
            let (start, end) = theme(&a, &b).unwrap_or_else(|| panic!("theme offset {offset}"));
            assert!(
                (start - 12.).abs() < 0.5 && (end - 36.).abs() < 0.5,
                "{start}..{end}"
            );
            assert_eq!(theme(&a[..130 * 1024], &b), None);
        }
        assert_eq!(repeated(&[0; 400], &[0; 400]), None);
        assert_eq!(repeated(&[233; 400], &[233; 400]), None);
        assert_eq!(theme(&a, &samples(5120 * 60, 11200., 122)), None);
    }

    #[test]
    fn black_leader_and_subtitles_are_not_credits() {
        let mut frame = vec![0; FRAME];
        assert!(classify(&frame) != Sample::Text);
        for row in frame.chunks_mut(WIDTH).skip(150) {
            row[40..120].fill(200);
        }
        assert!(classify(&frame) != Sample::Text);
        for y in (18..60).step_by(4) {
            for x in (45..115).step_by(3) {
                frame[y * WIDTH + x] = 192;
            }
        }
        assert!(classify(&frame) == Sample::Text);
        assert!(classify(&vec![128; FRAME]) != Sample::Text);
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
            .args(["-map_chapters", "1", "-c:v", "mpeg4", "-g", "40"])
            .arg(&file)
            .status()
        else {
            return;
        };
        assert!(result.success());
        let meta = extract(
            "ffmpeg",
            &file,
            &[],
            &["-map_chapters", "0", "-f", "ffmetadata"],
        )
        .await
        .unwrap();
        assert_eq!(chapters(&meta.stdout, 120.).intro, Some((3., 21.)));
        let mut spans = vec![];
        scan_tail("ffmpeg", &file, 120., false, |s| spans = s).await;
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert!(
            (spans[0].0 - 100.).abs() < 2.1 && (spans[0].1 - 115.).abs() < 2.1,
            "{spans:?}"
        );
    }
}
