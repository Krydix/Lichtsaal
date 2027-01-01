//! Poll the catalog for aired episodes, then the configured indexers for a
//! usable release. Empty searches never turn into failed household requests.
use std::{sync::Arc, time::Duration};

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{AppError, AppResult, CatalogLibrary};

const BATCH: usize = 6;
const ACTOR: &str = "system:release-monitor";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonitorCommand {
    pub media: MediaRef,
    pub season: Option<i32>,
    pub quality_profile: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseMonitor {
    pub id: String,
    pub media: MediaRef,
    pub title: String,
    pub season: Option<i32>,
    pub quality_profile: String,
    pub since: NaiveDate,
    pub last_check: Option<DateTime<Utc>>,
    pub next_check: DateTime<Utc>,
    pub summary: String,
    pub matched: usize,
    #[serde(default)]
    pub upgrades: bool,
    cursor: usize,
}

impl Service {
    pub async fn monitors(&self) -> AppResult<Vec<ReleaseMonitor>> {
        self.store().monitors().await
    }

    pub async fn follow(&self, command: MonitorCommand) -> AppResult<ReleaseMonitor> {
        let MonitorCommand { media, season, quality_profile } = command;
        media.validate()?;
        if !matches!(quality_profile.as_str(), "1080p" | "4k" | "any")
            || season.is_some_and(|s| s < 0 || media.media_type != MediaType::Tv)
            || !match media.source.as_str() {
                SOURCE_IMDB => crate::catalog::is_imdb_id(&media.id),
                SOURCE_TMDB => media.id.parse::<u64>().is_ok_and(|n| n > 0),
                _ => false,
            }
        {
            return Err(AppError::invalid("invalid monitor, season or quality profile"));
        }
        let details = self.catalog_details(media.media_type, &media.id).await?;
        if details.media != media || season.is_some_and(|n| !details.seasons.iter().any(|s| s.number == n)) {
            return Err(AppError::invalid("catalog title or season does not match"));
        }
        let _guard = self.inner.monitor_lock.lock().await;
        for other in self.monitors().await? {
            if other.media.media_type == media.media_type
                && (other.media == media || details.external_ids.get(&other.media.source) == Some(&other.media.id))
                && other.season == season
            {
                return if other.quality_profile == quality_profile {
                    Ok(other)
                } else {
                    Err(AppError::conflict("Stop the existing monitor before changing quality."))
                };
            }
        }
        let now = self.now();
        let monitor = ReleaseMonitor {
            id: new_id(),
            media,
            season,
            title: details.title,
            quality_profile,
            since: now.date_naive(),
            last_check: None,
            next_check: now,
            summary: "First check queued".into(),
            matched: 0,
            upgrades: false,
            cursor: 0,
        };
        self.store().insert_monitor(monitor.clone()).await?;
        self.inner.monitor_wake.notify_one();
        Ok(monitor)
    }

    pub async fn stop_monitor(&self, id: &str) -> AppResult<()> {
        let _guard = self.inner.monitor_lock.lock().await;
        self.store().delete_monitor(id.to_owned()).await
    }

    pub async fn check_now(&self, id: &str, upgrades: Option<bool>) -> AppResult<ReleaseMonitor> {
        let _guard = self.inner.monitor_lock.lock().await;
        let mut m = self.monitors().await?.into_iter().find(|m| m.id == id).ok_or(AppError::NotFound)?;
        if let Some(enabled) = upgrades {
            if m.quality_profile != "1080p" {
                return Err(AppError::invalid("Only the 1080p profile accepts fallback resolutions"));
            }
            m.upgrades = enabled;
        }
        m.next_check = self.now();
        m.summary = "Check queued".into();
        self.store().update_monitor(m.clone()).await?;
        self.inner.monitor_wake.notify_one();
        Ok(m)
    }

    pub(crate) async fn run_monitors(self, library: Arc<dyn CatalogLibrary>, cancel: CancellationToken) {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                result = self.check_due(library.as_ref()) => {
                    if let Err(error) = result { tracing::warn!(%error, "checking release monitors"); }
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = self.inner.monitor_wake.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(60)) => {},
            }
        }
    }

    pub(crate) async fn check_due(&self, library: &dyn CatalogLibrary) -> AppResult<()> {
        for mut m in self.monitors().await? {
            if m.next_check > self.now() {
                continue;
            }
            let (summary, minutes) = match self.scan(&mut m, library).await {
                Ok(summary) => (summary, 30),
                Err(AppError::Cancelled) => continue,
                Err(AppError::VpnClosed(_)) => ("Waiting for VPN".into(), 5),
                Err(AppError::NotConfigured) => ("Check catalog and indexer settings".into(), 30),
                Err(AppError::Unreachable(_)) => ("Sources unavailable · retrying soon".into(), 10),
                Err(error) => {
                    tracing::warn!(%error, monitor = %m.id, "release monitor failed");
                    ("Check failed · retrying soon".into(), 10)
                }
            };
            let now = self.now();
            m.summary = summary;
            m.last_check = Some(now);
            m.next_check = now + chrono::Duration::minutes(minutes);
            // UPDATE only: a stop during an in-flight lookup cannot resurrect this row.
            let _guard = self.inner.monitor_lock.lock().await;
            if let Some(current) = self.monitors().await?.into_iter().find(|other| other.id == m.id) {
                if current.upgrades != m.upgrades {
                    m.upgrades = current.upgrades;
                    m.next_check = now;
                }
                self.store().update_monitor(m).await?;
            }
        }
        Ok(())
    }

    async fn scan(&self, m: &mut ReleaseMonitor, library: &dyn CatalogLibrary) -> AppResult<String> {
        let details = self.catalog_details(m.media.media_type, &m.media.id).await?;
        if details.media != m.media {
            return Err(AppError::invalid("Catalog identity changed"));
        }
        let today = self.now().date_naive();
        let mut scopes = Vec::new();
        let mut owned = std::collections::HashSet::new();
        if m.media.media_type == MediaType::Movie {
            if library.checked_availability(json!(&details)).await?["inLibrary"] == true {
                owned.insert(RequestScope::movie());
            } else {
                scopes.push(RequestScope::movie());
            }
        } else {
            // Include the season already airing when Follow was pressed, and
            // all later seasons. A specific season also fills earlier gaps.
            let boundary = details
                .seasons
                .iter()
                .filter(|s| s.number > 0 && date(&s.air_date).is_some_and(|d| d < m.since))
                .map(|s| s.number)
                .max()
                .unwrap_or(1);
            for s in &details.seasons {
                if m.season.map_or(s.number < boundary, |n| s.number != n)
                    || date(&s.air_date).is_some_and(|d| d > today)
                {
                    continue;
                }
                let season = self.catalog_season(&m.media.id, s.number).await?;
                if season.media != m.media || season.number != s.number {
                    return Err(AppError::invalid("Season identity changed"));
                }
                let season: CatalogSeasonDetails =
                    serde_json::from_value(library.checked_availability(json!(season)).await?)?;
                for ep in season.episodes {
                    if ep.in_library && ep.request_id.is_empty() {
                        owned.insert(RequestScope::episode(s.number, ep.number));
                    }
                    if ep.in_library || !ep.request_id.is_empty() || ep.number < 1 {
                        continue;
                    }
                    if date(&ep.air_date).is_some_and(|d| d <= today && (m.season.is_some() || d >= m.since)) {
                        scopes.push(RequestScope::episode(s.number, ep.number));
                    }
                }
            }
        }

        let covered =
            self.store().monitor_coverage(m.media.clone(), details.external_ids.clone(), m.id.clone()).await?;
        scopes.retain(|scope| {
            !covered.contains(scope) && !scope.season.is_some_and(|s| covered.contains(&RequestScope::season(s)))
        });
        // Upgrade only a lower quality copy this monitor imported itself. A separate
        // idempotency key and a strict profile keep retries from taking a fallback.
        if m.upgrades {
            for scope in self.store().upgrade_candidates(m.id.clone()).await? {
                if owned.contains(&scope) {
                    scopes.push(scope);
                }
            }
        }
        if scopes.is_empty() {
            return Ok("Up to date".into());
        }
        let start = m.cursor % scopes.len();
        scopes.rotate_left(start);
        let mut added = 0;
        for scope in scopes.iter().take(BATCH) {
            if !self.monitors().await?.iter().any(|other| other.id == m.id) {
                return Err(AppError::Cancelled);
            }
            let upgrade = owned.contains(scope);
            let mut key = format!("monitor:{}:{}:{}", m.id, scope.season.unwrap_or(-1), scope.episode.unwrap_or(-1));
            if upgrade {
                key.push_str(":upgrade");
            }
            let cmd = CreateRequestCommand {
                media: m.media.clone(),
                title: details.title.clone(),
                scope: *scope,
                external_ids: details.external_ids.clone(),
                quality_profile: if upgrade { "1080p-only".into() } else { m.quality_profile.clone() },
                requested_by: ACTOR.into(),
                auto_download: Some(false),
                idempotency_key: key,
                correlation_id: m.id.clone(),
            };
            let mut result = self.preview_with_details(cmd.clone(), Some(&details)).await?;
            if upgrade {
                result.items.retain(|candidate| candidate.parsed.resolution == "1080p");
            }
            // A monitor keeps looking, so it waits for the requested quality. Only a
            // request someone made takes a fallback.
            result.items.retain(|candidate| autopick::fallback_level(candidate) == 0);
            m.cursor = (m.cursor + 1) % scopes.len();
            if autopick::auto_pick(&result.items, &autopick::BALANCED).is_none() {
                if !result.indexers.is_empty() && result.indexers.iter().all(|i| !i.error.is_empty()) {
                    return Err(AppError::Unreachable("No sources answered".into()));
                }
                continue;
            }
            // Do not hold this lock across the network. A stop during the
            // search takes precedence, and never cancels existing downloads.
            let _guard = self.inner.monitor_lock.lock().await;
            if !self.monitors().await?.iter().any(|other| other.id == m.id && (!upgrade || other.upgrades)) {
                return Err(AppError::Cancelled);
            }
            let key = cmd.idempotency_key.clone();
            let request = self.create_request(cmd).await?;
            if request.idempotency_key != key || request.status != RequestStatus::Requested {
                continue;
            }
            let request = self
                .transition_request(request, RequestStatus::Searching, "request.searching", ACTOR, &m.id, "")
                .await?;
            let saved = self.record_search(&request, result, ACTOR, &m.id).await?;
            if self.download_settings().await?.release_picker == ReleasePicker::Auto
                && let Some(best) = autopick::auto_pick(&saved.items, &autopick::BALANCED)
            {
                self.select_release(&request.id, &best.candidate.id, ACTOR, &m.id, true).await?;
            }
            m.matched += 1;
            added += 1;
        }
        if added > 0 {
            Ok(format!("Added {added} to Activity"))
        } else {
            Ok(format!("Waiting for a match · {} pending", scopes.len()))
        }
    }
}

fn date(value: &str) -> Option<NaiveDate> {
    value.parse().ok()
}
