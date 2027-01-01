#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use chrono::{Duration, Utc};
use serde_json::json;

use super::{secrets::ENCRYPTED_VALUE_PREFIX, *};
use crate::testutil::*;

fn event(id: &str, event_type: &str, aggregate: &str, payload: serde_json::Value) -> Event {
    Event::new(id.into(), event_type, aggregate, "", "", Utc::now(), &payload).unwrap()
}

async fn raw_string(store: &Store, sql: &'static str, id: String) -> String {
    store.call(move |db| Ok(db.conn.query_row(sql, [id], |row| row.get::<_, String>(0))?)).await.unwrap()
}

fn candidate(id: &str, search: &str, request: &str, title: &str, accepted: bool, url: &str) -> ReleaseCandidate {
    ReleaseCandidate {
        id: id.into(),
        search_id: search.into(),
        request_id: request.into(),
        indexer_id: "indexer".into(),
        indexer_name: "Fixture".into(),
        title: title.into(),
        decision: ReleaseDecision { accepted, score: if accepted { 500 } else { -1000 }, reasons: Vec::new() },
        download_url: url.into(),
        created_at: Utc::now(),
        ..Default::default()
    }
}

async fn move_to_searching(store: &Store, mut request: MediaRequest) -> MediaRequest {
    request.status = RequestStatus::Searching;
    request.updated_at = Utc::now();
    let payload = serde_json::to_value(&request).unwrap();
    store
        .update_request(request.clone(), RequestStatus::Requested, event(&new_id(), "request.searching", &request.id, payload))
        .await
        .unwrap();
    request
}

#[tokio::test]
async fn request_and_event_are_persisted_atomically() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let mut command = movie_command("335984", "Blade Runner 2049");
    command.idempotency_key = "request-blade-runner".into();

    let created = service.create_request(command.clone()).await.unwrap();
    let got = service.get_request(&created.id).await.unwrap();
    assert_eq!((got.title.as_str(), got.media.id.as_str()), ("Blade Runner 2049", "335984"));
    assert_eq!(got.external_ids.get("tmdb").map(String::as_str), Some("335984"));
    let events = service.list_events(0, 10).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].event_type.as_str(), events[0].aggregate_id.as_str()), ("request.created", created.id.as_str()));

    let repeated = service.create_request(command).await.unwrap();
    assert_eq!(repeated.id, created.id);
    assert_eq!(service.list_events(0, 10).await.unwrap().len(), 1, "idempotent retry created events");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_request_creation_deduplicates_scope() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let mut tasks = Vec::new();
    for index in 0..16 {
        let service = service.clone();
        tasks.push(tokio::spawn(async move {
            let mut command = request_command(MediaType::Tv, "95396", "Severance", RequestScope::season(1));
            command.idempotency_key = format!("concurrent-{index}");
            service.create_request(command).await.unwrap().id
        }));
    }
    let mut ids = std::collections::BTreeSet::new();
    for task in tasks {
        ids.insert(task.await.unwrap());
    }
    assert_eq!(ids.len(), 1, "concurrent requests produced {ids:?}");
    assert_eq!(service.list_requests(100).await.unwrap().len(), 1);
}

#[tokio::test]
async fn idempotency_key_cannot_be_reused_for_different_intent() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let mut base = movie_command("1", "First");
    base.idempotency_key = "same-key".into();
    service.create_request(base.clone()).await.unwrap();
    base.media.id = "2".into();
    base.title = "Second".into();
    assert!(service.create_request(base).await.unwrap_err().is_conflict());
}

