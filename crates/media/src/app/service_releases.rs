//! Indexer settings, release search, release selection and jobs.

use serde_json::json;

use super::{service::*, types::*};
use crate::{
    error::{AppError, AppResult},
    events::Event,
};

/// How many releases are tried for one request before it fails.
const MAX_AUTOMATIC_RELEASES: usize = 3;
const BUILTIN_READ_ONLY: &str = "built-in indexers can only be enabled or disabled";

pub(crate) fn redact_secret(message: &str, secret: &str) -> String {
    if secret.trim().is_empty() { message.to_string() } else { message.replace(secret, "[redacted]") }
}

impl Service {
    fn searcher(&self) -> AppResult<&std::sync::Arc<dyn super::ReleaseSearcher>> {
        self.inner.searcher.as_ref().ok_or(AppError::NotConfigured)
    }

    /// New sources require opt-in. Preserve existing choices on upgrade.
    pub async fn seed_builtin_indexers(&self) -> AppResult<()> {
        let Some(searcher) = self.inner.searcher.as_ref() else {
            return Ok(());
        };
        let now = self.now();
        for builtin in searcher.builtin_indexers() {
            self.inner
                .store
                .seed_builtin_indexer(IndexerConfiguration {
                    id: format!("{BUILTIN_INDEXER_ID_PREFIX}{}", builtin.id),
                    name: builtin.display_name,
                    indexer_type: INDEXER_TYPE_BUILTIN.to_string(),
                    base_url: String::new(),
                    api_key: String::new(),
                    has_api_key: false,
                    enabled: false,
                    created_at: now,
                    updated_at: now,
                })
                .await?;
        }
        Ok(())
    }

    pub async fn create_indexer(&self, command: SaveIndexerCommand) -> AppResult<IndexerConfiguration> {
        command.validate()?;
        let now = self.now();
        let api_key = command.api_key.trim().to_string();
        let configuration = IndexerConfiguration {
            id: new_id(),
            name: command.name.trim().to_string(),
            indexer_type: command.indexer_type.trim().to_string(),
            base_url: command.base_url.trim().to_string(),
            has_api_key: !api_key.is_empty(),
            api_key,
            enabled: command.enabled,
            created_at: now,
            updated_at: now,
        };
        self.searcher()?.validate_indexer(&configuration)?;
        self.inner.store.create_indexer(configuration).await
    }

    pub async fn update_indexer(&self, id: &str, command: SaveIndexerCommand) -> AppResult<IndexerConfiguration> {
        command.validate()?;
        let mut existing = self.inner.store.get_indexer(id.trim().to_string()).await?;
        if existing.is_builtin() {
            return Err(AppError::conflict(BUILTIN_READ_ONLY));
        }
        existing.name = command.name.trim().to_string();
        existing.indexer_type = command.indexer_type.trim().to_string();
        existing.base_url = command.base_url.trim().to_string();
        if command.clear_api_key {
            existing.api_key.clear();
        } else if !command.api_key.trim().is_empty() {
            existing.api_key = command.api_key.trim().to_string();
        }
        existing.has_api_key = !existing.api_key.is_empty();
        existing.enabled = command.enabled;
        existing.updated_at = self.now();
        self.searcher()?.validate_indexer(&existing)?;
        self.inner.store.update_indexer(existing).await
    }

    pub async fn list_indexers(&self) -> AppResult<Vec<IndexerConfiguration>> {
        self.inner.store.list_indexers().await
    }

    pub async fn list_builtin_indexers(&self) -> AppResult<Vec<IndexerConfiguration>> {
        Ok(self.inner.store.list_indexers().await?.into_iter().filter(IndexerConfiguration::is_builtin).collect())
    }

