//! Connects the backend's playback commands to the player in this window.

use gateway::{OutputState, VideoOutput};
use player::Player;

pub struct Screen(pub Player);

impl VideoOutput for Screen {
    fn play(&self, source: &str, title: Option<&str>, start_seconds: f64) -> anyhow::Result<()> {
        self.0.play(source, title, start_seconds, None)
    }
    fn play_with_audio(&self, source: &str, audio_url: &str) -> anyhow::Result<()> {
        self.0.play(source, None, 0.0, Some(audio_url))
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
    fn state(&self) -> OutputState {
        let state = self.0.state();
        OutputState { active: state.active, paused: state.paused, position: state.position, duration: state.duration, volume: state.volume }
    }
}
