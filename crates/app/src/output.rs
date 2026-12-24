//! Connects the backend's playback commands to the player in this window.

use gateway::{OutputState, VideoOutput};
use player::Player;

pub struct Screen(pub Player);

/// Stands in for a player that could not start. The library, downloads and
/// the phones keep working, and every attempt to play says what is wrong.
pub struct Broken(pub String);

impl VideoOutput for Broken {
    fn play(&self, _: &str, _: Option<&str>, _: f64) -> anyhow::Result<()> {
        anyhow::bail!("{}", self.0)
    }
    fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn set_paused(&self, _: bool) -> anyhow::Result<()> {
        anyhow::bail!("{}", self.0)
    }
    fn seek_to(&self, _: f64) -> anyhow::Result<()> {
        anyhow::bail!("{}", self.0)
    }
    fn set_volume(&self, _: f64) -> anyhow::Result<()> {
        anyhow::bail!("{}", self.0)
    }
    fn state(&self) -> OutputState {
        OutputState::default()
    }
}

impl VideoOutput for Screen {
    fn play(&self, source: &str, title: Option<&str>, start_seconds: f64) -> anyhow::Result<()> {
        self.0.play(source, title, start_seconds, None)
    }
    fn play_with_audio(&self, source: &str, audio_url: &str, start: f64, title: Option<&str>) -> anyhow::Result<()> {
        self.0.play(source, title, start, Some(audio_url))
    }
    fn stop(&self) -> anyhow::Result<()> {
        self.0.stop()
    }
    fn set_paused(&self, paused: bool) -> anyhow::Result<()> {
        self.0.set_paused(paused)
    }
    fn seek_to(&self, seconds: f64) -> anyhow::Result<()> {
        self.0.seek_to(seconds)
    }
    fn set_volume(&self, percent: f64) -> anyhow::Result<()> {
        self.0.set_volume(percent)
    }
    fn take_finished(&self) -> bool {
        self.0.take_finished()
    }
    fn take_failure(&self) -> Option<String> {
        self.0.take_failure()
    }
    fn loaded(&self, file: &std::path::Path) -> bool {
        self.0.property("path").as_deref() == file.to_str()
    }
    fn options(&self) -> serde_json::Value {
        serde_json::json!({"speed":self.0.speed(),"tracks":self.0.state().tracks,
            "subtitleSize":self.0.subtitle_size(),"subtitleDelay":self.0.subtitle_delay()})
    }
    fn set_option(&self, option: gateway::OutputOption) -> anyhow::Result<()> {
        use gateway::OutputOption::*;
        match option {
            SubtitleSize { scale } => self.0.set_subtitle_size(scale),
            SubtitleDelay { seconds } => self.0.set_subtitle_delay(seconds),
            Speed { speed } => self.0.set_speed(speed),
            Audio { id } => self.0.select_track("audio", Some(id)),
            Sub { id } => self.0.select_track("sub", id),
        }
    }
    fn speed(&self) -> f64 {
        self.0.speed()
    }
    fn buffering(&self) -> bool {
        self.0.playback().buffering
    }
    fn state(&self) -> OutputState {
        let state = self.0.playback();
        OutputState {
            active: state.active,
            paused: state.paused,
            position: state.position,
            duration: state.duration,
            volume: state.volume,
        }
    }
}