    /// Enables or disables one built-in provider, addressed by its provider
    /// id (`apibay`) or its configuration id (`builtin-apibay`).
    pub async fn set_builtin_indexer_enabled(&self, builtin_id: &str, enabled: bool) -> AppResult<IndexerConfiguration> {
        let mut existing = self.inner.store.get_indexer(builtin_configuration_id(builtin_id)).await?;
        if !existing.is_builtin() {
            return Err(AppError::NotFound);
        }
        existing.enabled = enabled;
        existing.updated_at = self.now();
        self.inner.store.update_indexer(existing).await
    }

    pub async fn test_builtin_indexer(&self, builtin_id: &str) -> AppResult<IndexerHealth> {
        self.test_indexer(&builtin_configuration_id(builtin_id)).await
    }

    pub async fn delete_indexer(&self, id: &str) -> AppResult<()> {
        let existing = self.inner.store.get_indexer(id.trim().to_string()).await?;
        if existing.is_builtin() {
            return Err(AppError::conflict(BUILTIN_READ_ONLY));
        }
        self.inner.store.delete_indexer(existing.id).await
    }

    pub async fn test_indexer(&self, id: &str) -> AppResult<IndexerHealth> {
        let configuration = self.inner.store.get_indexer(id.trim().to_string()).await?;
        let searcher = self.searcher()?;
        let mut health =
            IndexerHealth { id: configuration.id.clone(), healthy: false, error: String::new(), checked_at: self.now() };
        match searcher.test_indexer(&configuration).await {
            Ok(()) => health.healthy = true,
            Err(error) => health.error = redact_secret(&error.to_string(), &configuration.api_key),
        }
        Ok(health)
    }

    pub async fn search_request_releases(
        &self,
        request_id: &str,
        actor_id: &str,
        correlation_id: &str,
    ) -> AppResult<ReleaseSearchResult> {
        let mut request = self.get_request(request_id).await?;
        if request.status != RequestStatus::Requested && request.status != RequestStatus::Searching {
            return Err(AppError::Conflict(format!(
                "releases cannot be searched for a {:?} request",
                request.status.as_str()
            )));
        }
        if request.scope.kind == ScopeKind::Show {
            return Err(AppError::invalid("manual release search requires a movie, season, or episode request"));
        }
        let enabled: Vec<IndexerConfiguration> =
            self.inner.store.list_indexers().await?.into_iter().filter(|configuration| configuration.enabled).collect();
        let Some(searcher) = self.inner.searcher.as_ref().filter(|_| !enabled.is_empty()) else {
            return Err(AppError::NotConfigured);
        };
        // Indexer traffic may only leave through the VPN. Refuse before the
        // request changes state so the user can simply retry later.
        searcher.ensure_available()?;

        if request.status == RequestStatus::Requested {
            request = self
                .transition_request(request, RequestStatus::Searching, "request.searching", actor_id, correlation_id, "")
                .await?;
        }
        let mut year = 0;
        if let Some(catalog) = self.inner.catalog.as_ref()
            && let Ok(details) = catalog.details(request.media.media_type, &request.media.id).await
        {
            year = details.year;
            // Remember every id the catalog knows so indexer queries and
            // library folder names can use them.
            if details.external_ids.keys().any(|namespace| !request.external_ids.contains_key(namespace))
                && let Ok(merged) =
                    self.inner.store.merge_request_external_ids(request.id.clone(), details.external_ids).await
            {
                request.external_ids = merged.external_ids;
            }
        }
        let result = searcher.search(&enabled, &ReleaseSearchQuery { request: request.clone(), year }).await?;
        self.record_search(&request, result, actor_id, correlation_id).await
    }

    pub(super) async fn record_search(
        &self, request: &MediaRequest, mut result: ReleaseSearchResult, actor_id: &str, correlation_id: &str,
    ) -> AppResult<ReleaseSearchResult> {
        result.id = new_id();
        result.request_id = request.id.clone();
        result.created_at = self.now();
        for item in &mut result.items {
            item.id = new_id();
            item.search_id = result.id.clone();
            item.request_id = request.id.clone();
            item.created_at = result.created_at;
        }
        let event = Event::new(
            new_id(),
            "release.search.completed",
            &request.id,
            correlation_id,
            actor_id,
            result.created_at,
            &json!({
                "searchId": result.id, "requestId": result.request_id,
                "candidateCount": result.items.len(), "indexers": result.indexers,
            }),
        )?;
        let stored = self.inner.store.save_release_search(result.clone(), event).await?;
        self.publish(Some(stored));
        Ok(result)
    }