#[tokio::test]
async fn indexer_secrets_and_release_decision_history_are_persisted() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let now = Utc::now();
    let configuration = IndexerConfiguration {
        id: "indexer-1".into(),
        name: "Fixture".into(),
        indexer_type: INDEXER_TYPE_TORZNAB.into(),
        base_url: "https://indexer.test/api".into(),
        api_key: "secret".into(),
        has_api_key: true,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    let created = store.create_indexer(configuration.clone()).await.unwrap();
    let encoded = serde_json::to_string(&created).unwrap();
    assert!(!encoded.contains("secret") && encoded.contains("\"hasApiKey\":true"), "{encoded}");
    let loaded = store.get_indexer("indexer-1".into()).await.unwrap();
    assert!(loaded.api_key == "secret" && loaded.has_api_key);
    let stored_key = raw_string(&store, "SELECT api_key FROM indexer_configurations WHERE id = ?1", "indexer-1".into()).await;
    assert!(stored_key != "secret" && stored_key.starts_with(ENCRYPTED_VALUE_PREFIX), "{stored_key}");
    #[cfg(unix)]
    {
        let key_mode = std::fs::metadata(directory.path().join("media.db.key")).unwrap().permissions().mode() & 0o777;
        assert_eq!(key_mode, 0o600);
    }
    // A duplicate name (case-insensitive) is a conflict.
    let mut duplicate = configuration.clone();
    duplicate.id = "indexer-2".into();
    duplicate.name = "fixture".into();
    assert!(store.create_indexer(duplicate).await.unwrap_err().is_conflict());

    let service = plain_service(&store);
    let request = service.create_request(movie_command("1", "Movie")).await.unwrap();
    let mut item = candidate("candidate-1", "search-1", &request.id, "Movie.2024.1080p.WEB-DL", true, "https://indexer.test/download?apikey=secret");
    item.parsed = ParsedRelease { title: "Movie".into(), year: 2024, resolution: "1080p".into(), ..Default::default() };
    item.decision.reasons = vec![DecisionReason {
        code: "quality".into(),
        kind: REASON_SCORE.into(),
        points: 400,
        message: "quality".into(),
        ..Default::default()
    }];
    item.published_at = Some(now);
    let search = ReleaseSearchResult {
        id: "search-1".into(),
        request_id: request.id.clone(),
        created_at: now,
        indexers: vec![IndexerSearchStatus { indexer_id: "indexer-1".into(), indexer_name: "Fixture".into(), result_count: 1, error: String::new() }],
        items: vec![item],
    };
    store
        .save_release_search(search, event("event-search-1", "release.search.completed", &request.id, json!({"searchId": "search-1"})))
        .await
        .unwrap();
    let latest = store.latest_release_search(request.id.clone()).await.unwrap();
    assert_eq!(latest.items.len(), 1);
    assert!(latest.items[0].decision.accepted && !latest.items[0].download_url.is_empty());
    assert_eq!(latest.items[0].parsed.year, 2024);
    assert_eq!(latest.items[0].decision.reasons[0].points, 400);
    assert!(latest.items[0].published_at.is_some());
    let public = serde_json::to_string(&latest).unwrap();
    assert!(!public.contains("apikey") && !public.contains("secret"), "{public}");
    let stored_url = raw_string(&store, "SELECT download_url FROM release_candidates WHERE id = ?1", "candidate-1".into()).await;
    assert!(!stored_url.contains("secret") && stored_url.starts_with(ENCRYPTED_VALUE_PREFIX), "{stored_url}");
}

