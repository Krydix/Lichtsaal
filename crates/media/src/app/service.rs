//! Service construction, catalog browsing and the request lifecycle.

use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};

use super::{ports::*, types::*};
use crate::{
    error::{AppError, AppResult},
    events::{Bus, Event},
    store::Store,
};

/// Stores who picks releases: empty for the automatic picker, `manual` for the person.
const RELEASE_PICKER_SETTING: &str = "release_picker";

pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// 32 lower-case hex characters, like the Go backend's random ids.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Clone)]
pub struct Service {
    pub(super) inner: Arc<Inner>,
}

pub(super) struct Inner {
    pub(super) store: Store,
    pub(super) catalog: Option<Arc<dyn Catalog>>,
    pub(super) searcher: Option<Arc<dyn ReleaseSearcher>>,
    pub(super) bus: Bus,
    pub(super) clock: Clock,
    pub(super) monitor_lock: tokio::sync::Mutex<()>,
    pub(super) monitor_wake: tokio::sync::Notify,
}

impl Service {
    pub fn new(
        store: Store,
        catalog: Option<Arc<dyn Catalog>>,
        searcher: Option<Arc<dyn ReleaseSearcher>>,
        bus: Bus,
    ) -> Self {
        Self { inner: Arc::new(Inner { store, catalog, searcher, bus, clock: system_clock(), monitor_lock: Default::default(), monitor_wake: Default::default() }) }
    }

    pub fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub(super) fn now(&self) -> DateTime<Utc> {
        (self.inner.clock)()
    }

    pub(super) fn publish(&self, event: Option<Event>) {
        if let Some(event) = event {
            self.inner.bus.publish(event);
        }
    }

    fn catalog(&self) -> AppResult<&Arc<dyn Catalog>> {
        self.inner.catalog.as_ref().ok_or(AppError::NotConfigured)
    }

    pub async fn search_catalog(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        let catalog = self.catalog()?;
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if (1..=100).contains(&limit) { limit } else { 24 };
        let items = catalog.search(query, media_type, limit).await?;
        self.enrich_catalog_requests(items).await
    }

    pub async fn discover_catalog(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        let catalog = self.catalog()?;
        let limit = if (1..=100).contains(&limit) { limit } else { 24 };
        let items = catalog.discover(media_type, limit).await?;
        self.enrich_catalog_requests(items).await
    }