    /// Searches releases for a title without requesting it: nothing is
    /// stored and nothing downloads. Only releases that could be downloaded
    /// are returned. `pickbench` records these to tune the automatic picker.
    pub async fn preview_release_search(&self, command: CreateRequestCommand) -> AppResult<ReleaseSearchResult> {
        self.preview_with_details(command, None).await
    }

    pub(super) async fn preview_with_details(
        &self, mut command: CreateRequestCommand, known: Option<&CatalogDetails>,
    ) -> AppResult<ReleaseSearchResult> {
        command.validate()?;
        if command.scope.kind == ScopeKind::Show {
            return Err(AppError::invalid("release search requires a movie, season, or episode"));
        }
        let enabled: Vec<IndexerConfiguration> =
            self.inner.store.list_indexers().await?.into_iter().filter(|configuration| configuration.enabled).collect();
        let Some(searcher) = self.inner.searcher.as_ref().filter(|_| !enabled.is_empty()) else {
            return Err(AppError::NotConfigured);
        };
        searcher.ensure_available()?;
        command.media.source = command.media.source.trim().to_lowercase();
        let mut request = MediaRequest {
            media: command.media.clone(),
            title: command.title.trim().to_string(),
            scope: command.scope,
            quality_profile: command.quality_profile.trim().to_string(),
            external_ids: command.external_ids.clone(),
            id: String::new(),
            status: RequestStatus::Searching,
            requested_by: command.requested_by.trim().to_string(),
            idempotency_key: String::new(),
            correlation_id: String::new(),
            selected_release_id: String::new(),
            error: String::new(),
            created_at: self.now(),
            updated_at: self.now(),
        };
        let mut year = 0;
        if let Some(details) = known {
            // Monitor queries already carry the catalog ids for this batch.
            year = details.year;
        } else if let Some(catalog) = self.inner.catalog.as_ref()
            && let Ok(details) = catalog.details(request.media.media_type, &request.media.id).await
        {
            year = details.year;
            for (namespace, value) in details.external_ids {
                request.external_ids.entry(namespace).or_insert(value);
            }
        }
        let mut result = searcher.search(&enabled, &ReleaseSearchQuery { request, year }).await?;
        result.items.retain(|item| !item.download_url.trim().is_empty());
        result.id = new_id();
        result.created_at = self.now();
        for item in &mut result.items {
            item.id = new_id();
            item.search_id = result.id.clone();
            item.created_at = result.created_at;
        }
        Ok(result)
    }

    pub async fn latest_request_release_search(&self, request_id: &str) -> AppResult<ReleaseSearchResult> {
        let request = self.get_request(request_id).await?;
        self.inner.store.latest_release_search(request.id).await
    }

    pub async fn select_release_candidate(
        &self,
        request_id: &str,
        candidate_id: &str,
        actor_id: &str,
        correlation_id: &str,
    ) -> AppResult<ReleaseSelection> {
        self.select_release(request_id, candidate_id, actor_id, correlation_id, false).await
    }

    /// The job that starts a release. `automatic` remembers that nobody chose
    /// it, so that another one may take its place when it does not work.
    fn acquisition_job(&self, request_id: &str, candidate_id: &str, automatic: bool) -> AppResult<Job> {
        let now = self.now();
        Ok(Job {
            id: new_id(),
            job_type: JOB_TYPE_ACQUIRE_RELEASE.to_string(),
            aggregate_id: request_id.to_string(),
            dedup_key: format!("acquire:{request_id}:{candidate_id}"),
            payload: Some(serde_json::value::to_raw_value(&json!({
                "requestId": request_id, "candidateId": candidate_id, "automatic": automatic,
            }))?),
            status: JobStatus::Pending,
            priority: 100,
            attempts: 0,
            max_attempts: 5,
            available_at: now,
            lease_owner: String::new(),
            lease_expires_at: None,
            last_error: String::new(),
            created_at: now,
            started_at: None,
            finished_at: None,
            updated_at: now,
        })
    }

