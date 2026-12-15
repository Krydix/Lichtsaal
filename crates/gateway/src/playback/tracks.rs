//! Apply library preferences once after load. Explicit commands and player
//! changes take the same command lock as the playback poller.
use super::{Core, PlayerChoice};
use anyhow::{Result, bail};
use serde_json::{Value, json};
impl Core {
    pub fn languages(&self) -> crate::languages::Languages {
        self.runtime
            .lock()
            .app
            .extra
            .get("languages")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub async fn save_languages(&self, languages: crate::languages::Languages) -> Result<()> {
        let _command = self.commands.lock().await;
        let old = self.languages();
        {
            let mut rt = self.runtime.lock();
            // An explicit change at home should win over earlier series choices for that field.
            if let Some(series) = rt.app.extra.get_mut("seriesTracks").and_then(Value::as_object_mut) {
                for value in series.values_mut().filter_map(Value::as_object_mut) {
                    if languages.audio != old.audio {
                        value.remove("audio");
                    }
                    if languages.subtitles != old.subtitles || languages.subtitle_language != old.subtitle_language {
                        value.remove("sub");
                    }
                }
                series.retain(|_, v| v.as_object().is_some_and(|o| !o.is_empty()));
            }
            rt.app.extra.insert("languages".into(), json!(languages));
        }
        self.persist().await
    }

    fn track_context(&self) -> Option<(Option<String>, String)> {
        if let Some(s) = &self.switch
            && s.choice() == PlayerChoice::Builtin
        {
            return s.local().context();
        }
        let rt = self.runtime.lock();
        let now = rt.app.now_playing.as_ref()?;
        let key = now["seriesId"].as_i64().map(|id| format!("kodi:{id}"));
        Some((key, String::new()))
    }

    pub async fn options(&self) -> Result<Value> {
        let mut options = if let Some(s) = &self.switch
            && s.choice() == PlayerChoice::Builtin
        {
            if s.local().screen_attached() { s.local().options()? } else { json!({"tracks":[],"speed":1}) }
        } else if self.runtime.lock().app.now_playing.is_some() {
            self.kodi.options().await?
        } else {
            json!({"tracks":[],"speed":1})
        };
        let (_, original) = self.track_context().unwrap_or_default();
        crate::languages::normalize(&mut options, &original);
        options["maxHeight"] = json!(self.ytdlp.max_height());
        Ok(options)
    }
    async fn send_option(&self, option: crate::OutputOption) -> Result<()> {
        if let Some(s) = &self.switch
            && s.choice() == PlayerChoice::Builtin
        {
            s.local().set_option(option)
        } else {
            self.kodi.set_option(option).await
        }
    }
    pub(super) async fn apply_languages(&self) -> Result<()> {
        self.runtime.lock().track_attempts -= 1;
        let Some((key, _)) = self.track_context() else { return Ok(()) };
        let saved = {
            let rt = self.runtime.lock();
            key.and_then(|k| rt.app.extra.get("seriesTracks")?.get(k).cloned()).unwrap_or_default()
        };
        // Leave an existing Kodi installation alone until a preference is chosen.
        if self.player_choice() == PlayerChoice::Kodi
            && saved.is_null()
            && !self.runtime.lock().app.extra.contains_key("languages")
        {
            self.runtime.lock().track_attempts = 0;
            return Ok(());
        }
        let options = self.options().await?;
        if options["tracks"].as_array().is_none_or(Vec::is_empty) && self.player_choice() == PlayerChoice::Builtin {
            return Ok(());
        }
        self.runtime.lock().track_attempts = 0;
        let system = self.runtime.lock().system_audio.clone();
        for change in crate::languages::select_with_system(&options, &self.languages(), &saved, &system) {
            self.send_option(change).await?;
            self.runtime.lock().options_revision += 1;
        }
        Ok(())
    }

    pub async fn set_option(&self, option: crate::OutputOption, remember: bool, identity: Option<&str>) -> Result<()> {
        let _command = self.commands.lock().await;
        if let Some(id) = identity
            && self.runtime.lock().app.now_playing.as_ref().and_then(|v| v["identity"].as_str()) != Some(id)
        {
            bail!("The title has changed. Choose the track again.");
        }
        let track = matches!(option, crate::OutputOption::Audio { .. } | crate::OutputOption::Sub { .. });
        let saved = if remember
            && track
            && let Some((Some(key), _)) = self.track_context()
        {
            crate::languages::remember(&self.options().await?, &option).map(|(field, value)| (key, field, value))
        } else {
            None
        };
        self.send_option(option).await?;
        {
            let mut rt = self.runtime.lock();
            rt.options_revision += 1;
            if track {
                rt.track_attempts = 0;
            }
        }
        if let Some((key, field, value)) = saved {
            self.runtime.lock().app.extra.entry("seriesTracks").or_insert_with(|| json!({}))[key][field] = value;
            self.persist().await?;
        }
        self.poll_now.notify_one();
        Ok(())
    }
}
