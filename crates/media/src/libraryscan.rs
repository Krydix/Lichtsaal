//! After an import the media player is asked to scan its library, and the
//! request becomes `available` once the player reports the imported item.

use std::{sync::Arc, time::Duration};

use tokio_util::sync::CancellationToken;

use crate::{
    app::{KodiScan, KodiScanTask, ScopeKind, Service, new_id},
    error::AppError,
    ports::{AvailabilityQuery, LibraryPlayer},
};

/// An unreachable player stays recoverable for a full day before the request
/// fails visibly: five minutes at the default 10 s retry, then ever slower
/// until an attempt every five minutes.
pub const MAX_ATTEMPTS: i32 = 340;
const QUICK_ATTEMPTS: i32 = 30;
const SLOWEST: i32 = 30;

const SCAN_REQUESTED: &str = "Kodi library scan requested; waiting for the imported item";

#[derive(Clone)]
pub struct Processor {
    service: Service,
    player: Arc<dyn LibraryPlayer>,
    worker_id: String,
    interval: Duration,
    retry: Duration,
    lease: Duration,
}

impl Processor {
    pub fn new(service: Service, player: Arc<dyn LibraryPlayer>) -> Self {
        Self {
            service,
            player,
            worker_id: format!("kodi-worker:{}", new_id()),
            interval: Duration::from_secs(1),
            retry: Duration::from_secs(10),
            lease: Duration::from_secs(30),
        }
    }

    pub fn with_timing(mut self, interval: Duration, retry: Duration) -> Self {
        self.interval = interval.max(Duration::from_millis(1));
        self.retry = retry;
        self
    }

    pub async fn run(self, cancel: CancellationToken) {
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = ticker.tick() => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = self.process() => {}
            }
        }
    }

    /// Queues scans for new imports, repairs interrupted completions and
    /// advances at most one scan.
    pub async fn process(&self) {
        if let Err(error) = self.ensure_queued().await
            && !error.is_cancelled()
        {
            tracing::error!(%error, "queue Kodi library scan");
        }
        if let Err(error) = self.service.reconcile_completed_kodi_scans().await
            && !error.is_cancelled()
        {
            tracing::error!(%error, "reconcile completed Kodi scan");
        }
        match self.service.claim_kodi_scan(&self.worker_id, self.lease).await {
            Ok(scan) => self.process_claimed(scan).await,
            Err(AppError::NotFound | AppError::Cancelled) => {}
            Err(error) => tracing::error!(%error, "claim Kodi scan"),
        }
    }

    async fn ensure_queued(&self) -> Result<(), AppError> {
        for media_import in self.service.store().list_kodi_scan_candidates().await? {
            self.service.ensure_kodi_scan(&media_import).await?;
        }
        Ok(())
    }

    async fn process_claimed(&self, mut scan: KodiScan) {
        let task = match self.service.kodi_scan_task(&scan).await {
            Ok(task) => task,
            Err(error) => return self.finish_failure(scan, error.to_string()).await,
        };
        if scan.scan_started_at.is_none() {
            if let Err(error) = self.player.scan_library().await {
                return self.finish_failure(scan, format!("trigger Kodi library scan: {}", brief(&error))).await;
            }
            scan.scan_started_at = Some(chrono::Utc::now());
            let id = scan.id.clone();
            if let Err(error) = self.service.reschedule_kodi_scan(scan, &self.worker_id, SCAN_REQUESTED, self.retry).await {
                tracing::error!(scan = %id, %error, "reschedule Kodi scan reconciliation");
            }
            return;
        }
        let query = availability_query(&task);
        match self.player.availability(std::slice::from_ref(&query)).await {
            Ok(result) if result.len() != 1 => self.finish_failure(scan, "check Kodi library: the player returned a malformed answer".to_string()).await,
            Ok(result) if result[0] => {
                let id = scan.id.clone();
                let item_type = if task.scope.kind == ScopeKind::Movie { "movie" } else { "episode" };
                if let Err(error) = self.service.complete_kodi_scan(scan, &self.worker_id, item_type, 0).await {
                    tracing::error!(scan = %id, %error, "complete Kodi scan");
                }
            }
            Ok(_) => self.finish_failure(scan, "imported media is not visible in Kodi yet".to_string()).await,
            Err(error) => self.finish_failure(scan, format!("check Kodi library: {}", brief(&error))).await,
        }
    }

    fn delay(&self, attempts: i32) -> Duration {
        self.retry * (attempts - QUICK_ATTEMPTS).clamp(1, SLOWEST) as u32
    }

    async fn finish_failure(&self, scan: KodiScan, failure: String) {
        let id = scan.id.clone();
        let attempts = scan.attempts;
        let result = if scan.attempts >= MAX_ATTEMPTS {
            let reason = format!("Kodi did not index the import after {} attempts: {failure}", scan.attempts);
            self.service.fail_kodi_scan(scan, &self.worker_id, &reason).await
        } else {
            self.service.reschedule_kodi_scan(scan, &self.worker_id, &failure, self.delay(attempts)).await
        };
        if let Err(error) = result
            && !error.is_cancelled()
        {
            tracing::error!(scan = %id, %error, "update Kodi scan attempt");
        }
    }
}