    pub async fn catalog_details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        let catalog = self.catalog()?;
        let id = id.trim();
        if id.is_empty() {
            return Err(AppError::invalid("catalog id is required"));
        }
        catalog.details(media_type, id).await
    }

    pub async fn catalog_season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        let catalog = self.catalog()?;
        let id = id.trim();
        if id.is_empty() {
            return Err(AppError::invalid("catalog id is required"));
        }
        if season < 0 {
            return Err(AppError::invalid("season must be non-negative"));
        }
        let mut details = catalog.season(id, season).await?;
        let requests = self.inner.store.list_active_requests().await?;
        let mut episode_requests: HashMap<i32, String> = HashMap::new();
        let mut season_request = String::new();
        // Newest first: keep the first match per episode.
        for request in &requests {
            let same_show = request.media.id == id || request.external_ids.values().any(|value| value == id);
            if request.media.media_type != MediaType::Tv || !same_show || request.scope.season != Some(season) {
                continue;
            }
            match (request.scope.kind, request.scope.episode) {
                (ScopeKind::Season, _) if season_request.is_empty() => season_request = request.id.clone(),
                (ScopeKind::Episode, Some(episode)) => {
                    episode_requests.entry(episode).or_insert_with(|| request.id.clone());
                }
                _ => {}
            }
        }
        for episode in &mut details.episodes {
            episode.request_id = episode_requests.get(&episode.number).cloned().unwrap_or_else(|| season_request.clone());
        }
        Ok(details)
    }

    async fn enrich_catalog_requests(&self, mut items: Vec<CatalogResult>) -> AppResult<Vec<CatalogResult>> {
        if items.is_empty() {
            return Ok(items);
        }
        let requests = self.inner.store.list_active_requests().await?;
        let mut active: HashMap<MediaRef, String> = HashMap::new();
        for request in &requests {
            active.entry(request.media.clone()).or_insert_with(|| request.id.clone());
            // A request made through one catalog is still recognised when the
            // other catalog is active, as long as the ids are known.
            for (namespace, value) in &request.external_ids {
                active
                    .entry(MediaRef::new(namespace, request.media.media_type, value))
                    .or_insert_with(|| request.id.clone());
            }
        }
        for item in &mut items {
            item.request_id = active.get(&item.media).cloned().unwrap_or_default();
        }
        Ok(items)
    }

    pub async fn create_request(&self, mut command: CreateRequestCommand) -> AppResult<MediaRequest> {
        command.validate()?;
        command.media.source = command.media.source.trim().to_lowercase();
        command.media.id = command.media.id.trim().to_string();

        let mut external_ids = ExternalIds::new();
        for (namespace, value) in &command.external_ids {
            let (namespace, value) = (namespace.trim().to_lowercase(), value.trim());
            if !namespace.is_empty() && !value.is_empty() {
                external_ids.insert(namespace, value.to_string());
            }
        }
        external_ids.insert(command.media.source.clone(), command.media.id.clone());

        let now = self.now();
        let request = MediaRequest {
            id: new_id(),
            media: command.media,
            external_ids,
            title: command.title.trim().to_string(),
            scope: command.scope,
            quality_profile: command.quality_profile.trim().to_string(),
            status: RequestStatus::Requested,
            requested_by: command.requested_by.trim().to_string(),
            idempotency_key: command.idempotency_key.trim().to_string(),
            correlation_id: command.correlation_id.trim().to_string(),
            selected_release_id: String::new(),
            error: String::new(),
            created_at: now,
            updated_at: now,
        };
        let event = Event::new(
            new_id(),
            "request.created",
            &request.id,
            &request.correlation_id,
            &request.requested_by,
            now,
            &request,
        )?;
        let (stored, stored_event) = self.inner.store.create_request(request.clone(), event).await?;
        if stored.id != request.id
            && !stored.idempotency_key.is_empty()
            && stored.idempotency_key == request.idempotency_key
            && !same_request_intent(&stored, &request)
        {
            return Err(AppError::conflict("idempotency key was already used for another request"));
        }
        self.publish(stored_event);
        let automatic = match command.auto_download {
            Some(automatic) => automatic,
            // A whole show has no single release; it is requested season by season.
            None => stored.scope.kind != ScopeKind::Show && self.download_settings().await?.release_picker == ReleasePicker::Auto,
        };
        if automatic && stored.status == RequestStatus::Requested {
            self.download_automatically(&stored.id).await?;
        }
        Ok(stored)
    }

    pub async fn download_settings(&self) -> AppResult<DownloadSettings> {
        let stored = self.inner.store.setting(RELEASE_PICKER_SETTING.to_string()).await?;
        let release_picker = if stored.trim() == "manual" { ReleasePicker::Manual } else { ReleasePicker::Auto };
        Ok(DownloadSettings { release_picker })
    }

    pub async fn set_download_settings(&self, settings: DownloadSettings) -> AppResult<DownloadSettings> {
        let value = match settings.release_picker {
            ReleasePicker::Auto => "",
            ReleasePicker::Manual => "manual",
        };
        self.inner.store.set_setting(RELEASE_PICKER_SETTING.to_string(), value.to_string()).await?;
        self.download_settings().await
    }

    /// Queues the search for a release and its download. The job survives
    /// restarts and waits while the VPN is down.
    pub async fn download_automatically(&self, request_id: &str) -> AppResult<Job> {
        let request = self.get_request(request_id).await?;
        if request.scope.kind == ScopeKind::Show {
            return Err(AppError::invalid("automatic downloads need a film, a season or an episode"));
        }
        let now = self.now();
        let job = Job {
            id: new_id(),
            job_type: JOB_TYPE_AUTO_SELECT.to_string(),
            aggregate_id: request.id.clone(),
            dedup_key: format!("auto-select:{}", request.id),
            payload: Some(serde_json::value::to_raw_value(&serde_json::json!({ "requestId": request.id }))?),
            status: JobStatus::Pending,
            priority: 50,
            attempts: 0,
            max_attempts: 4,
            available_at: now,
            lease_owner: String::new(),
            lease_expires_at: None,
            last_error: String::new(),
            created_at: now,
            started_at: None,
            finished_at: None,
            updated_at: now,
        };
        self.inner.store.enqueue_job(job).await
    }

    /// Queues the automatic search and download for every film, season or
    /// episode still waiting for a release, when releases are picked
    /// automatically. Picks up requests made before automatic downloads, or
    /// by someone who meant to choose. Requests that already had a job keep it.
    pub async fn resume_automatic_downloads(&self) -> AppResult<usize> {
        if self.download_settings().await?.release_picker != ReleasePicker::Auto {
            return Ok(0);
        }
        let mut queued = 0;
        for request in self.inner.store.list_requests(500).await? {
            if request.scope.kind != ScopeKind::Show
                && matches!(request.status, RequestStatus::Requested | RequestStatus::Searching)
            {
                self.download_automatically(&request.id).await?;
                queued += 1;
            }
        }
        Ok(queued)
    }

    /// Puts a failed request back to work, without losing what is on disk: a
    /// complete download is imported again, anything else searches again.
    /// Data of the old release stays and is reused when the same one is taken.
    pub async fn retry_request(&self, id: &str, actor_id: &str) -> AppResult<MediaRequest> {
        let mut request = self.get_request(id).await?;
        if request.status != RequestStatus::Failed {
            return Err(AppError::conflict("only a failed request can be tried again"));
        }
        let store = &self.inner.store;
        let complete = match store.get_download_for_request(request.id.clone()).await {
            Ok(download) => matches!(download.state, DownloadState::Completed | DownloadState::SeedStopped),
            Err(AppError::NotFound) => false,
            Err(error) => return Err(error),
        };
        let imported = store.list_media_imports(request.id.clone(), 1).await?.first().is_some_and(|import| import.state == ImportState::Completed);
        let resume = match (complete, imported) {
            (true, true) => RetryFrom::LibraryScan,
            (true, false) => RetryFrom::Import,
            _ => RetryFrom::Search,
        };
        request.status = match resume {
            RetryFrom::LibraryScan => RequestStatus::KodiScanning,
            RetryFrom::Import => RequestStatus::Verifying,
            RetryFrom::Search => {
                request.selected_release_id.clear();
                RequestStatus::Requested
            }
        };
        request.error.clear();
        request.updated_at = self.now();
        let event = Event::new(new_id(), "request.retried", &request.id, "", actor_id, request.updated_at, &request)?;
        let stored = store.retry_request(request.clone(), resume, event).await?;
        self.publish(Some(stored));
        if resume == RetryFrom::Search && self.download_settings().await?.release_picker == ReleasePicker::Auto {
            self.download_automatically(&request.id).await?;
        }
        Ok(request)
    }

    /// Gives up on a request that never got a release, with the reason shown in Activity.
    pub async fn fail_request_search(&self, request_id: &str, actor_id: &str, reason: &str) -> AppResult<MediaRequest> {
        let request = self.get_request(request_id).await?;
        if !matches!(request.status, RequestStatus::Requested | RequestStatus::Searching) {
            return Ok(request);
        }
        self.transition_request(request, RequestStatus::Failed, "request.failed", actor_id, "", reason.trim()).await
    }

    pub async fn get_request(&self, id: &str) -> AppResult<MediaRequest> {
        self.inner.store.get_request(id.trim().to_string()).await
    }

    pub async fn cancel_request(&self, id: &str, actor_id: &str, correlation_id: &str) -> AppResult<MediaRequest> {
        let mut request = self.get_request(id).await?;
        if request.status == RequestStatus::Cancelled {
            return Ok(request);
        }
        if !request.status.can_transition_to(RequestStatus::Cancelled) {
            return Err(AppError::Conflict(format!("request in {:?} state cannot be cancelled", request.status.as_str())));
        }
        let previous = request.status;
        request.status = RequestStatus::Cancelled;
        request.updated_at = self.now();
        request.error.clear();
        let event =
            Event::new(new_id(), "request.cancelled", &request.id, correlation_id, actor_id, request.updated_at, &request)?;
        let stored = self.inner.store.update_request(request.clone(), previous, event).await?;
        self.publish(Some(stored));
        Ok(request)
    }

    pub async fn list_requests(&self, limit: i64) -> AppResult<Vec<MediaRequest>> {
        let limit = if (1..=500).contains(&limit) { limit } else { 100 };
        self.inner.store.list_requests(limit).await
    }

    pub async fn list_events(&self, after: i64, limit: i64) -> AppResult<Vec<Event>> {
        let limit = if (1..=1000).contains(&limit) { limit } else { 250 };
        self.inner.store.list_events(after, limit).await
    }

    pub async fn mark_request_awaiting_vpn(&self, request_id: &str, reason: &str) -> AppResult<MediaRequest> {
        let request = self.get_request(request_id).await?;
        if request.status == RequestStatus::AwaitingVpn && request.error == reason {
            return Ok(request);
        }
        self.transition_request(request, RequestStatus::AwaitingVpn, "request.awaiting_vpn", "system:job-runner", "", reason)
            .await
    }

    pub async fn wake_acquisition_jobs(&self) -> AppResult<()> {
        self.inner.store.wake_jobs(JOB_TYPE_ACQUIRE_RELEASE.to_string(), self.now()).await?;
        self.inner.store.wake_jobs(JOB_TYPE_AUTO_SELECT.to_string(), self.now()).await
    }

    /// Validates the transition, persists it with its event and publishes it.
    pub(super) async fn transition_request(
        &self,
        mut request: MediaRequest,
        next: RequestStatus,
        event_type: &str,
        actor_id: &str,
        correlation_id: &str,
        reason: &str,
    ) -> AppResult<MediaRequest> {
        if !request.status.can_transition_to(next) {
            return Err(AppError::Conflict(format!(
                "request in {:?} state cannot transition to {:?}",
                request.status.as_str(),
                next.as_str()
            )));
        }
        let previous = request.status;
        request.status = next;
        request.error = reason.to_string();
        request.updated_at = self.now();
        let event = Event::new(new_id(), event_type, &request.id, correlation_id, actor_id, request.updated_at, &request)?;
        let stored = self.inner.store.update_request(request.clone(), previous, event).await?;
        self.publish(Some(stored));
        Ok(request)
    }
}

fn same_request_intent(left: &MediaRequest, right: &MediaRequest) -> bool {
    left.media == right.media
        && left.scope == right.scope
        && left.title == right.title
        && left.quality_profile == right.quality_profile
        && left.requested_by == right.requested_by
}

#[cfg(test)]
impl Service {
    /// Replaces the clock; only valid before the service is shared.
    #[allow(dead_code)]
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        Arc::get_mut(&mut self.inner).expect("service is not shared yet").clock = clock;
        self
    }
}
