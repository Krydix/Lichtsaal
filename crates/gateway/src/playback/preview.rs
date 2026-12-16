//! A separate, bounded decoder for the phone. The client can name only
//! a position and playback generation, never a path or a network location.
use super::{Core, PlayerChoice};
use std::{collections::VecDeque, time::Duration};
use tokio::time::timeout;

pub(super) type Cache = VecDeque<(u64, u32, Vec<u8>)>;

impl Core {
    pub(crate) async fn preview(&self, token: u64, seconds: u32) -> Option<Vec<u8>> {
        let switch = self
            .switch
            .as_ref()
            .filter(|s| s.choice() == PlayerChoice::Builtin)?;
        // Serialize decodes across remotes and drop obsolete requests quickly.
        let mut cache = timeout(Duration::from_millis(350), self.previews.lock())
            .await
            .ok()?;
        let (duration, proxy, cancel) = {
            let rt = self.runtime.lock();
            let duration = rt.app.playback.duration;
            if rt.play_generation != token
                || rt.stopped
                || rt.app.now_playing.is_none()
                || !duration.is_finite()
                || duration <= 0.
                || f64::from(seconds) > duration.ceil()
                || (rt.preview_proxy.is_none()
                    && (token == 0 || rt.segments.borrow().token != token))
            {
                return None;
            }
            (duration, rt.preview_proxy.clone(), rt.cancel.clone())
        };
        cache.retain(|(generation, _, _)| *generation == token);
        if let Some((_, _, bytes)) = cache.iter().find(|(_, at, _)| *at == seconds) {
            return Some(bytes.clone());
        }
        let mut cmd = ytsession::media_command(&self.settings.ffmpeg_bin);
        cmd.kill_on_drop(true).args([
            "-nostdin",
            "-loglevel",
            "error",
            "-threads",
            "2",
            "-skip_frame",
            "noref",
            "-skip_loop_filter",
            "all",
            "-filter_threads",
            "1",
            "-ss",
            &format!("{:.3}", f64::from(seconds).min((duration - 0.25).max(0.))),
        ]);
        if let Some(url) = proxy {
            // Generated locally by the YouTube stream proxy. Never forward cookies.
            cmd.args([
                "-protocol_whitelist",
                "http,tcp",
                "-format_whitelist",
                "mov,matroska,webm",
                "-i",
                &url,
            ]);
        } else {
            cmd.args(["-protocol_whitelist", "file", "-i"])
                .arg(switch.local().preview_file()?);
        }
        cmd.args([
            "-map",
            "0:V:0",
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            "scale=256:144:force_original_aspect_ratio=decrease:force_divisible_by=2",
            "-threads",
            "1",
            "-c:v",
            "mjpeg",
            "-q:v",
            "5",
            "-f",
            "image2pipe",
            "pipe:1",
        ]);
        let out = tokio::select! {
            _ = cancel.cancelled() => return None,
            result = timeout(Duration::from_secs(4), cmd.output()) => result.ok()?.ok()?,
        };
        if !out.status.success()
            || !out.stdout.starts_with(&[0xff, 0xd8])
            || self.runtime.lock().play_generation != token
        {
            return None;
        }
        cache.push_front((token, seconds, out.stdout.clone()));
        cache.truncate(16);
        Some(out.stdout)
    }
}