/// The player-facing description of what an import should have produced.
pub fn availability_query(task: &KodiScanTask) -> AvailabilityQuery {
    let id = |namespace: &str| task.external_ids.get(namespace).filter(|value| !value.is_empty()).cloned();
    AvailabilityQuery {
        media_type: task.media.media_type,
        tmdb_id: id(crate::app::SOURCE_TMDB),
        imdb_id: id(crate::app::SOURCE_IMDB),
        title: task.title.clone(),
        scope: task.scope,
        relative_paths: task.relative_paths.clone(),
    }
}

/// A player error as one short line for the scan's visible status.
fn brief(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > 200 { format!("{}…", line.chars().take(200).collect::<String>()) } else { line.to_string() }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::{app::*, importing::tests::movie_fixture};

    #[derive(Default)]
    pub(crate) struct FakePlayer {
        pub scans: Mutex<u32>,
        pub queries: Mutex<Vec<AvailabilityQuery>>,
        pub available: Mutex<bool>,
        pub error: Mutex<Option<String>>,
    }

    #[async_trait]
    impl LibraryPlayer for FakePlayer {
        async fn scan_library(&self) -> anyhow::Result<()> {
            if let Some(error) = self.error.lock().unwrap().clone() {
                anyhow::bail!(error);
            }
            *self.scans.lock().unwrap() += 1;
            Ok(())
        }
        async fn availability(&self, items: &[AvailabilityQuery]) -> anyhow::Result<Vec<bool>> {
            if let Some(error) = self.error.lock().unwrap().clone() {
                anyhow::bail!(error);
            }
            self.queries.lock().unwrap().extend(items.iter().cloned());
            Ok(vec![*self.available.lock().unwrap(); items.len()])
        }
    }

    async fn scans(service: &Service, request_id: &str) -> Vec<KodiScan> {
        service.list_kodi_scans(request_id, 10).await.unwrap()
    }

    #[tokio::test]
    async fn an_unreachable_player_is_asked_ever_slower_for_a_day() {
        let fixture = movie_fixture().await;
        let processor = Processor::new(fixture.service.clone(), Arc::new(FakePlayer::default()));
        assert_eq!((processor.delay(1), processor.delay(30), processor.delay(200)), (Duration::from_secs(10), Duration::from_secs(10), Duration::from_secs(300)));
        let hours = (1..MAX_ATTEMPTS).map(|attempt| processor.delay(attempt)).sum::<Duration>().as_secs() / 3600;
        assert!((24..26).contains(&hours), "{hours}");
    }

    #[tokio::test]
    async fn triggers_a_scan_then_reconciles_availability() {
        let fixture = movie_fixture().await;
        fixture.processor().process(&fixture.download.id).await.unwrap();
        let request_id = fixture.download.request_id.clone();
        let player = Arc::new(FakePlayer::default());
        let processor = Processor::new(fixture.service.clone(), player.clone()).with_timing(Duration::from_secs(1), Duration::ZERO);

        // First pass: the scan is queued and requested from the player.
        processor.process().await;
        assert_eq!(*player.scans.lock().unwrap(), 1);
        let queued = scans(&fixture.service, &request_id).await;
        assert_eq!(queued.len(), 1);
        assert_eq!((queued[0].state, queued[0].attempts, queued[0].last_error.as_str()), (KodiScanState::Reconciling, 1, SCAN_REQUESTED));
        assert!(queued[0].scan_started_at.is_some());
        assert!(!serde_json::to_string(&queued[0]).unwrap().contains("leaseOwner"));

        // Not visible yet: keep waiting without triggering another scan.
        processor.process().await;
        assert_eq!(*player.scans.lock().unwrap(), 1);
        let waiting = scans(&fixture.service, &request_id).await;
        assert_eq!((waiting[0].state, waiting[0].last_error.as_str()), (KodiScanState::Reconciling, "imported media is not visible in Kodi yet"));
        assert_eq!(fixture.status().await, RequestStatus::KodiScanning);
        let query = player.queries.lock().unwrap()[0].clone();
        assert_eq!(query.media_type, MediaType::Movie);
        assert_eq!((query.tmdb_id.as_deref(), query.imdb_id.as_deref(), query.title.as_str()), (Some("329865"), None, "Arrival"));
        assert_eq!(query.scope, RequestScope::movie());
        assert_eq!(query.relative_paths, ["Movies/Arrival (2016) {tmdb=329865}/Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv"]);

        *player.available.lock().unwrap() = true;
        processor.process().await;
        let done = scans(&fixture.service, &request_id).await;
        assert_eq!((done[0].state, done[0].kodi_item_type.as_str(), done[0].last_error.as_str()), (KodiScanState::Completed, "movie", ""));
        assert!(done[0].completed_at.is_some());
        assert_eq!(fixture.status().await, RequestStatus::Available);
        // Nothing left to do; no further scans are queued.
        processor.process().await;
        assert_eq!(scans(&fixture.service, &request_id).await.len(), 1);
        assert_eq!(*player.scans.lock().unwrap(), 1);
        let types: Vec<String> = fixture.service.list_events(0, 1000).await.unwrap().into_iter().map(|event| event.event_type).collect();
        for expected in ["kodi.scan.queued", "kodi.scan.waiting", "kodi.scan.completed", "request.available"] {
            assert!(types.iter().any(|event_type| event_type == expected), "missing {expected} in {types:?}");
        }
    }

    #[tokio::test]
    async fn player_outage_is_retried_and_fails_after_bounded_attempts() {
        let fixture = movie_fixture().await;
        fixture.processor().process(&fixture.download.id).await.unwrap();
        let request_id = fixture.download.request_id.clone();
        let player = Arc::new(FakePlayer::default());
        *player.error.lock().unwrap() = Some("Kodi offline\nstack detail".into());
        let processor = Processor::new(fixture.service.clone(), player.clone()).with_timing(Duration::from_secs(1), Duration::ZERO);

        processor.process().await;
        let retrying = scans(&fixture.service, &request_id).await;
        assert_eq!((retrying[0].state, retrying[0].last_error.as_str()), (KodiScanState::Reconciling, "trigger Kodi library scan: Kodi offline"));
        assert!(retrying[0].scan_started_at.is_none());
        assert_eq!(fixture.status().await, RequestStatus::KodiScanning);

        // Pretend the outage lasted for the whole retry budget.
        let scan_id = retrying[0].id.clone();
        fixture
            .store
            .call(move |db| {
                db.conn.execute("UPDATE kodi_scans SET attempts = ?1 WHERE id = ?2", rusqlite::params![MAX_ATTEMPTS - 1, scan_id])?;
                Ok(())
            })
            .await
            .unwrap();
        processor.process().await;
        let failed = scans(&fixture.service, &request_id).await;
        assert_eq!(failed[0].state, KodiScanState::Failed);
        assert_eq!(failed[0].last_error, format!("Kodi did not index the import after {MAX_ATTEMPTS} attempts: trigger Kodi library scan: Kodi offline"));
        let request = fixture.service.get_request(&request_id).await.unwrap();
        assert_eq!((request.status, request.error), (RequestStatus::Failed, failed[0].last_error.clone()));
    }

    #[test]
    fn availability_query_carries_every_known_id() {
        let now = chrono::Utc::now();
        let task = KodiScanTask {
            scan: KodiScan {
                id: "s".into(), request_id: "r".into(), import_id: "i".into(), state: KodiScanState::Running, attempts: 1, available_at: now,
                last_error: String::new(), kodi_item_type: String::new(), kodi_item_id: 0, created_at: now, scan_started_at: None,
                lease_expires_at: None, completed_at: None, updated_at: now, lease_owner: String::new(),
            },
            media: MediaRef::new("imdb", MediaType::Tv, "tt11280740"),
            external_ids: ExternalIds::from([("imdb".into(), "tt11280740".into()), ("tmdb".into(), "95396".into())]),
            title: "Severance".into(),
            scope: RequestScope::episode(1, 2),
            relative_paths: vec!["TV Shows/Severance/Season 01/x.mkv".into()],
        };
        let query = availability_query(&task);
        assert_eq!((query.tmdb_id.as_deref(), query.imdb_id.as_deref()), (Some("95396"), Some("tt11280740")));
        let encoded = serde_json::to_value(&query).unwrap();
        assert_eq!(encoded["mediaType"], "tv");
        assert_eq!(encoded["scope"]["episode"], 2);
        assert_eq!(encoded["relativePaths"][0], "TV Shows/Severance/Season 01/x.mkv");
    }
}
