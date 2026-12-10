//! Leased background job runner. Jobs are durable rows; a worker claims one
//! with an expiring lease, runs its handler and records the outcome with an
//! outbox event. A crashed worker's job is recovered when its lease expires.

use std::{collections::HashMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{
    app::{Clock, Job, JobStatus, new_id, system_clock},
    error::AppError,
    events::{Bus, Event},
    store::Store,
};

/// What a handler decided about one job attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobResult {
    Succeeded,
    /// Park the job in `waiting` with a visible reason. Waiting does not
    /// consume an attempt; the job is retried after `delay` or when woken.
    Wait { reason: String, delay: Duration },
    /// Retry with backoff until the attempts are used up, then fail.
    Failed(String),
}

impl JobResult {
    pub fn wait(reason: impl Into<String>, delay: Duration) -> Self {
        Self::Wait { reason: reason.into(), delay }
    }

    pub fn fail(error: impl std::fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn handle(&self, job: &Job) -> JobResult;
}

pub struct Runner {
    store: Store,
    bus: Bus,
    worker_id: String,
    handlers: HashMap<String, Arc<dyn JobHandler>>,
    clock: Clock,
    poll: Duration,
    lease: Duration,
}

impl Runner {
    pub fn new(store: Store, bus: Bus, handlers: HashMap<String, Arc<dyn JobHandler>>) -> Self {
        Self {
            store,
            bus,
            worker_id: format!("worker:{}", new_id()),
            handlers,
            clock: system_clock(),
            poll: Duration::from_secs(1),
            // Longer than the slowest handler step (a 30 s metainfo fetch).
            lease: Duration::from_secs(120),
        }
    }

    pub fn with_poll_interval(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    /// Runs until `cancel` fires. A job in flight is finished first.
    pub async fn run(self, cancel: CancellationToken) {
        let mut ticker = tokio::time::interval(self.poll);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = ticker.tick() => {}
            }
            // Drain everything that is runnable before sleeping again.
            while !cancel.is_cancelled() && self.run_one().await {}
        }
    }

    /// Claims and runs at most one job. Returns whether a job was run.
    pub async fn run_one(&self) -> bool {
        let now = (self.clock)();
        let lease = chrono::Duration::from_std(self.lease).unwrap_or_else(|_| chrono::Duration::seconds(120));
        let job = match self.store.claim_job(self.worker_id.clone(), now, now + lease).await {
            Ok(job) => job,
            Err(AppError::NotFound | AppError::Cancelled) => return false,
            Err(error) => {
                tracing::error!(%error, "claim background job");
                return false;
            }
        };
        let result = match self.handlers.get(&job.job_type) {
            Some(handler) => handler.handle(&job).await,
            None => JobResult::Failed(format!("no handler is registered for job type {}", job.job_type)),
        };
        self.finish(job, result).await;
        true
    }

    async fn finish(&self, mut job: Job, result: JobResult) {
        let now = (self.clock)();
        let lease_owner = std::mem::take(&mut job.lease_owner);
        job.lease_expires_at = None;
        job.updated_at = now;
        let event_type = match result {
            JobResult::Wait { reason, delay } => {
                let delay = if delay < Duration::from_secs(1) { Duration::from_secs(60) } else { delay };
                job.status = JobStatus::Waiting;
                job.last_error = reason;
                job.available_at = now + chrono::Duration::from_std(delay).unwrap_or_else(|_| chrono::Duration::minutes(1));
                "job.waiting"
            }
            JobResult::Failed(error) if job.attempts < job.max_attempts => {
                job.status = JobStatus::Pending;
                job.last_error = error;
                job.available_at = now + chrono::Duration::from_std(retry_delay(job.attempts)).unwrap_or_default();
                "job.retry_scheduled"
            }
            JobResult::Failed(error) => {
                job.status = JobStatus::Failed;
                job.last_error = error;
                job.finished_at = Some(now);
                "job.failed"
            }
            JobResult::Succeeded => {
                job.status = JobStatus::Succeeded;
                job.last_error.clear();
                job.finished_at = Some(now);
                "job.succeeded"
            }
        };
        let event = match Event::new(new_id(), event_type, &job.aggregate_id, "", &self.worker_id, now, &job) {
            Ok(event) => event,
            Err(error) => {
                tracing::error!(job = %job.id, %error, "encode background job event");
                return;
            }
        };
        let job_id = job.id.clone();
        match self.store.update_job(job, lease_owner, event).await {
            Ok(stored) => self.bus.publish(stored),
            Err(AppError::Cancelled) => {}
            // The request was cancelled (and its job with it) while running.
            Err(AppError::Conflict(_)) => tracing::debug!(job = %job_id, "job lease was lost before completion"),
            Err(error) => tracing::error!(job = %job_id, %error, "finish background job"),
        }
    }
}

