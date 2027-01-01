use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::{
    app::*,
    catalog::{cinemeta, testserver},
    error::AppResult,
    events::Bus,
    releaseflow::ReleaseFlow,
    store::Store,
    testutil::*,
};

/// A searcher whose candidates carry credential-bearing provider URLs.
struct SecretSearcher;

#[async_trait]
impl ReleaseSearcher for SecretSearcher {
    fn validate_indexer(&self, _: &IndexerConfiguration) -> AppResult<()> {
        Ok(())
    }
    async fn test_indexer(&self, _: &IndexerConfiguration) -> AppResult<()> {
        Ok(())
    }
    async fn search(&self, configurations: &[IndexerConfiguration], _: &ReleaseSearchQuery) -> AppResult<ReleaseSearchResult> {
        Ok(ReleaseSearchResult {
            indexers: vec![IndexerSearchStatus { indexer_id: configurations[0].id.clone(), indexer_name: configurations[0].name.clone(), result_count: 1, error: String::new() }],
            items: vec![ReleaseCandidate {
                indexer_id: configurations[0].id.clone(),
                indexer_name: configurations[0].name.clone(),
                title: "Fixture Movie 2024 1080p WEB-DL".into(),
                link: "https://indexer.test/details?passkey=hidden".into(),
                download_url: "https://indexer.test/download?apikey=hidden".into(),
                parsed: ParsedRelease { title: "Fixture Movie".into(), kind: RELEASE_KIND_MOVIE.into(), year: 2024, ..Default::default() },
                decision: ReleaseDecision { accepted: true, score: 420, reasons: Vec::new() },
                ..Default::default()
            }],
            ..Default::default()
        })
    }
}

struct FakeCatalog;

#[async_trait]
impl Catalog for FakeCatalog {
    async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>> {
        Ok(vec![CatalogResult { media: MediaRef::new("tmdb", media_type, "603"), title: format!("found {query} ({limit})"), ..Default::default() }])
    }
    async fn discover(&self, media_type: MediaType, _: usize) -> AppResult<Vec<CatalogResult>> {
        Ok(vec![
            CatalogResult { media: MediaRef::new("tmdb", media_type, "335984"), title: "Blade Runner 2049".into(), year: 2017, ..Default::default() },
            CatalogResult { media: MediaRef::new("imdb", media_type, "tt0133093"), title: "The Matrix".into(), year: 1999, ..Default::default() },
        ])
    }
    async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails> {
        if id == "404" {
            return Err(AppError::NotFound);
        }
        let source = if id.starts_with("tt") { "imdb" } else { "tmdb" };
        Ok(CatalogDetails {
            media: MediaRef::new(source, media_type, id),
            external_ids: ExternalIds::from([("tmdb".into(), "95396".into()), ("imdb".into(), "tt11280740".into())]),
            title: "Severance".into(),
            year: 2022,
            seasons: vec![CatalogSeason { number: 1, name: "Season 1".into(), episode_count: 9, ..Default::default() }],
            ..Default::default()
        })
    }
    async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails> {
        Ok(CatalogSeasonDetails {
            media: MediaRef::new("tmdb", MediaType::Tv, id),
            number: season,
            name: format!("Season {season}"),
            episodes: (1..=3).map(|number| CatalogEpisode { number, name: format!("Episode {number}"),
                air_date: (chrono::Utc::now().date_naive() + chrono::Duration::days(i64::from(number - 2))).to_string(),
                ..Default::default() }).collect(),
            ..Default::default()
        })
    }
}

struct Api {
    _directory: tempfile::TempDir,
    store: Store,
    service: Service,
    router: Router,
    shutdown: tokio_util::sync::CancellationToken,
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|error| panic!("{error}: {}", self.text))
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
    }
    fn error_code(&self) -> String {
        self.json()["error"]["code"].as_str().unwrap_or_default().to_string()
    }
}

async fn api_with(build: impl FnOnce(&Store) -> (Service, Option<Arc<tmdb::Provider>>)) -> Api {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let (service, tmdb) = build(&store);
    let shutdown = tokio_util::sync::CancellationToken::new();
    let router = router(HttpState { library: None, watch: None, service: service.clone(), tmdb, catalog: None, shutdown: shutdown.clone() });
    Api { _directory: directory, store, service, router, shutdown }
}

async fn api() -> Api {
    api_with(|store| (Service::new(store.clone(), Some(Arc::new(FakeCatalog)), Some(Arc::new(SecretSearcher)), Bus::new()), None)).await
}

impl Api {
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Reply {
        self.send_raw(method, path, headers, body.map(|value| value.to_string())).await
    }

    async fn send_raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<String>) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = match body {
            Some(body) => request.header("content-type", "application/json").body(Body::from(body)),
            None => request.body(Body::empty()),
        }
        .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        Reply { status: parts.status, headers: parts.headers, text: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], None).await
    }
}

fn movie_body(id: &str, title: &str) -> Value {
    json!({"media": {"source": "tmdb", "type": "movie", "id": id}, "title": title, "scope": {"kind": "movie"}, "qualityProfile": "1080p", "requestedBy": "user:http-test"})
}

