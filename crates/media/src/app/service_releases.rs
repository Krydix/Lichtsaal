//! Indexer settings, release search, release selection and jobs.

use serde_json::json;

use super::{service::*, types::*};
use crate::{
    error::{AppError, AppResult},
    events::Event,
};

const BUILTIN_READ_ONLY: &str = "built-in indexers can only be enabled or disabled";

pub(crate) fn redact_secret(message: &str, secret: &str) -> String {
    if secret.trim().is_empty() { message.to_string() } else { message.replace(secret, "[redacted]") }
}

impl Service {
    fn searcher(&self) -> AppResult<&std::sync::Arc<dyn super::ReleaseSearcher>> {
        self.inner.searcher.as_ref().ok_or(AppError::NotConfigured)
    }

    /// Stores every built-in provider that is not known yet, enabled, so the
    /// application can search with zero configuration. A provider the user
    /// disabled stays disabled.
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
                    enabled: true,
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
        let mut result = searcher.search(&enabled, &ReleaseSearchQuery { request: request.clone(), year }).await?;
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
        let now = self.now();
        let job = Job {
            id: new_id(),
            job_type: JOB_TYPE_ACQUIRE_RELEASE.to_string(),
            aggregate_id: request.id.clone(),
            dedup_key,
            payload: Some(serde_json::value::to_raw_value(&json!({
                "requestId": request.id, "candidateId": candidate.id,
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
        };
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

fn builtin_configuration_id(builtin_id: &str) -> String {
    let builtin_id = builtin_id.trim();
    if builtin_id.starts_with(BUILTIN_INDEXER_ID_PREFIX) {
        builtin_id.to_string()
    } else {
        format!("{BUILTIN_INDEXER_ID_PREFIX}{builtin_id}")
    }
}