#[tokio::test]
async fn release_selection_creates_durable_recoverable_job() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let request = service.create_request(movie_command("11", "Arrival")).await.unwrap();
    let now = Utc::now();
    let request = move_to_searching(&store, request).await;
    let search = ReleaseSearchResult {
        id: "search-selection".into(),
        request_id: request.id.clone(),
        created_at: now,
        indexers: Vec::new(),
        items: vec![
            candidate("candidate-selection", "search-selection", &request.id, "Arrival.2016.1080p.WEB-DL", true, "magnet:?xt=urn:btih:secret"),
            candidate("candidate-rejected", "search-selection", &request.id, "Arrival.2016.CAM", false, "https://indexer.test/rejected"),
        ],
    };
    store
        .save_release_search(search, event("search-selection-event", "release.search.completed", &request.id, json!({})))
        .await
        .unwrap();
    assert!(service.select_release_candidate(&request.id, "candidate-rejected", "user:test", "correlation").await.unwrap_err().is_conflict());
    let selection = service.select_release_candidate(&request.id, "candidate-selection", "user:test", "correlation").await.unwrap();
    assert_eq!(selection.request.status, RequestStatus::ReleaseSelected);
    assert_eq!(selection.job.status, JobStatus::Pending);
    let repeated = service.select_release_candidate(&request.id, "candidate-selection", "user:test", "correlation").await.unwrap();
    assert_eq!(repeated.job.id, selection.job.id);

    let mut claimed = store.claim_job("worker:test".into(), now + Duration::seconds(1), now + Duration::minutes(1)).await.unwrap();
    assert_eq!((claimed.id.as_str(), claimed.status, claimed.attempts), (selection.job.id.as_str(), JobStatus::Running, 1));
    let lease_owner = claimed.lease_owner.clone();
    claimed.status = JobStatus::Waiting;
    claimed.last_error = "waiting for VPN".into();
    claimed.available_at = now + Duration::hours(1);
    claimed.updated_at = now + Duration::seconds(2);
    let payload = serde_json::to_value(&claimed).unwrap();
    // A stale worker cannot finish the job.
    assert!(store
        .update_job(claimed.clone(), "worker:other".into(), event("job-stale", "job.waiting", &request.id, payload.clone()))
        .await
        .unwrap_err()
        .is_conflict());
    store.update_job(claimed.clone(), lease_owner, event("job-waiting-event", "job.waiting", &request.id, payload)).await.unwrap();
    assert!(store.claim_job("worker:early".into(), now + Duration::seconds(3), now + Duration::minutes(1)).await.unwrap_err().is_not_found());
    store.wake_jobs(JOB_TYPE_ACQUIRE_RELEASE.into(), now + Duration::seconds(4)).await.unwrap();
    let woken = store.claim_job("worker:woken".into(), now + Duration::seconds(4), now + Duration::minutes(1)).await.unwrap();
    assert_eq!((woken.id.as_str(), woken.attempts), (claimed.id.as_str(), 1));

    let (job_id, expired) = (claimed.id.clone(), fmt_time(now - Duration::minutes(1)));
    store
        .call(move |db| {
            db.conn.execute(
                "UPDATE jobs SET status = 'running', lease_owner = 'worker:dead', lease_expires_at = ?1 WHERE id = ?2",
                [expired, job_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let recovered = store.claim_job("worker:recovery".into(), now + Duration::seconds(5), now + Duration::minutes(1)).await.unwrap();
    assert_eq!((recovered.id.as_str(), recovered.lease_owner.as_str(), recovered.attempts), (claimed.id.as_str(), "worker:recovery", 2));
}

#[tokio::test]
async fn torrent_intent_is_encrypted_and_cancelled_with_request() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let request = service.create_request(movie_command("329865", "Arrival")).await.unwrap();
    let request = move_to_searching(&store, request).await;
    let search = ReleaseSearchResult {
        id: "torrent-search".into(),
        request_id: request.id.clone(),
        created_at: Utc::now(),
        indexers: Vec::new(),
        items: vec![candidate("torrent-candidate", "torrent-search", &request.id, "Arrival.2016.1080p.mkv", true, "magnet:?xt=urn:btih:credential-bearing-source")],
    };
    store.save_release_search(search, event("torrent-search-event", "release.search.completed", &request.id, json!({}))).await.unwrap();
    service.select_release_candidate(&request.id, "torrent-candidate", "user:test", "").await.unwrap();
    let (mut download, _) = service.prepare_torrent_acquisition(&request.id, "torrent-candidate").await.unwrap();
    download.metainfo = b"private metainfo bytes \xff\x00".to_vec();
    download.download_path = "/data/torrents/private".into();
    let files = vec![DownloadFile {
        id: "torrent-file".into(),
        download_id: download.id.clone(),
        path: "Arrival.2016.mkv".into(),
        length: 1_000,
        completed_bytes: 250,
        selected: true,
    }];
    service.save_download_progress(download.clone(), Some(files.clone())).await.unwrap();
    let mut stale_request = service.get_request(&request.id).await.unwrap();
    let loaded = service.get_download(&download.id).await.unwrap();
    assert_eq!(store.download_metainfo(download.id.clone()).await.unwrap(), download.metainfo);
    assert_eq!(loaded.files.len(), 1);
    let public = serde_json::to_string(&loaded).unwrap();
    assert!(!public.contains("metainfo") && !public.contains("/data/torrents") && !public.contains("credential-bearing-source"), "{public}");
    let encrypted = raw_string(&store, "SELECT metainfo FROM downloads WHERE id = ?1", download.id.clone()).await;
    assert!(!encrypted.contains("private metainfo") && encrypted.starts_with(ENCRYPTED_VALUE_PREFIX), "{encrypted}");

    service.cancel_request(&request.id, "user:test", "").await.unwrap();
    download.state = DownloadState::Downloading;
    assert!(store.update_download(download.clone(), Some(files)).await.unwrap_err().is_conflict());
    let previous = stale_request.status;
    stale_request.status = RequestStatus::Downloading;
    stale_request.updated_at = Utc::now();
    let payload = serde_json::to_value(&stale_request).unwrap();
    assert!(store
        .update_request(stale_request.clone(), previous, event("stale-torrent-progress", "request.downloading", &stale_request.id, payload))
        .await
        .unwrap_err()
        .is_conflict());
    assert_eq!(service.get_download(&download.id).await.unwrap().state, DownloadState::Cancelled);
    assert_eq!(service.get_request(&request.id).await.unwrap().status, RequestStatus::Cancelled);
    let jobs = service.list_jobs(&request.id, 10).await.unwrap();
    assert!(jobs.iter().all(|job| job.status == JobStatus::Cancelled));
}

#[tokio::test]
async fn settings_can_be_stored_and_removed() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    store.set_setting("catalog.tmdb.token".into(), "token-value".into()).await.unwrap();
    let stored = raw_string(&store, "SELECT value FROM app_settings WHERE key = ?1", "catalog.tmdb.token".into()).await;
    assert!(stored != "token-value" && stored.starts_with(ENCRYPTED_VALUE_PREFIX), "{stored}");
    assert_eq!(store.setting("catalog.tmdb.token".into()).await.unwrap(), "token-value");
    store.set_setting("catalog.tmdb.token".into(), String::new()).await.unwrap();
    assert_eq!(store.setting("catalog.tmdb.token".into()).await.unwrap(), "");
}

#[tokio::test]
async fn schema_is_versioned_and_reopening_keeps_data() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let request = plain_service(&store).create_request(movie_command("1", "Movie")).await.unwrap();
    let mode = store.call(|db| Ok(db.conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?)).await.unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    store.close().await;
    drop(store);
    let reopened = open_store(directory.path()).await;
    assert_eq!(reopened.get_request(request.id.clone()).await.unwrap().title, "Movie");
    let versions = reopened
        .call(|db| Ok(db.conn.query_row("SELECT COUNT(*), MAX(version) FROM schema_migrations", [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?))
        .await
        .unwrap();
    assert_eq!(versions, (MIGRATIONS.len() as i64, MIGRATIONS.last().unwrap().0));
}

#[tokio::test]
async fn external_ids_merge_without_overwriting_and_builtin_seeding_keeps_user_choice() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let request = plain_service(&store).create_request(movie_command("603", "The Matrix")).await.unwrap();
    let merged = store
        .merge_request_external_ids(request.id.clone(), ExternalIds::from([("imdb".into(), "tt0133093".into()), ("tmdb".into(), "999".into())]))
        .await
        .unwrap();
    assert_eq!(merged.imdb_id(), Some("tt0133093"));
    assert_eq!(merged.tmdb_id(), Some("603"));

    let now = Utc::now();
    let builtin = IndexerConfiguration {
        id: "builtin-yts".into(),
        name: "YTS".into(),
        indexer_type: INDEXER_TYPE_BUILTIN.into(),
        base_url: String::new(),
        api_key: String::new(),
        has_api_key: false,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    store.seed_builtin_indexer(builtin.clone()).await.unwrap();
    let mut stored = store.get_indexer("builtin-yts".into()).await.unwrap();
    assert!(stored.enabled && stored.is_builtin() && stored.builtin_id() == Some("yts"));
    stored.enabled = false;
    store.update_indexer(stored).await.unwrap();
    store.seed_builtin_indexer(builtin).await.unwrap();
    assert!(!store.get_indexer("builtin-yts".into()).await.unwrap().enabled, "re-seeding re-enabled a disabled provider");
    assert_eq!(store.list_indexers().await.unwrap().len(), 1);
}

#[tokio::test]
async fn running_work_is_listed_before_newer_finished_work_and_history_is_pruned() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = service_with_searcher(&store, FixtureSearcher::default());
    let running = selected_request(&service, movie_command("1", "Running")).await;
    for id in 2..6 {
        let done = selected_request(&service, movie_command(&id.to_string(), "Done")).await;
        service.cancel_request(&done.request.id, "user:test", "").await.unwrap();
    }
    let requests = service.list_requests(2).await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].id, running.request.id, "newest first, with the running one kept");
    assert_eq!(service.list_downloads("", 2).await.unwrap()[1].id, running.download.id);
    assert_eq!(service.list_jobs("", 2).await.unwrap()[1].aggregate_id, running.request.id);

    assert!(store.prune_history(chrono::Utc::now() + chrono::Duration::days(1)).await.unwrap() > 0);
    assert!(service.list_events(0, 100).await.unwrap().is_empty());
    // A download still knows its release.
    service.torrent_source(&running.download.candidate_id).await.unwrap();
    assert_eq!(service.list_downloads("", 100).await.unwrap().len(), 5);
    assert_eq!(service.latest_request_release_search(&running.request.id).await.unwrap().items.len(), 1);
}

#[tokio::test]
async fn requesting_a_failed_title_again_shows_one_row() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let service = plain_service(&store);
    let season = |number| request_command(MediaType::Tv, "1", "Show", RequestScope { kind: ScopeKind::Season, season: Some(number), episode: None });
    let mut last = String::new();
    for _ in 0..3 {
        let request = service.create_request(season(1)).await.unwrap();
        service.fail_request_search(&request.id, "user:test", "nothing").await.unwrap();
        last = request.id;
    }
    let other = service.create_request(season(2)).await.unwrap();
    service.fail_request_search(&other.id, "user:test", "nothing").await.unwrap();
    let listed: Vec<String> = service.list_requests(100).await.unwrap().into_iter().map(|request| request.id).collect();
    assert_eq!(listed, [other.id, last.clone()]);
    service.retry_request(&last, "user:test").await.unwrap();
    assert_eq!(service.create_request(season(1)).await.unwrap().id, last);
    assert_eq!(service.list_requests(100).await.unwrap().len(), 2);
}