/// 5 s, 10 s, 20 s … capped at 160 s.
pub(crate) fn retry_delay(attempt: i32) -> Duration {
    let attempt = attempt.clamp(1, 6) as u32;
    Duration::from_secs(5 * (1 << (attempt - 1)))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{app::*, testutil::*};

    struct Scripted(Mutex<Vec<JobResult>>);

    #[async_trait]
    impl JobHandler for Scripted {
        async fn handle(&self, _: &Job) -> JobResult {
            self.0.lock().unwrap().remove(0)
        }
    }

    #[test]
    fn retry_delay_backs_off_and_is_capped() {
        assert_eq!(retry_delay(0), Duration::from_secs(5));
        assert_eq!(retry_delay(1), Duration::from_secs(5));
        assert_eq!(retry_delay(3), Duration::from_secs(20));
        assert_eq!(retry_delay(99), Duration::from_secs(160));
    }

    #[tokio::test]
    async fn runner_records_wait_retry_and_success_with_events() {
        let directory = tempfile::tempdir().unwrap();
        let store = open_store(directory.path()).await;
        let service = service_with_searcher(&store, FixtureSearcher::default());
        service.create_indexer(torznab_command("Fixture")).await.unwrap();
        let request = service.create_request(movie_command("1", "Movie")).await.unwrap();
        let search = service.search_request_releases(&request.id, "user:test", "").await.unwrap();
        let selection = service.select_release_candidate(&request.id, &search.items[0].id, "user:test", "").await.unwrap();

        let handler = Arc::new(Scripted(Mutex::new(vec![
            JobResult::wait("VPN is down", Duration::from_secs(900)),
            JobResult::fail("boom"),
            JobResult::Succeeded,
        ])));
        let mut receiver = service.bus().subscribe();
        let runner = Runner::new(
            store.clone(),
            service.bus().clone(),
            HashMap::from([(JOB_TYPE_ACQUIRE_RELEASE.to_string(), handler as Arc<dyn JobHandler>)]),
        );
        assert!(runner.run_one().await);
        let waiting = service.get_job(&selection.job.id).await.unwrap();
        assert_eq!((waiting.status, waiting.last_error.as_str(), waiting.attempts), (JobStatus::Waiting, "VPN is down", 1));
        assert!(waiting.lease_owner.is_empty() && waiting.lease_expires_at.is_none());
        assert_eq!(receiver.recv().await.unwrap().event_type, "job.waiting");
        assert!(!runner.run_one().await, "a waiting job ran before it was due");

        service.wake_acquisition_jobs().await.unwrap();
        assert!(runner.run_one().await);
        let retry = service.get_job(&selection.job.id).await.unwrap();
        // Waking does not consume an attempt; the failure schedules a retry.
        assert_eq!((retry.status, retry.last_error.as_str(), retry.attempts), (JobStatus::Pending, "boom", 1));
        assert_eq!(receiver.recv().await.unwrap().event_type, "job.retry_scheduled");
        assert!(!runner.run_one().await, "retry ran before its backoff elapsed");

        let job_id = selection.job.id.clone();
        store
            .call(move |db| {
                db.conn.execute("UPDATE jobs SET available_at = '2000-01-01T00:00:00.000000000Z' WHERE id = ?1", [job_id])?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(runner.run_one().await);
        let done = service.get_job(&selection.job.id).await.unwrap();
        assert_eq!((done.status, done.attempts), (JobStatus::Succeeded, 2));
        assert!(done.finished_at.is_some() && done.last_error.is_empty());
        assert_eq!(receiver.recv().await.unwrap().event_type, "job.succeeded");
    }

    #[tokio::test]
    async fn runner_fails_job_without_handler_after_last_attempt() {
        let directory = tempfile::tempdir().unwrap();
        let store = open_store(directory.path()).await;
        let service = service_with_searcher(&store, FixtureSearcher::default());
        service.create_indexer(torznab_command("Fixture")).await.unwrap();
        let request = service.create_request(movie_command("1", "Movie")).await.unwrap();
        let search = service.search_request_releases(&request.id, "user:test", "").await.unwrap();
        let selection = service.select_release_candidate(&request.id, &search.items[0].id, "user:test", "").await.unwrap();
        let job_id = selection.job.id.clone();
        store
            .call(move |db| {
                db.conn.execute("UPDATE jobs SET max_attempts = 1 WHERE id = ?1", [job_id])?;
                Ok(())
            })
            .await
            .unwrap();
        let runner = Runner::new(store.clone(), service.bus().clone(), HashMap::new());
        assert!(runner.run_one().await);
        let failed = service.get_job(&selection.job.id).await.unwrap();
        assert_eq!(failed.status, JobStatus::Failed);
        assert!(failed.last_error.contains("no handler is registered") && failed.finished_at.is_some());
    }
}