    /// Replaces a release that turned out not to work with the next best one
    /// of the same search. Only when nobody chose the release, and only a few
    /// times. Returns whether another one was started; the old download is
    /// forgotten then.
    pub async fn start_next_release(&self, request_id: &str, reason: &str) -> AppResult<bool> {
        let mut request = self.get_request(request_id).await?;
        if !matches!(
            request.status,
            RequestStatus::ReleaseSelected | RequestStatus::AwaitingVpn | RequestStatus::FetchingMetadata | RequestStatus::Downloading
        ) {
            return Ok(false);
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Payload {
            candidate_id: String,
            #[serde(default)]
            automatic: bool,
        }
        let jobs = self.inner.store.list_jobs(request.id.clone(), 100).await?;
        let tried: Vec<Payload> = jobs
            .iter()
            .filter(|job| job.job_type == JOB_TYPE_ACQUIRE_RELEASE)
            .filter_map(|job| serde_json::from_str(job.payload.as_ref()?.get()).ok())
            .collect();
        let automatic = tried.iter().any(|job| job.automatic && job.candidate_id == request.selected_release_id);
        if !automatic || tried.len() >= MAX_AUTOMATIC_RELEASES {
            return Ok(false);
        }
        let mut search = match self.inner.store.latest_release_search(request.id.clone()).await {
            Ok(search) => search,
            Err(AppError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        let same = |left: &ReleaseCandidate, right: &ReleaseCandidate| !left.info_hash.is_empty() && left.info_hash.eq_ignore_ascii_case(&right.info_hash);
        let used: Vec<ReleaseCandidate> = search.items.iter().filter(|item| tried.iter().any(|job| job.candidate_id == item.id)).cloned().collect();
        search.items.retain(|item| !used.iter().any(|old| old.id == item.id || same(old, item)));
        let Some(next) = super::autopick::auto_pick(&search.items, super::autopick::policy_for(false)).map(|pick| pick.candidate.clone()) else {
            return Ok(false);
        };
        tracing::info!(request = %request.id, release = %next.title, %reason, "trying the next release");
        let job = self.acquisition_job(&request.id, &next.id, true)?;
        let previous = request.status;
        request.status = RequestStatus::ReleaseSelected;
        request.selected_release_id = next.id.clone();
        request.error.clear();
        request.updated_at = job.created_at;
        let event = Event::new(
            new_id(),
            "release.replaced",
            &request.id,
            "",
            "system:torrent-engine",
            request.updated_at,
            &json!({ "requestId": request.id, "candidateId": next.id, "jobId": job.id, "title": next.title, "reason": reason }),
        )?;
        let stored = self.inner.store.replace_release(request, previous, job, event).await?;
        self.publish(Some(stored));
        Ok(true)
    }

    pub(super) async fn select_release(
        &self,
        request_id: &str,
        candidate_id: &str,
        actor_id: &str,
        correlation_id: &str,
        automatic: bool,
    ) -> AppResult<ReleaseSelection> {
        let (request_id, candidate_id) = (request_id.trim(), candidate_id.trim());
        if request_id.is_empty() || candidate_id.is_empty() {
            return Err(AppError::invalid("request and release candidate IDs are required"));
        }
        let mut request = self.get_request(request_id).await?;
        let candidate = self.inner.store.get_release_candidate(candidate_id.to_string()).await?;
        if candidate.request_id != request.id {
            return Err(AppError::NotFound);
        }
        if !candidate.decision.accepted {
            return Err(AppError::conflict("rejected release candidates cannot be selected"));
        }
        let dedup_key = format!("acquire:{}:{}", request.id, candidate.id);
        if request.selected_release_id == candidate.id {
            let jobs = self.inner.store.list_jobs(request.id.clone(), 100).await?;
            if let Some(job) = jobs.into_iter().find(|job| job.dedup_key == dedup_key) {
                return Ok(ReleaseSelection { request, candidate, job });
            }
        }
        if request.status != RequestStatus::Searching {
            return Err(AppError::Conflict(format!(
                "a release cannot be selected for a {:?} request",
                request.status.as_str()
            )));
        }
        let job = self.acquisition_job(&request.id, &candidate.id, automatic)?;
        let now = job.created_at;
        request.status = RequestStatus::ReleaseSelected;
        request.selected_release_id = candidate.id.clone();
        request.error.clear();
        request.updated_at = now;
        let event = Event::new(
            new_id(),
            "release.selected",
            &request.id,
            correlation_id,
            actor_id,
            now,
            &json!({
                "requestId": request.id, "candidateId": candidate.id, "jobId": job.id,
                "title": candidate.title, "score": candidate.decision.score,
            }),
        )?;
        let (stored_job, stored_event) = self.inner.store.select_release_and_enqueue(request.clone(), job, event).await?;
        if stored_event.is_some() {
            self.publish(stored_event);
        } else {
            request = self.get_request(&request.id).await?;
        }
        Ok(ReleaseSelection { request, candidate, job: stored_job })
    }

    /// Finds releases for a request and starts the best one, without anyone
    /// choosing: the best balance of quality and seeders (see `autopick`). With `streaming` the film is about to be
    /// watched while it downloads, so a well-shared release matters more.
    /// A request that already has a release is returned as it is.
    pub async fn acquire_best_release(&self, request_id: &str, actor_id: &str, streaming: bool) -> AppResult<MediaRequest> {
        let request = self.get_request(request_id).await?;
        if !matches!(request.status, RequestStatus::Requested | RequestStatus::Searching) {
            return Ok(request);
        }
        let search = self.search_request_releases(&request.id, actor_id, "").await?;
        let picked = super::autopick::auto_pick(&search.items, super::autopick::policy_for(streaming));
        let Some(best) = picked.as_ref().map(|pick| pick.candidate) else {
            // Sources that did not answer may well have it. Leave the request searching.
            let silent: Vec<&str> = search.indexers.iter().filter(|indexer| !indexer.error.is_empty()).map(|indexer| indexer.indexer_name.as_str()).collect();
            if !silent.is_empty() {
                return Err(AppError::Unreachable(if silent.len() == search.indexers.len() {
                    "The download sources could not be reached".to_string()
                } else {
                    format!("No suitable release yet, and {} could not be reached", silent.join(", "))
                }));
            }
            let reason = self.not_aired_yet(&request).await.unwrap_or_else(|| nothing_suitable(&search.items));
            let request = self.get_request(&request.id).await?;
            self.transition_request(request, RequestStatus::Failed, "request.failed", actor_id, "", &reason).await?;
            return Err(AppError::conflict(reason));
        };
        if let Some(pick) = &picked {
            tracing::info!(request = %request.id, release = %best.title, "picked automatically: {}", pick.reason);
        }
        Ok(self.select_release(&request.id, &best.id, actor_id, "", true).await?.request)
    }

    /// Says so when a season or an episode has not fully aired, which explains
    /// better than anything else why there is no release of it.
    async fn not_aired_yet(&self, request: &MediaRequest) -> Option<String> {
        let season = request.scope.season?;
        let details = self.inner.catalog.as_ref()?.season(&request.media.id, season).await.ok()?;
        airing_reason(&details, request.scope.episode, self.now().date_naive())
    }

    pub async fn list_jobs(&self, request_id: &str, limit: i64) -> AppResult<Vec<Job>> {
        let request_id = request_id.trim();
        if !request_id.is_empty() {
            self.get_request(request_id).await?;
        }
        let limit = if (1..=500).contains(&limit) { limit } else { 100 };
        self.inner.store.list_jobs(request_id.to_string(), limit).await
    }

    pub async fn get_job(&self, id: &str) -> AppResult<Job> {
        self.inner.store.get_job(id.trim().to_string()).await
    }
}

/// Episodes without a date count as not aired only next to one that has a
/// date in the future; catalogs leave dates out of old seasons too.
fn airing_reason(details: &CatalogSeasonDetails, episode: Option<i32>, today: chrono::NaiveDate) -> Option<String> {
    let date = |entry: &CatalogEpisode| entry.air_date.get(..10)?.parse::<chrono::NaiveDate>().ok();
    let long = |date: chrono::NaiveDate| date.format("%-d %B %Y").to_string();
    if let Some(number) = episode {
        let airs = date(details.episodes.iter().find(|entry| entry.number == number)?)?;
        return (airs > today).then(|| format!("Episode {number} airs on {}", long(airs)));
    }
    let next = details.episodes.iter().filter_map(date).filter(|airs| *airs > today).min()?;
    let aired = details.episodes.iter().filter_map(date).filter(|airs| *airs <= today).count();
    Some(if aired == 0 {
        format!("Season {} starts on {}", details.number, long(next))
    } else {
        format!("Season {} is still airing: {aired} of {} episodes are out, next on {}", details.number, details.episodes.len(), long(next))
    })
}

fn builtin_configuration_id(builtin_id: &str) -> String {
    let builtin_id = builtin_id.trim();
    if builtin_id.starts_with(BUILTIN_INDEXER_ID_PREFIX) {
        builtin_id.to_string()
    } else {
        format!("{BUILTIN_INDEXER_ID_PREFIX}{builtin_id}")
    }
}

/// Why none of the releases a search found can be downloaded, with the most
/// common reasons first: "3 releases found, none suitable: 2 of another season, 1 of another title".
fn nothing_suitable(items: &[ReleaseCandidate]) -> String {
    if items.is_empty() {
        return "No releases were found".to_string();
    }
    let mut groups: Vec<(&str, usize)> = Vec::new();
    for item in items {
        let has = |code: &str| item.decision.reasons.iter().any(|reason| reason.kind == REASON_REJECTION && reason.code == code);
        // One reason for each release. A wrong title says more than whatever else is wrong with it.
        let why = [
            ("title_mismatch", "of another title"),
            ("media_kind_mismatch", "not a movie"),
            ("year_mismatch", "from another year"),
            ("several_seasons", "with several seasons in one"),
            ("season_mismatch", "not the complete season"),
            ("episode_mismatch", "of other episodes"),
            ("disallowed_resolution", "in a higher resolution than requested"),
            ("disallowed_source", "of poor quality, such as a cinema recording"),
        ]
        .into_iter()
        .find(|(code, _)| has(code))
        .map_or(if item.decision.accepted { "without a download link" } else { "unsuitable for other reasons" }, |(_, why)| why);
        match groups.iter_mut().find(|(known, _)| *known == why) {
            Some((_, count)) => *count += 1,
            None => groups.push((why, 1)),
        }
    }
    groups.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    if let ([(why, _)], 1) = (groups.as_slice(), items.len()) {
        return format!("1 release found, but it is not suitable: {why}");
    }
    let reasons: Vec<String> = groups.iter().map(|(why, count)| format!("{count} {why}")).collect();
    format!("{} releases found, none suitable: {}", items.len(), reasons.join(", "))
}

/// The release the search ranked first that enough people share: how
/// downloads were picked before [`super::autopick`]. `pickbench` compares
/// against it.
pub fn ranked_release(items: &[ReleaseCandidate], streaming: bool) -> Option<&ReleaseCandidate> {
    let healthy = if streaming { 10 } else { 3 };
    let mut accepted = items.iter().filter(|item| item.decision.accepted && !item.download_url.trim().is_empty());
    let first = accepted.next()?;
    if first.seeders >= healthy {
        return Some(first);
    }
    let rest: Vec<&ReleaseCandidate> = accepted.collect();
    rest.iter().find(|item| item.seeders >= healthy).copied().or_else(|| rest.into_iter().chain([first]).reduce(|best, item| if item.seeders > best.seeders { item } else { best }))
}

/// The release to take when nobody chooses.
pub fn best_release(items: &[ReleaseCandidate], streaming: bool) -> Option<&ReleaseCandidate> {
    super::autopick::auto_pick(items, super::autopick::policy_for(streaming)).map(|pick| pick.candidate)
}

#[cfg(test)]
#[test]
fn the_old_ranked_pick_is_kept_for_comparison() {
    let release = |id: &str, seeders: i32, accepted: bool| ReleaseCandidate {
        id: id.into(),
        seeders,
        download_url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into(),
        decision: ReleaseDecision { accepted, score: 0, reasons: Vec::new() },
        ..ReleaseCandidate::default()
    };
    let pick = |items: &[ReleaseCandidate], streaming| ranked_release(items, streaming).map(|item| item.id.clone());
    let ranked = [release("rejected", 900, false), release("remux", 4, true), release("web", 40, true), release("old", 80, true)];
    assert_eq!(pick(&ranked, false).as_deref(), Some("remux"));
    assert_eq!(pick(&ranked, true).as_deref(), Some("web"));
    assert_eq!(pick(&ranked[..1], false), None);
    assert_eq!(best_release(&ranked[..1], false).map(|item| item.id.as_str()), None);
}

#[cfg(test)]
#[test]
fn a_failed_search_says_what_was_wrong() {
    let rejected = |codes: &[&str]| ReleaseCandidate {
        decision: ReleaseDecision {
            reasons: codes.iter().map(|code| DecisionReason { code: code.to_string(), kind: REASON_REJECTION.into(), ..Default::default() }).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(nothing_suitable(&[]), "No releases were found");
    assert_eq!(nothing_suitable(&[rejected(&["disallowed_resolution"])]), "1 release found, but it is not suitable: in a higher resolution than requested");
    assert_eq!(
        nothing_suitable(&[rejected(&["season_mismatch", "title_mismatch"]), rejected(&["season_mismatch"]), rejected(&["season_mismatch"])]),
        "3 releases found, none suitable: 2 not the complete season, 1 of another title"
    );
    let linkless = ReleaseCandidate { decision: ReleaseDecision { accepted: true, ..Default::default() }, ..Default::default() };
    assert_eq!(nothing_suitable(&[linkless, rejected(&["rejected_term"])]), "2 releases found, none suitable: 1 without a download link, 1 unsuitable for other reasons");
}

#[cfg(test)]
#[test]
fn an_unfinished_season_says_what_has_aired() {
    let season = |dates: &[&str]| CatalogSeasonDetails {
        number: 1,
        episodes: dates.iter().zip(1..).map(|(date, number)| CatalogEpisode { number, air_date: date.to_string(), ..CatalogEpisode::default() }).collect(),
        ..CatalogSeasonDetails::default()
    };
    let today = "2026-03-10".parse().unwrap();
    let airing = season(&["2026-03-03", "2026-03-10", "2026-03-17", ""]);
    assert_eq!(airing_reason(&airing, None, today).as_deref(), Some("Season 1 is still airing: 2 of 4 episodes are out, next on 17 March 2026"));
    assert_eq!(airing_reason(&airing, Some(3), today).as_deref(), Some("Episode 3 airs on 17 March 2026"));
    assert_eq!(airing_reason(&airing, Some(2), today), None);
    assert_eq!(airing_reason(&airing, Some(4), today), None);
    assert_eq!(airing_reason(&season(&["2026-04-01"]), None, today).as_deref(), Some("Season 1 starts on 1 April 2026"));
    assert_eq!(airing_reason(&season(&["2020-01-01", ""]), None, today), None);
}