#[tokio::test]
async fn create_and_read_request() {
    let api = api().await;
    // The automatic picker is the default; here the person chooses, so no job is queued.
    let picker = api.get("/api/media/v1/settings/downloads").await;
    assert_eq!((picker.status, picker.text.as_str()), (StatusCode::OK, r#"{"releasePicker":"auto"}"#));
    let manual = api.send("PUT", "/api/media/v1/settings/downloads", &[], Some(serde_json::json!({"releasePicker": "manual"}))).await;
    assert_eq!((manual.status, manual.text.as_str()), (StatusCode::OK, r#"{"releasePicker":"manual"}"#));
    let created = api.send("POST", "/api/media/v1/requests", &[("Idempotency-Key", "http-test-1"), ("X-Correlation-ID", "corr-42")], Some(movie_body("335984", "Blade Runner 2049"))).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    let request = created.json();
    let id = request["id"].as_str().unwrap().to_string();
    assert_eq!(created.header("location"), format!("/api/media/v1/requests/{id}"));
    assert_eq!(created.header("x-correlation-id"), "corr-42");
    assert_eq!(created.header("x-content-type-options"), "nosniff");
    assert_eq!(created.header("content-type"), "application/json");
    assert_eq!(
        (request["status"].as_str(), request["correlationId"].as_str(), request["externalIds"]["tmdb"].as_str()),
        (Some("requested"), Some("corr-42"), Some("335984"))
    );
    let activity = api.get("/api/media/v1/activity").await;
    assert_eq!(activity.status, StatusCode::OK);
    let snapshot = activity.json();
    assert_eq!(snapshot["requests"][0]["id"], id);
    for key in ["jobs", "downloads", "imports", "scans"] {
        assert!(snapshot[key].is_array(), "{key}");
    }
    // The idempotent retry returns the same request.
    let retried = api
        .send(
            "POST",
            "/api/media/v1/requests",
            &[("Idempotency-Key", "http-test-1")],
            Some(movie_body("335984", "Blade Runner 2049")),
        )
        .await;
    assert_eq!((retried.status, retried.json()["id"].as_str().map(str::to_string)), (StatusCode::CREATED, Some(id.clone())));
    let conflicting =
        api.send("POST", "/api/media/v1/requests", &[("Idempotency-Key", "http-test-1")], Some(movie_body("1", "Other"))).await;
    assert_eq!((conflicting.status, conflicting.error_code().as_str()), (StatusCode::CONFLICT, "conflict"));

    let fetched = api.get(&format!("/api/media/v1/requests/{id}")).await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!((fetched.json()["title"].as_str(), fetched.json()["media"]["id"].as_str()), (Some("Blade Runner 2049"), Some("335984")));
    assert!(!fetched.header("x-correlation-id").is_empty(), "a correlation id is generated when none is supplied");
    let listed = api.get("/api/media/v1/requests?limit=5").await;
    assert_eq!(listed.json()["items"].as_array().unwrap().len(), 1);

    let imports = api.get(&format!("/api/media/v1/imports?requestId={id}")).await;
    assert_eq!((imports.status, imports.header("cache-control")), (StatusCode::OK, "no-store"));
    assert!(imports.text.contains(r#""items":[]"#), "{}", imports.text);
    for path in ["jobs", "downloads", "kodi-scans"] {
        let reply = api.get(&format!("/api/media/v1/{path}?requestId={id}")).await;
        assert_eq!((reply.status, reply.header("cache-control"), reply.text.as_str()), (StatusCode::OK, "no-store", r#"{"items":[]}"#), "{path}");
    }

    let cancelled = api.send("DELETE", &format!("/api/media/v1/requests/{id}"), &[("X-Actor-ID", "user:tester")], None).await;
    assert_eq!((cancelled.status, cancelled.json()["status"].as_str()), (StatusCode::OK, Some("cancelled")));
    let events = api.service.list_events(0, 10).await.unwrap();
    assert_eq!(events.last().map(|event| (event.event_type.as_str(), event.actor_id.as_str())), Some(("request.cancelled", "user:tester")));
    let again = api.send("DELETE", &format!("/api/media/v1/requests/{id}"), &[], None).await;
    // Cancelling is idempotent and records no second event.
    assert_eq!((again.status, again.json()["status"].as_str()), (StatusCode::OK, Some("cancelled")), "{}", again.text);
    assert_eq!(api.service.list_events(0, 10).await.unwrap().len(), events.len());
}

#[tokio::test]
async fn errors_are_json_and_bodies_are_strict() {
    let api = api().await;
    let missing = api.get("/api/media/v1/requests/does-not-exist").await;
    assert_eq!((missing.status, missing.text.as_str()), (StatusCode::NOT_FOUND, r#"{"error":{"code":"not_found","message":"not found"}}"#));
    assert_eq!(api.get("/api/media/v1/jobs/nope").await.status, StatusCode::NOT_FOUND);
    assert_eq!(api.get("/api/media/v1/downloads/nope").await.status, StatusCode::NOT_FOUND);
    assert_eq!(api.get("/api/media/v1/imports/nope").await.status, StatusCode::NOT_FOUND);
    assert_eq!(api.get("/api/media/v1/jobs?requestId=nope").await.status, StatusCode::NOT_FOUND);
    let unknown_route = api.get("/api/media/v1/nothing/here").await;
    assert_eq!((unknown_route.status, unknown_route.error_code().as_str()), (StatusCode::NOT_FOUND, "not_found"));
    let wrong_method = api.send("PATCH", "/api/media/v1/requests", &[], None).await;
    assert_eq!((wrong_method.status, wrong_method.error_code().as_str()), (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"));
    // The VPN is managed outside this crate: no VPN settings routes exist.
    for method in ["GET", "PUT", "DELETE"] {
        assert_eq!(api.send(method, "/api/media/v1/settings/vpn", &[], Some(json!({}))).await.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(api.send("POST", "/api/media/v1/settings/vpn/test", &[], None).await.status, StatusCode::NOT_FOUND);

    let mut unknown_field = movie_body("1", "Movie");
    unknown_field["downloadUrl"] = json!("magnet:?x");
    let cases = [
        Some(unknown_field.to_string()),
        Some("{not json".to_string()),
        Some(format!("{} {}", movie_body("1", "A"), movie_body("2", "B"))),
        Some(String::new()),
        None,
        Some(json!({"media": {"source": "tmdb", "type": "movie", "id": "1"}, "title": " ", "scope": {"kind": "movie"}, "qualityProfile": "1080p", "requestedBy": "u"}).to_string()),
        Some(json!({"media": {"source": "tmdb", "type": "tv", "id": "1"}, "title": "Show", "scope": {"kind": "show"}, "qualityProfile": "1080p", "requestedBy": "u"}).to_string()),
        Some(format!(r#"{{"title":"{}"}}"#, "x".repeat(2 << 20))),
    ];
    for body in cases {
        let label = body.as_deref().map(|body| body.chars().take(40).collect::<String>());
        let reply = api.send_raw("POST", "/api/media/v1/requests", &[], body).await;
        assert_eq!((reply.status, reply.error_code().as_str()), (StatusCode::BAD_REQUEST, "invalid_request"), "{label:?}: {}", reply.text);
    }
    assert!(api.service.list_requests(10).await.unwrap().is_empty());

    let health = api.get("/healthz").await;
    assert_eq!((health.status, health.json()["status"].as_str(), health.json()["service"].as_str()), (StatusCode::OK, Some("ok"), Some("lichtsaal-media")));
    assert!(health.json()["time"].is_string());
}

#[tokio::test]
async fn indexer_configuration_and_release_routes_redact_secrets() {
    let api = api().await;
    let created = api
        .send("POST", "/api/media/v1/settings/indexers", &[], Some(json!({"name": "Fixture", "type": "torznab", "baseUrl": "https://indexer.test/api", "apiKey": "top-secret", "enabled": true})))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    assert!(!created.text.contains("top-secret"), "{}", created.text);
    let configuration = created.json();
    let indexer_id = configuration["id"].as_str().unwrap().to_string();
    assert_eq!((configuration["hasApiKey"].as_bool(), configuration["type"].as_str(), created.header("cache-control")), (Some(true), Some("torznab"), "no-store"));
    assert_eq!(created.header("location"), format!("/api/media/v1/settings/indexers/{indexer_id}"));
    let duplicate = api.send("POST", "/api/media/v1/settings/indexers", &[], Some(json!({"name": "fixture", "type": "torznab", "baseUrl": "https://other.test/api", "enabled": true}))).await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT, "{}", duplicate.text);
    let unsupported = api.send("POST", "/api/media/v1/settings/indexers", &[], Some(json!({"name": "N", "type": "newznab", "baseUrl": "https://other.test/api"}))).await;
    assert_eq!(unsupported.status, StatusCode::BAD_REQUEST);

    let tested = api.send("POST", &format!("/api/media/v1/settings/indexers/{indexer_id}/test"), &[], None).await;
    assert_eq!(tested.status, StatusCode::OK);
    assert!(tested.text.contains(r#""healthy":true"#), "{}", tested.text);
    // Updating without a key keeps the stored key; it is still never shown.
    let updated = api
        .send("PUT", &format!("/api/media/v1/settings/indexers/{indexer_id}"), &[], Some(json!({"name": "Fixture", "type": "torznab", "baseUrl": "https://indexer.test/api2", "enabled": true})))
        .await;
    assert_eq!((updated.status, updated.json()["hasApiKey"].as_bool(), updated.json()["baseUrl"].as_str()), (StatusCode::OK, Some(true), Some("https://indexer.test/api2")));
    let listed = api.get("/api/media/v1/settings/indexers").await;
    assert!(listed.json()["items"].as_array().unwrap().len() == 1 && !listed.text.contains("top-secret"), "{}", listed.text);

    let request = api.send("POST", "/api/media/v1/requests", &[], Some(movie_body("99", "Fixture Movie"))).await.json();
    let request_id = request["id"].as_str().unwrap().to_string();
    let none_yet = api.get(&format!("/api/media/v1/requests/{request_id}/releases")).await;
    assert_eq!(none_yet.status, StatusCode::NOT_FOUND);
    let search = api.send("POST", &format!("/api/media/v1/requests/{request_id}/releases/search"), &[], None).await;
    assert_eq!(search.status, StatusCode::OK, "{}", search.text);
    for secret in ["apikey", "hidden", "indexer.test", "downloadUrl", "top-secret"] {
        assert!(!search.text.contains(secret), "search response exposed {secret}: {}", search.text);
    }
    let release_search = search.json();
    assert_eq!(release_search["items"].as_array().unwrap().len(), 1);
    assert_eq!((release_search["items"][0]["decision"]["accepted"].as_bool(), release_search["items"][0]["parsed"]["Title"].as_str()), (Some(true), Some("Fixture Movie")));
    assert_eq!(release_search["indexers"][0]["resultCount"], 1);
    let candidate_id = release_search["items"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(api.get(&format!("/api/media/v1/requests/{request_id}")).await.json()["status"], "searching");
    // The catalog's ids were remembered at search time.
    assert_eq!(api.get(&format!("/api/media/v1/requests/{request_id}")).await.json()["externalIds"]["imdb"], "tt11280740");
    let latest = api.get(&format!("/api/media/v1/requests/{request_id}/releases")).await;
    assert!(latest.status == StatusCode::OK && latest.text.contains("Fixture Movie") && !latest.text.contains("hidden"), "{}", latest.text);

    let selected = api.send("POST", &format!("/api/media/v1/requests/{request_id}/releases/{candidate_id}/select"), &[("X-Actor-ID", "user:picker")], None).await;
    assert_eq!(selected.status, StatusCode::ACCEPTED, "{}", selected.text);
    assert!(!selected.text.contains("apikey") && !selected.text.contains("hidden"), "{}", selected.text);
    let selection = selected.json();
    let job_id = selection["job"]["id"].as_str().unwrap().to_string();
    assert_eq!(selected.header("location"), format!("/api/media/v1/jobs/{job_id}"));
    assert_eq!((selection["request"]["status"].as_str(), selection["job"]["status"].as_str(), selection["job"]["type"].as_str()), (Some("release_selected"), Some("pending"), Some("acquire_release")));
    let wrong = api.send("POST", &format!("/api/media/v1/requests/{request_id}/releases/unknown/select"), &[], None).await;
    assert_eq!(wrong.status, StatusCode::NOT_FOUND);

    let jobs = api.get(&format!("/api/media/v1/jobs?requestId={request_id}")).await;
    assert!(jobs.status == StatusCode::OK && jobs.text.contains(&job_id) && jobs.header("cache-control") == "no-store");
    let job = api.get(&format!("/api/media/v1/jobs/{job_id}")).await;
    assert_eq!((job.status, job.json()["payload"]["candidateId"].as_str().map(str::to_string)), (StatusCode::OK, Some(candidate_id.clone())));

    // A download with private state: only the public projection is served.
    let (mut download, _) = api.service.prepare_torrent_acquisition(&request_id, &candidate_id).await.unwrap();
    download.metainfo = b"private-metainfo".to_vec();
    download.download_path = "/data/torrents/private".into();
    download.total_bytes = 1_000;
    download.completed_bytes = 250;
    let files = vec![DownloadFile { id: "f".into(), download_id: download.id.clone(), path: "Fixture.Movie.mkv".into(), length: 1_000, completed_bytes: 250, selected: true }];
    api.service.mark_download_state(download.clone(), Some(files), DownloadState::Downloading, "").await.unwrap();
    let downloads = api.get(&format!("/api/media/v1/downloads?requestId={request_id}")).await;
    assert_eq!((downloads.status, downloads.header("cache-control")), (StatusCode::OK, "no-store"));
    assert!(downloads.text.contains(&download.id) && downloads.text.contains(r#""progress":0.25"#) && downloads.text.contains(r#""engine":"torrent""#), "{}", downloads.text);
    let single = api.get(&format!("/api/media/v1/downloads/{}", download.id)).await;
    for reply in [&downloads, &single] {
        for secret in ["private-metainfo", "/data/torrents", "apikey", "hidden", "metainfo", "downloadPath"] {
            assert!(!reply.text.contains(secret), "download response exposed {secret}: {}", reply.text);
        }
    }
    assert_eq!(single.json()["files"][0]["path"], "Fixture.Movie.mkv");
    // Events carry no secrets either.
    let events = serde_json::to_string(&api.service.list_events(0, 1000).await.unwrap()).unwrap();
    for secret in ["top-secret", "hidden", "private-metainfo", "/data/torrents"] {
        assert!(!events.contains(secret), "events exposed {secret}");
    }

    let deleted = api.send("DELETE", &format!("/api/media/v1/settings/indexers/{indexer_id}"), &[], None).await;
    assert_eq!((deleted.status, deleted.text.as_str()), (StatusCode::OK, r#"{"deleted":true}"#));
    assert_eq!(api.send("DELETE", &format!("/api/media/v1/settings/indexers/{indexer_id}"), &[], None).await.status, StatusCode::NOT_FOUND);
    let _ = &api.store;
}

#[tokio::test]
async fn tmdb_settings_never_return_the_token() {
    let tmdb_server = testserver::serve(|path, _| match path {
        "/authentication" => Some((200, r#"{"success":true}"#.into())),
        _ => None,
    })
    .await;
    let base_url = tmdb_server.base_url.clone();
    let api = api_with(move |store| {
        let provider = Arc::new(tmdb::Provider::new(store.clone(), "", "en-US").with_base_url(&base_url));
        (plain_service(store), Some(provider))
    })
    .await;
    let initial = api.get("/api/media/v1/settings/tmdb").await;
    assert_eq!((initial.status, initial.text.as_str(), initial.header("cache-control")), (StatusCode::OK, r#"{"configured":false,"managed":false,"source":"none"}"#, "no-store"));
    let untested = api.send("POST", "/api/media/v1/settings/tmdb/test", &[], None).await;
    assert_eq!((untested.status, untested.error_code().as_str()), (StatusCode::SERVICE_UNAVAILABLE, "not_configured"));

    let saved = api.send("PUT", "/api/media/v1/settings/tmdb", &[], Some(json!({"token": " token-value "}))).await;
    assert_eq!((saved.status, saved.header("cache-control")), (StatusCode::OK, "no-store"), "{}", saved.text);
    assert_eq!(saved.text, r#"{"configured":true,"managed":false,"source":"settings"}"#);
    assert_eq!(tmdb_server.seen.lock().unwrap().last().unwrap().authorization, "Bearer token-value");
    assert_eq!(api.store.setting(tmdb::TOKEN_SETTING.to_string()).await.unwrap(), "token-value");
    let tested = api.send("POST", "/api/media/v1/settings/tmdb/test", &[], None).await;
    assert!(tested.status == StatusCode::OK && !tested.text.contains("token-value"), "{}", tested.text);
    assert_eq!(api.send("PUT", "/api/media/v1/settings/tmdb", &[], Some(json!({"token": "x", "extra": 1}))).await.status, StatusCode::BAD_REQUEST);
    let removed = api.send("DELETE", "/api/media/v1/settings/tmdb", &[], None).await;
    assert_eq!(removed.text, r#"{"configured":false,"managed":false,"source":"none"}"#);

    // Without a provider the routes answer like an unconfigured backend.
    let bare = api_with(|store| (plain_service(store), None)).await;
    assert_eq!(bare.get("/api/media/v1/settings/tmdb").await.text, r#"{"configured":false,"managed":false,"source":"none"}"#);
    assert_eq!(bare.send("PUT", "/api/media/v1/settings/tmdb", &[], Some(json!({"token": "x"}))).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(bare.get("/api/media/v1/catalog/search?q=x").await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(bare.get("/api/media/v1/catalog/source").await.status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn catalog_browse_routes_and_request_enrichment() {
    let api = api().await;
    let created = api.send("POST", "/api/media/v1/requests", &[], Some(movie_body("335984", "Blade Runner 2049"))).await.json();
    let request_id = created["id"].as_str().unwrap().to_string();

    let discovered = api.get("/api/media/v1/catalog/discover?type=movie&limit=2").await;
    assert_eq!(discovered.status, StatusCode::OK, "{}", discovered.text);
    let items = discovered.json()["items"].clone();
    assert_eq!((items[0]["media"]["id"].as_str(), items[0]["requestId"].as_str()), (Some("335984"), Some(request_id.as_str())));
    assert_eq!((items[1]["media"]["source"].as_str(), items[1]["media"]["id"].as_str()), (Some("imdb"), Some("tt0133093")));
    assert!(items[1].get("requestId").is_none());
    assert_eq!(items[0]["inLibrary"], false);

    api.send("DELETE", &format!("/api/media/v1/requests/{request_id}"), &[], None).await;
    let after_cancel = api.get("/api/media/v1/catalog/discover?type=movie").await.json();
    assert!(after_cancel["items"][0].get("requestId").is_none(), "a cancelled request still enriched the result");

    let searched = api.get("/api/media/v1/catalog/search?q=matrix&type=tv&limit=7").await.json();
    assert_eq!((searched["items"][0]["title"].as_str(), searched["items"][0]["media"]["type"].as_str()), (Some("found matrix (7)"), Some("tv")));
    assert_eq!(api.get("/api/media/v1/catalog/search?q=matrix").await.json()["items"][0]["media"]["type"], "movie");
    assert_eq!(api.get("/api/media/v1/catalog/search?q=%20").await.text, r#"{"items":[]}"#);

    let details = api.get("/api/media/v1/catalog/tv/95396").await;
    assert_eq!(details.status, StatusCode::OK, "{}", details.text);
    assert_eq!((details.json()["title"].as_str(), details.json()["seasons"][0]["episodeCount"].as_i64(), details.json()["externalIds"]["imdb"].as_str()), (Some("Severance"), Some(9), Some("tt11280740")));
    let by_imdb = api.get("/api/media/v1/catalog/tv/tt11280740").await;
    assert_eq!((by_imdb.status, by_imdb.json()["media"]["source"].as_str()), (StatusCode::OK, Some("imdb")));
    assert_eq!(api.get("/api/media/v1/catalog/movie/404").await.status, StatusCode::NOT_FOUND);

    // An episode request (made through the keyless catalog) marks its episode.
    let episode = api
        .send("POST", "/api/media/v1/requests", &[], Some(json!({"media": {"source": "imdb", "type": "tv", "id": "tt11280740"}, "title": "Severance", "scope": {"kind": "episode", "season": 1, "episode": 2}, "qualityProfile": "1080p", "requestedBy": "u"})))
        .await;
    assert_eq!(episode.status, StatusCode::CREATED, "{}", episode.text);
    let episode_id = episode.json()["id"].as_str().unwrap().to_string();
    assert_eq!(episode.json()["externalIds"], json!({"imdb": "tt11280740"}));
    let season = api.get("/api/media/v1/catalog/tv/tt11280740/seasons/1").await;
    assert_eq!(season.status, StatusCode::OK, "{}", season.text);
    let episodes = season.json()["episodes"].clone();
    assert_eq!((season.json()["number"].as_i64(), episodes.as_array().unwrap().len()), (Some(1), 3));
    assert_eq!(episodes[1]["requestId"].as_str(), Some(episode_id.as_str()));
    assert!(episodes[0].get("requestId").is_none());
    assert_eq!(api.get("/api/media/v1/catalog/tv/95396/seasons/0").await.status, StatusCode::OK);
}

#[tokio::test]
async fn catalog_browse_rejects_invalid_paths() {
    let api = api().await;
    for path in [
        "/api/media/v1/catalog/discover",
        "/api/media/v1/catalog/discover?type=book",
        "/api/media/v1/catalog/search?q=x&type=book",
        "/api/media/v1/catalog/book/1",
        "/api/media/v1/catalog/movie/0",
        "/api/media/v1/catalog/movie/-1",
        "/api/media/v1/catalog/movie/abc",
        "/api/media/v1/catalog/movie/tt",
        "/api/media/v1/catalog/movie/tt12ab",
        "/api/media/v1/catalog/tv/1/seasons/-1",
        "/api/media/v1/catalog/tv/1/seasons/x",
        "/api/media/v1/catalog/tv/abc/seasons/1",
    ] {
        let reply = api.get(path).await;
        assert_eq!((reply.status, reply.error_code().as_str()), (StatusCode::BAD_REQUEST, "invalid_request"), "{path}: {}", reply.text);
    }
}

#[tokio::test]
async fn built_in_indexer_routes_and_closed_gate() {
    let gate = TestGate::closed();
    gate.set_closed("WireGuard tunnel is down");
    let flow_gate = gate.clone();
    let cinemeta_server = testserver::serve(|_, _| None).await;
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let tmdb = Arc::new(tmdb::Provider::new(store.clone(), "", "en-US"));
    let catalog = Arc::new(ActiveCatalog::new(tmdb.clone(), Arc::new(cinemeta::Client::new(&cinemeta_server.base_url))));
    let service = Service::new(store.clone(), Some(catalog.clone()), Some(Arc::new(ReleaseFlow::new(flow_gate))), Bus::new());
    service.seed_builtin_indexers().await.unwrap();
    let router = router(HttpState {
        library: None,
        watch: None,
        service: service.clone(),
        tmdb: Some(tmdb),
        catalog: Some(catalog),
        shutdown: Default::default(),
    });
    let api = Api { _directory: directory, store, service, router, shutdown: Default::default() };

    assert_eq!(api.get("/api/media/v1/catalog/source").await.text, r#"{"source":"imdb"}"#);
    let builtin = api.get("/api/media/v1/settings/indexers/builtin").await;
    assert_eq!((builtin.status, builtin.header("cache-control")), (StatusCode::OK, "no-store"));
    let listed = builtin.json()["items"].clone();
    let ids: Vec<&str> = listed.as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 5);
    for id in ["builtin-apibay", "builtin-yts", "builtin-eztv", "builtin-torrents-csv", "builtin-knaben"] {
        assert!(ids.contains(&id), "{id} missing from {ids:?}");
    }
    assert!(listed.as_array().unwrap().iter().all(|item| item["enabled"] == false && item["type"] == "builtin" && item["hasApiKey"] == false));
    // They are part of the general indexer list as well.
    assert_eq!(api.get("/api/media/v1/settings/indexers").await.json()["items"].as_array().unwrap().len(), 5);

    let disabled = api.send("PUT", "/api/media/v1/settings/indexers/builtin/yts", &[], Some(json!({"enabled": false}))).await;
    assert_eq!((disabled.status, disabled.json()["enabled"].as_bool(), disabled.json()["id"].as_str()), (StatusCode::OK, Some(false), Some("builtin-yts")));
    let enabled = api.send("PUT", "/api/media/v1/settings/indexers/builtin/builtin-yts", &[], Some(json!({"enabled": true}))).await;
    assert_eq!(enabled.json()["enabled"], true);
    assert_eq!(api.send("PUT", "/api/media/v1/settings/indexers/builtin/unknown", &[], Some(json!({"enabled": false}))).await.status, StatusCode::NOT_FOUND);
    assert_eq!(api.send("PUT", "/api/media/v1/settings/indexers/builtin/yts", &[], Some(json!({}))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(api.send("PUT", "/api/media/v1/settings/indexers/builtin/yts", &[], Some(json!({"enabled": true, "baseUrl": "https://evil.test"}))).await.status, StatusCode::BAD_REQUEST);
    // Built-ins cannot be edited or deleted through the generic routes.
    let edit = api.send("PUT", "/api/media/v1/settings/indexers/builtin-yts", &[], Some(json!({"name": "X", "type": "torznab", "baseUrl": "https://evil.test/api", "enabled": true}))).await;
    assert_eq!((edit.status, edit.error_code().as_str()), (StatusCode::CONFLICT, "conflict"), "{}", edit.text);
    assert_eq!(api.send("DELETE", "/api/media/v1/settings/indexers/builtin-yts", &[], None).await.status, StatusCode::CONFLICT);

    // Gate closed: the test reports the reason, a search is refused and the
    // request does not change state.
    let health = api.send("POST", "/api/media/v1/settings/indexers/builtin/yts/test", &[], None).await;
    assert_eq!((health.status, health.json()["healthy"].as_bool(), health.json()["error"].as_str()), (StatusCode::OK, Some(false), Some("WireGuard tunnel is down")));
    let request = api
        .send("POST", "/api/media/v1/requests", &[], Some(json!({"media": {"source": "imdb", "type": "movie", "id": "tt0133093"}, "title": "The Matrix", "scope": {"kind": "movie"}, "qualityProfile": "1080p", "requestedBy": "u"})))
        .await
        .json();
    let request_id = request["id"].as_str().unwrap();
    let refused = api.send("POST", &format!("/api/media/v1/requests/{request_id}/releases/search"), &[], None).await;
    assert_eq!((refused.status, refused.text.as_str()), (StatusCode::SERVICE_UNAVAILABLE, r#"{"error":{"code":"vpn_unavailable","message":"WireGuard tunnel is down"}}"#));
    assert_eq!(api.get(&format!("/api/media/v1/requests/{request_id}")).await.json()["status"], "requested");

    // With every indexer disabled, search reports that nothing is configured.
    for id in ["apibay", "yts", "eztv", "torrents-csv", "knaben"] {
        api.send("PUT", &format!("/api/media/v1/settings/indexers/builtin/{id}"), &[], Some(json!({"enabled": false}))).await;
    }
    gate.set_open();
    let unconfigured = api.send("POST", &format!("/api/media/v1/requests/{request_id}/releases/search"), &[], None).await;
    assert_eq!((unconfigured.status, unconfigured.error_code().as_str()), (StatusCode::SERVICE_UNAVAILABLE, "not_configured"));
}

#[tokio::test]
async fn events_stream_replays_then_follows_live_events() {
    let api = api().await;
    let first = api.send("POST", "/api/media/v1/requests", &[], Some(movie_body("1", "First"))).await.json();
    api.send("POST", "/api/media/v1/requests", &[], Some(movie_body("2", "Second"))).await;

    let request = Request::builder().uri("/api/media/v1/events?after=1").header("Last-Event-ID", "0").body(Body::empty()).unwrap();
    let response = api.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("content-type").unwrap(), "text/event-stream");
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-cache");
    let mut body = response.into_body();
    let mut next = async || {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.expect("an event arrives").expect("stream is open").unwrap();
        String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
    };
    // Replay: only the event after sequence 1.
    let replayed = next().await;
    assert!(replayed.starts_with("id: 2\nevent: request.created\ndata: {") && replayed.ends_with("}\n\n"), "{replayed:?}");
    let envelope: Value = serde_json::from_str(replayed.lines().nth(2).unwrap().strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!((envelope["sequence"].as_i64(), envelope["type"].as_str(), envelope["payload"]["title"].as_str()), (Some(2), Some("request.created"), Some("Second")));

    // Live: a cancellation shows up without reconnecting.
    api.service.cancel_request(first["id"].as_str().unwrap(), "user:test", "").await.unwrap();
    let live = next().await;
    assert!(live.starts_with("id: 3\nevent: request.cancelled\ndata: {"), "{live:?}");
    assert_eq!(live.matches('\n').count(), 4, "one event is exactly three lines and a blank line: {live:?}");

    // Shutdown ends the stream.
    api.shutdown.cancel();
    let end = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.expect("the stream ends on shutdown");
    assert!(end.is_none());
}

struct EpisodeLibrary;

#[async_trait]
impl crate::CatalogLibrary for EpisodeLibrary {
    async fn annotate(&self, mut payload: Value) -> Value {
        if let Some(episodes) = payload["episodes"].as_array_mut() {
            episodes[0]["inLibrary"] = json!(true);
        }
        payload
    }
}

const MONITORS: &str = "/api/media/v1/requests/monitors";

fn follow_body() -> Value {
    json!({"media":{"source":"tmdb","type":"tv","id":"95396"},"qualityProfile":"1080p"})
}

#[tokio::test]
async fn monitor_new_episodes_respects_dates_library_cancel_and_restart() {
    let api = api().await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let m = api.send("POST", MONITORS, &[], Some(follow_body())).await.json();
    let id = m["id"].as_str().unwrap();
    let path = format!("{MONITORS}/{id}");
    let duplicate = api.send("POST", MONITORS, &[], Some(follow_body())).await.json();
    assert_eq!(duplicate["id"], id);
    assert_eq!(api.get("/api/media/v1/catalog/tv/tt11280740").await.json()["monitors"][0]["id"], id);
    let restored = open_store(api._directory.path()).await;
    assert_eq!(restored.monitors().await.unwrap()[0].id, id);
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    let snapshot = api.get("/api/media/v1/activity").await;
    assert!(!snapshot.text.contains("passkey") && !snapshot.text.contains("apikey"));
    let data = snapshot.json();
    assert_eq!(data["monitors"][0]["matched"], 1);
    let requests = data["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["scope"]["episode"], 2);
    assert_eq!(requests[0]["status"], "release_selected");
    assert_eq!(data["jobs"][0]["type"], JOB_TYPE_ACQUIRE_RELEASE);
    api.service.cancel_request(requests[0]["id"].as_str().unwrap(), "user:test", "").await.unwrap();
    assert_eq!(api.send("POST", &format!("{path}/check"), &[], None).await.status, StatusCode::OK);
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    assert_eq!(api.service.list_requests(20).await.unwrap().len(), 1);
    assert_eq!(api.send("DELETE", &path, &[], None).await.status, StatusCode::OK);
    assert!(restored.monitors().await.unwrap().is_empty());
}

#[tokio::test]
async fn monitor_season_waits_for_release_then_preserves_manual_choice() {
    let api = api_with(|store| {
        (
            Service::new(
                store.clone(),
                Some(Arc::new(FakeCatalog)),
                Some(Arc::new(FixtureSearcher { releases: 0, ..Default::default() })),
                Bus::new(),
            ),
            None,
        )
    })
    .await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let mut body = follow_body();
    body["season"] = json!(1);
    let m = api.send("POST", MONITORS, &[], Some(body)).await.json();
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    assert!(api.service.list_requests(20).await.unwrap().is_empty());
    let service = Service::new(api.store.clone(), Some(Arc::new(FakeCatalog)), Some(Arc::new(SecretSearcher)), Bus::new());
    service.set_download_settings(DownloadSettings { release_picker: ReleasePicker::Manual }).await.unwrap();
    service.check_due(&EpisodeLibrary).await.unwrap();
    assert!(service.list_requests(20).await.unwrap().is_empty(), "honors next check");
    service.check_now(m["id"].as_str().unwrap(), None).await.unwrap();
    service.check_due(&EpisodeLibrary).await.unwrap();
    let requests = service.list_requests(20).await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].status, RequestStatus::Searching);
    assert_eq!(service.latest_request_release_search(&requests[0].id).await.unwrap().items.len(), 1);
    assert!(service.list_jobs("", 20).await.unwrap().is_empty());
}

#[tokio::test]
async fn monitor_rejects_bad_scopes_and_does_not_duplicate_a_movie_request() {
    let api = api().await;
    let mut body = follow_body();
    body["season"] = json!(99);
    assert_eq!(api.send("POST", MONITORS, &[], Some(body.clone())).await.status, StatusCode::BAD_REQUEST);
    body["media"]["type"] = json!("movie");
    assert_eq!(api.send("POST", MONITORS, &[], Some(body.clone())).await.status, StatusCode::BAD_REQUEST);
    body["season"] = Value::Null;
    let m = api.send("POST", MONITORS, &[], Some(body)).await;
    assert_eq!(m.status, StatusCode::OK);
    api.service.create_request(movie_command("95396", "Fixture")).await.unwrap();
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    assert_eq!(api.service.monitors().await.unwrap()[0].summary, "Up to date");
    assert_eq!(api.service.list_requests(20).await.unwrap().len(), 1);
}

#[tokio::test]
async fn monitor_upgrades_only_its_own_completed_fallback_once() {
    struct OwnedMovie;
    #[async_trait]
    impl crate::CatalogLibrary for OwnedMovie {
        async fn annotate(&self, mut payload: Value) -> Value {
            payload["inLibrary"] = json!(true);
            payload
        }
    }
    let service_for = |store: &Store, resolution: &str| {
        let searcher =
            FixtureSearcher { parsed: ParsedRelease { resolution: resolution.into(), ..Default::default() }, ..Default::default() };
        Service::new(store.clone(), Some(Arc::new(FakeCatalog)), Some(Arc::new(searcher)), Bus::new())
    };
    let api = api_with(|store| (service_for(store, "720p"), None)).await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let mut body = follow_body();
    body["media"]["type"] = json!("movie");
    let m = api.send("POST", MONITORS, &[], Some(body)).await.json();
    let id = m["id"].as_str().unwrap();
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    // Simulate the library scanner finishing the first import.
    api.store
        .call(|db| {
            db.conn.execute("UPDATE media_requests SET status='available'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    let full = service_for(&api.store, "1080p");
    full.check_now(id, None).await.unwrap();
    full.check_due(&OwnedMovie).await.unwrap();
    assert_eq!(full.list_requests(20).await.unwrap().len(), 1, "off by default");
    let path = format!("{MONITORS}/{id}/check?upgrades=true");
    assert_eq!(api.send("POST", &path, &[], None).await.json()["upgrades"], true);
    api.service.check_due(&OwnedMovie).await.unwrap();
    assert_eq!(full.list_requests(20).await.unwrap().len(), 1, "ignore another 720p");
    for _ in 0..2 {
        full.check_now(id, None).await.unwrap();
        full.check_due(&OwnedMovie).await.unwrap();
    }
    let requests = full.list_requests(20).await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests.iter().filter(|r| r.quality_profile == "1080p-only").count(), 1);
}

#[tokio::test]
async fn monitor_waits_for_the_requested_quality() {
    let service_for = |store: &Store, code: Option<&str>| {
        let reasons = code.map(|code| DecisionReason { code: code.into(), kind: REASON_SCORE.into(), ..Default::default() }).into_iter().collect();
        let searcher = FixtureSearcher { reasons, ..Default::default() };
        Service::new(store.clone(), Some(Arc::new(FakeCatalog)), Some(Arc::new(searcher)), Bus::new())
    };
    let api = api_with(|store| (service_for(store, Some(REASON_LOWER_RESOLUTION)), None)).await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let m = api.send("POST", MONITORS, &[], Some(follow_body())).await.json();
    let id = m["id"].as_str().unwrap();
    api.service.check_due(&EpisodeLibrary).await.unwrap();
    assert!(api.service.monitors().await.unwrap()[0].summary.starts_with("Waiting for a match"));
    for (code, requests) in [(Some(REASON_UNKNOWN_RESOLUTION), 0), (None, 1)] {
        let service = service_for(&api.store, code);
        service.check_now(id, None).await.unwrap();
        service.check_due(&EpisodeLibrary).await.unwrap();
        assert_eq!(service.list_requests(20).await.unwrap().len(), requests, "{code:?}");
    }
}

#[tokio::test]
async fn monitor_waits_for_vpn_and_never_treats_an_unavailable_library_as_empty() {
    struct Offline;
    #[async_trait]
    impl crate::CatalogLibrary for Offline {
        async fn annotate(&self, payload: Value) -> Value {
            payload
        }
        async fn checked_availability(&self, _: Value) -> AppResult<Value> {
            Err(AppError::invalid("library unavailable"))
        }
    }
    let api = api().await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let m = api.send("POST", MONITORS, &[], Some(follow_body())).await.json();
    api.service.check_due(&Offline).await.unwrap();
    assert!(api.service.list_requests(20).await.unwrap().is_empty());
    assert!(api.service.monitors().await.unwrap()[0].summary.contains("failed"));
    let service = Service::new(
        api.store.clone(),
        Some(Arc::new(FakeCatalog)),
        Some(Arc::new(ReleaseFlow::new(TestGate::closed()))),
        Bus::new(),
    );
    service.check_now(m["id"].as_str().unwrap(), None).await.unwrap();
    service.check_due(&EpisodeLibrary).await.unwrap();
    let waiting = service.monitors().await.unwrap().remove(0);
    assert_eq!(waiting.summary, "Waiting for VPN");
    assert_eq!(waiting.next_check - waiting.last_check.unwrap(), chrono::Duration::minutes(5));
    assert!(service.list_requests(20).await.unwrap().is_empty());
}

#[tokio::test]
async fn monitor_worker_wakes_and_sends_only_new_matches_to_remote() {
    struct Empty;
    #[async_trait]
    impl crate::CatalogLibrary for Empty {
        async fn annotate(&self, payload: Value) -> Value {
            payload
        }
    }
    let api = api().await;
    api.service.create_indexer(torznab_command("Fixture")).await.unwrap();
    let stream = Request::get("/api/media/v1/events?live=monitors").body(Body::empty()).unwrap();
    let mut body = api.router.clone().oneshot(stream).await.unwrap().into_body();
    let worker = tokio::spawn(api.service.clone().run_monitors(Arc::new(Empty), api.shutdown.clone()));
    api.service.create_request(movie_command("10", "Unrelated")).await.unwrap();
    let mut input = follow_body();
    input["season"] = json!(1);
    let response = api.send("POST", MONITORS, &[], Some(input)).await;
    assert_eq!(response.status, StatusCode::OK);
    for expected in [1, 2] {
        let frame = tokio::time::timeout(Duration::from_secs(3), body.frame()).await.unwrap().unwrap().unwrap();
        let data = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
        assert!(data.contains("event: request.created"));
        let event: Value = serde_json::from_str(data.lines().nth(2).unwrap().strip_prefix("data: ").unwrap()).unwrap();
        assert_eq!(event["payload"]["scope"]["episode"], expected);
        assert_eq!(event["payload"]["title"], "Severance");
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while api.service.monitors().await.unwrap()[0].matched != 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    api.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
    assert_eq!(api.service.list_requests(20).await.unwrap().len(), 3);
}
