//! Only a natural end advances playback. The reel can change during the ending.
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
    #[serde(rename = "duringCredits")]
    pub during_credits: bool,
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
            let mut rt = self.runtime.lock();
            let next = rt
                .next
                .borrow()
                .clone()
                .or_else(|| {
                    // A manual skip is available before the automatic reel change.
                    if !play || rt.next_cancelled {
                        return None;
                    }
                    rt.segments
                        .borrow()
                        .credit_next(rt.app.playback.current_time)
                        .cloned()
                })
                .filter(|n| n.token == token && rt.play_generation == token);
            if next.is_some() && !play {
                rt.next_cancelled = true;
                rt.segments.send_modify(|cues| cues.successor = None);
                rt.next.send_replace(None);
                // Nothing follows any more, so the poster leaves too.
                rt.following.send_replace(None);
            }
            next
        };
        if let Some(next) = next {
            if play {
                self.play_library_locked(LibraryKind::Episodes, next.id, true, Some(&next.title))
                    .await?;
            } else {
                self.broadcast_state();
            }
        }
        Ok(())
    }

    /// Episode after the current one, for the poster that hangs while the
    /// credits roll. A later start supersedes and clears it.
    pub fn following(&self) -> tokio::sync::watch::Receiver<Option<NextEpisode>> {
        self.runtime.lock().following.subscribe()
    }

    pub(super) fn look_ahead(self: &Arc<Self>, current: i64, token: u64) {
        let Some(s) = self.switch.as_ref().filter(|s| s.choice() == PlayerChoice::Builtin) else { return };
        let local = s.local().clone();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(item) = local.following(current).await else { return };
            let Some(id) = item["id"].as_i64() else { return };
            let Some(core) = weak.upgrade() else { return };
            let rt = core.runtime.lock();
            if rt.play_generation == token {
                rt.following.send_replace(Some(describe(&item, id, token, 0)));
            }
        });
    }

    /// Start the following episode before the current one ends. A stale
    /// token, from an item that has since been replaced, does nothing.
    pub async fn play_following(&self, token: u64) -> Result<()> {
        let _command = self.commands.lock().await;
        let next = self.runtime.lock().following.borrow().clone().filter(|n| n.token == token);
        if let Some(next) = next {
            self.play_library_locked(LibraryKind::Episodes, next.id, true, Some(&next.title)).await?;
        }
        Ok(())
    }

    async fn successor(&self, id: i64, seconds: u8, during_credits: bool) -> Option<NextEpisode> {
        let s = self
            .switch
            .as_ref()
            .filter(|s| s.choice() == PlayerChoice::Builtin)?;
        let item = s.local().following(id).await?;
        let token = self.runtime.lock().play_generation;
        let next = describe(&item, item["id"].as_i64()?, token, seconds);
        Some(NextEpisode { during_credits, ..next })
    }

    // Called with the playback command lock held. There is deliberately no
    // wall-clock timer here: a pause, stall or seek must not end the episode.
    pub(super) async fn preview_next(&self, id: i64, time: f64, duration: f64) {
        // Resolve once on entering credits. This is a choice, not a countdown:
        // it must not start the reel, cover a post-credit scene or advance at EOF.
        let lookup = {
            let rt = self.runtime.lock();
            let cues = rt.segments.borrow();
            !rt.next_cancelled && !cues.checked_next && cues.in_credits(time)
        };
        if lookup {
            let offer = self.successor(id, 0, true).await;
            self.runtime.lock().segments.send_modify(|cues| {
                cues.checked_next = true;
                cues.successor = offer;
            });
        }
        let rt = self.runtime.lock();
        let cues = rt.segments.borrow();
        let left = duration - time;
        let terminal = (0.0..=10.).contains(&left)
            && cues
                .credits
                .iter()
                .any(|&(a, b)| a <= time && b >= duration);
        let Some(offer) = cues
            .credit_next(time)
            .filter(|_| terminal && !rt.next_cancelled)
        else {
            rt.next.send_if_modified(|item| item.take().is_some());
            return;
        };
        let seconds = left.ceil().clamp(1., 10.) as u8;
        rt.next.send_if_modified(|item| {
            if let Some(next) = item {
                let changed = next.seconds != seconds;
                next.seconds = seconds;
                return changed;
            }
            // A seek straight to EOF still deserves a chance to cancel.
            if left < 7. {
                return false;
            }
            *item = Some(NextEpisode {
                seconds,
                ..offer.clone()
            });
            true
        });
    }

    pub(super) async fn finish_episode(self: &Arc<Self>, id: i64) -> Result<bool> {
        let Some(s) = self
            .switch
            .as_ref()
            .filter(|s| s.choice() == PlayerChoice::Builtin)
        else {
            return Ok(false);
        };
        let finished = s.local().take_finished();
        let preview = {
            let rt = self.runtime.lock();
            if !finished || rt.next_cancelled {
                rt.next.send_if_modified(|item| item.take().is_some());
                return Ok(false);
            }
            rt.next.borrow().clone().filter(|n| n.during_credits)
        };
        if let Some(next) = preview {
            self.play_library_locked(LibraryKind::Episodes, next.id, true, Some(&next.title))
                .await?;
            return Ok(true);
        }

        // Unknown ending, a post-credit scene, or an explicit full-screen
        // override: show the usual ten-second exchange after the last frame.
        let Some(next) = self.successor(id, 10, false).await else {
            return Ok(false);
        };
        let token = next.token;
        let cancel = {
            let rt = self.runtime.lock();
            rt.next.send_replace(Some(next));
            rt.cancel.clone()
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
        Ok(false)
    }
}

fn describe(item: &Value, id: i64, token: u64, seconds: u8) -> NextEpisode {
    let art = [&item["thumbnail"], &item["fanart"], &item["poster"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    NextEpisode {
        token,
        id,
        seconds,
        during_credits: false,
        title: item["title"].as_str().unwrap_or_default().into(),
        meta: format!(
            "{} · S{} E{}",
            item["showtitle"].as_str().unwrap_or_default(),
            item["season"],
            item["episode"]
        ),
        art: if art.starts_with("/api/kodi/image?") { art.into() } else { image_url(art) },
    }
}
