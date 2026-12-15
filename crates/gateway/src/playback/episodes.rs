//! A natural end starts one transient TV countdown, independent of the phones.
use super::{Core, LibraryKind, PlayerChoice, image_url};
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;
#[derive(Clone, Debug, serde::Serialize)]
pub struct NextEpisode {
    pub token: u64,
    pub id: i64,
    pub title: String,
    pub meta: String,
    pub art: String,
    pub seconds: u8,
}

impl Core {
    pub fn upcoming(&self) -> tokio::sync::watch::Receiver<Option<NextEpisode>> {
        self.runtime.lock().next.subscribe()
    }

    // One countdown for all phones and the native window. A late Cancel or
    // Play now must never affect a replacement item, even in the same show.
    pub async fn answer_next(&self, token: u64, play: bool) -> Result<()> {
        let _command = self.commands.lock().await;
        let next = {
            let rt = self.runtime.lock();
            let next = rt.next.borrow().clone().filter(|n| n.token == token);
            if next.is_some() && !play {
                rt.next.send_replace(None);
            }
            next
        };
        if let Some(next) = next {
            if play {
                self.play_library_locked(LibraryKind::Episodes, next.id, true, Some(&next.title)).await?;
            } else {
                self.broadcast_state();
            }
        }
        Ok(())
    }

    pub(super) async fn offer_next(self: &Arc<Self>, id: i64) {
        let Some(s) = self.switch.as_ref().filter(|s| s.choice() == PlayerChoice::Builtin) else { return };
        if !s.local().take_finished() {
            return;
        }
        let Some(item) = s.local().following(id).await else { return };
        let Some(id) = item["id"].as_i64() else { return };
        let (token, cancel) = {
            let rt = self.runtime.lock();
            let art = [&item["thumbnail"], &item["fanart"], &item["poster"]]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            rt.next.send_replace(Some(NextEpisode {
                token: rt.play_generation,
                id,
                seconds: 10,
                title: item["title"].as_str().unwrap_or_default().into(),
                meta: format!(
                    "{} · S{} E{}",
                    item["showtitle"].as_str().unwrap_or_default(),
                    item["season"],
                    item["episode"]
                ),
                art: if art.starts_with("/api/kodi/image?") { art.into() } else { image_url(art) },
            }));
            (rt.play_generation, rt.cancel.clone())
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            use tokio::time::{Duration, Instant};
            let start = Instant::now();
            for elapsed in 1..=10 {
                tokio::select! {
                    _=cancel.cancelled()=>return,
                    _=tokio::time::sleep_until(start+Duration::from_secs(elapsed))=>{}
                }
                let Some(core) = weak.upgrade() else { return };
                if elapsed == 10 {
                    if let Err(e) = core.answer_next(token, true).await {
                        core.runtime.lock().app.playback.error = Some(Some(e.to_string()));
                        core.broadcast_state();
                    }
                    return;
                }
                let changed = core.runtime.lock().next.send_if_modified(|next| {
                    if let Some(n) = next
                        && n.token == token
                    {
                        n.seconds = 10 - elapsed as u8;
                        true
                    } else {
                        false
                    }
                });
                if !changed {
                    return;
                }
                core.broadcast_playback();
            }
        });
    }
}
