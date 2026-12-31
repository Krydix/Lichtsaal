use std::{collections::HashMap, sync::Arc, time::{Duration, Instant}};

use axum::{Router, extract::Query, http::StatusCode, response::IntoResponse, routing::get};
use releasekit::indexers::{self, StaticIndexer};

use super::*;
use crate::{app::*, testutil::*};

const FEED_HEAD: &str = r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#;

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{address}/api")
}

fn xml(body: String) -> axum::response::Response {
    ([("content-type", "application/rss+xml")], body).into_response()
}

fn torznab(id: &str, name: &str, base_url: &str, api_key: &str) -> IndexerConfiguration {
    let now = chrono::Utc::now();
    IndexerConfiguration {
        id: id.into(),
        name: name.into(),
        indexer_type: INDEXER_TYPE_TORZNAB.into(),
        base_url: base_url.into(),
        api_key: api_key.into(),
        has_api_key: !api_key.is_empty(),
        enabled: true,
        created_at: now,
        updated_at: now,
    }
}

fn builtin(provider: &str) -> IndexerConfiguration {
    IndexerConfiguration { indexer_type: INDEXER_TYPE_BUILTIN.into(), base_url: String::new(), ..torznab(&format!("builtin-{provider}"), provider, "", "") }
}

fn movie_query(title: &str, tmdb: &str, profile: &str, year: i32) -> ReleaseSearchQuery {
    let mut request = blank_request();
    request.media = MediaRef::new("tmdb", MediaType::Movie, tmdb);
    request.external_ids = ExternalIds::from([("tmdb".into(), tmdb.into())]);
    request.title = title.into();
    request.quality_profile = profile.into();
    ReleaseSearchQuery { request, year }
}

#[tokio::test]
async fn search_parses_scores_explains_and_sorts_candidates() {
    let base = serve(Router::new().route(
        "/api",
        get(|Query(parameters): Query<HashMap<String, String>>| async move {
            if parameters.get("apikey").map(String::as_str) != Some("secret") {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            if parameters.get("t").map(String::as_str) == Some("caps") {
                return ([("content-type", "application/xml")], r#"<caps><searching><search available="yes" /><movie-search available="yes" supportedParams="q" /></searching></caps>"#).into_response();
            }
            xml(format!(
                r#"{FEED_HEAD}
                <item><title>Blade.Runner.2049.2017.1080p.BluRay.x265-GROUP</title><guid>good</guid><link>https://indexer.test/good?passkey=hidden</link><size>12000000000</size><pubDate>Wed, 04 Oct 2017 10:00:00 +0000</pubDate><torznab:attr name="seeders" value="42" /></item>
                <item><title>Blade.Runner.2049.2017.2160p.WEB-DL.x265-GROUP</title><guid>wrong-quality</guid><link>https://indexer.test/4k</link><torznab:attr name="seeders" value="100" /></item>
                <item><title>Blade.Runner.1982.1080p.BluRay.x264-GROUP</title><guid>wrong-title</guid><link>https://indexer.test/wrong</link><torznab:attr name="seeders" value="200" /></item>
                </channel></rss>"#
            ))
        }),
    ))
    .await;
    let flow = ReleaseFlow::new(TestGate::open());
    let configuration = torznab("indexer-1", "Fixture", &base, "secret");
    flow.validate_indexer(&configuration).unwrap();
    flow.test_indexer(&configuration).await.unwrap();
    let result = flow.search(std::slice::from_ref(&configuration), &movie_query("Blade Runner 2049", "335984", "1080p", 2017)).await.unwrap();
    assert_eq!(result.indexers.len(), 1);
    assert_eq!((result.indexers[0].result_count, result.indexers[0].error.as_str()), (3, ""));
    assert_eq!(result.items.len(), 3);
    let best = &result.items[0];
    assert!(best.decision.accepted, "{:?}", best.decision);
    assert_eq!((best.parsed.title.as_str(), best.parsed.kind.as_str(), best.parsed.year), ("Blade Runner 2049", "movie", 2017));
    assert_eq!((best.indexer_id.as_str(), best.indexer_name.as_str(), best.guid.as_str(), best.seeders, best.size), ("indexer-1", "Fixture", "good", 42, 12_000_000_000));
    assert!(best.published_at.is_some());
    assert!(!best.download_url.is_empty(), "server-side download URL was not retained");
    assert!(best.decision.reasons.iter().any(|reason| reason.code == "swarm_seeders" && reason.points == 42));
    assert!(!result.items[1].decision.accepted && !result.items[2].decision.accepted);
    assert!(result.items[2].decision.reasons.iter().any(|reason| reason.code == "title_mismatch" && reason.kind == "rejection"));
    // Ids are assigned by the application service, not here.
    assert!(best.id.is_empty() && result.id.is_empty());
    // The public representation exposes neither link nor download URL.
    let public = serde_json::to_string(&result).unwrap();
    assert!(!public.contains("hidden") && !public.contains("indexer.test"), "{public}");
}

#[tokio::test]
async fn search_reports_partial_indexer_failure_without_secrets() {
    let broken = serve(Router::new().route("/api", get(|| async { (StatusCode::UNAUTHORIZED, "credential secret rejected") }))).await;
    let flow = ReleaseFlow::new(TestGate::open());
    let configurations = [torznab("broken", "Broken", &broken, "secret"), torznab("invalid", "Invalid", "ftp://user:secret@indexer.test/api?x=1", "secret")];
    let result = flow.search(&configurations, &movie_query("Movie", "1", "any", 0)).await.unwrap();
    assert!(result.items.is_empty());
    assert_eq!(result.indexers.iter().map(|status| status.indexer_name.as_str()).collect::<Vec<_>>(), ["Broken", "Invalid"]);
    for status in &result.indexers {
        assert!(!status.error.is_empty() && !status.error.contains("secret"), "{status:?}");
        assert_eq!(status.result_count, 0);
    }
    assert!(matches!(flow.search(&[], &movie_query("Movie", "1", "any", 0)).await, Err(AppError::NotConfigured)));
    assert_eq!(redact_secret("failed with key=secret", "secret"), "failed with key=[redacted]");
}

#[tokio::test]
async fn search_returns_fast_results_without_waiting_for_a_slow_indexer() {
    let fast = serve(Router::new().route(
        "/api",
        get(|| async {
            xml(format!(
                r#"{FEED_HEAD}<item><title>Arrival.2016.1080p.WEB-DL.x265-GROUP</title><guid>fast</guid><link>magnet:?xt=urn:btih:0123456789012345678901234567890123456789</link><torznab:attr name="seeders" value="30" /></item></channel></rss>"#
            ))
        }),
    ))
    .await;
    let slow = serve(Router::new().route("/api", get(|| async { tokio::time::sleep(Duration::from_secs(30)).await }))).await;
    let flow = ReleaseFlow::new(TestGate::open()).with_search_timeout(Duration::from_secs(5)).with_fast_result_grace(Duration::from_millis(40));
    let started = Instant::now();
    let result = flow
        .search(&[torznab("slow", "1337x", &slow, ""), torznab("fast", "TheRARBG", &fast, "")], &movie_query("Arrival", "329865", "1080p", 2016))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "search waited {:?} for the slow indexer", started.elapsed());
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].indexer_name, "TheRARBG");
    assert_eq!(result.items[0].info_hash, "0123456789012345678901234567890123456789");
    assert!(result.items[0].download_url.starts_with("magnet:"));
    assert_eq!(result.indexers.len(), 2);
    assert_eq!(result.indexers[0].indexer_name, "1337x");
    assert_eq!(result.indexers[0].error, "was slower than the other sources and was left out");
    assert_eq!(result.indexers[1].result_count, 1);
}

#[tokio::test]
async fn a_fallback_does_not_cut_slower_sources_off() {
    let feed = |title: &'static str, wait: u64| {
        Router::new().route(
            "/api",
            get(move || async move {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                xml(format!(r#"{FEED_HEAD}<item><title>{title}</title><guid>{title}</guid><link>https://indexer.test/{wait}</link></item></channel></rss>"#))
            }),
        )
    };
    let fast = serve(feed("Example.Film.2020", 0)).await;
    let slow = serve(feed("Example.Film.2020.1080p.WEB-DL.x265-GROUP", 400)).await;
    let flow = ReleaseFlow::new(TestGate::open()).with_search_timeout(Duration::from_secs(10)).with_fast_result_grace(Duration::from_millis(20));
    let result = flow.search(&[torznab("fast", "Fast", &fast, ""), torznab("slow", "Slow", &slow, "")], &movie_query("Example Film", "1", "1080p", 2020)).await.unwrap();
    assert_eq!(result.items.iter().map(|item| (item.indexer_name.as_str(), item.decision.accepted)).collect::<Vec<_>>(), [("Slow", true), ("Fast", true)]);
}

#[tokio::test]
async fn search_bounds_the_wait_when_no_indexer_finds_results() {
    let slow = serve(Router::new().route("/api", get(|| async { tokio::time::sleep(Duration::from_secs(30)).await }))).await;
    let flow = ReleaseFlow::new(TestGate::open()).with_search_timeout(Duration::from_millis(40));
    let started = Instant::now();
    let result = flow.search(&[torznab("slow", "Slow", &slow, "")], &movie_query("Movie", "1", "any", 0)).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(result.indexers.len(), 1);
    assert!(result.indexers[0].error.contains("timed out"), "{:?}", result.indexers);
    assert_eq!(human(Duration::from_millis(40)), "40ms");
    assert_eq!(human(Duration::from_secs(12)), "12s");
    assert_eq!(human(Duration::from_millis(1_500)), "1.5s");
    assert_eq!(human(Duration::from_secs(90)), "1m30s");
}

fn release(title: &str, hash: &str, seeders: i32) -> indexers::Release {
    indexers::Release {
        id: title.into(),
        title: title.into(),
        guid: format!("guid-{title}"),
        download_url: format!("magnet:?xt=urn:btih:{hash}"),
        info_hash: hash.into(),
        seeders,
        ..Default::default()
    }
}

#[tokio::test]
async fn built_in_and_static_indexers_are_merged_deduplicated_and_ranked() {
    let hash_a = "a".repeat(40);
    let hash_b = "b".repeat(40);
    let yts = StaticIndexer { releases: vec![release("Arrival.2016.1080p.BluRay.x264-YTS", &hash_a, 10), release("Arrival.2016.720p.BluRay.x264-YTS", &hash_b, 500)], error: None };
    let apibay = StaticIndexer { releases: vec![release("Arrival 2016 1080p BluRay x264 YTS", &hash_a.to_uppercase(), 90), release("Arrival.2016.1080p.WEB-DL.x265-GRP", &"c".repeat(40), 5)], error: None };
    let failing = StaticIndexer { releases: Vec::new(), error: Some("upstream said no".into()) };
    let flow = ReleaseFlow::new(TestGate::open())
        .with_indexer("builtin-yts", Arc::new(yts))
        .with_indexer("builtin-apibay", Arc::new(apibay))
        .with_indexer("builtin-knaben", Arc::new(failing));
    let mut configurations = [builtin("yts"), builtin("apibay"), builtin("knaben")];
    configurations[0].name = "YTS".into();
    configurations[1].name = "The Pirate Bay".into();
    configurations[2].name = "Knaben".into();
    let result = flow.search(&configurations, &movie_query("Arrival", "329865", "1080p", 2016)).await.unwrap();

    assert_eq!(result.indexers.iter().map(|status| (status.indexer_name.as_str(), status.result_count)).collect::<Vec<_>>(), [("Knaben", 0), ("The Pirate Bay", 2), ("YTS", 2)]);
    assert!(result.indexers[0].error.contains("upstream said no"));
    // The shared info hash is kept once, from the first indexer by name.
    assert_eq!(result.items.len(), 3);
    assert_eq!(result.items.iter().filter(|item| item.info_hash.eq_ignore_ascii_case(&hash_a)).count(), 1);
    let shared = result.items.iter().find(|item| item.info_hash.eq_ignore_ascii_case(&hash_a)).unwrap();
    assert_eq!((shared.indexer_name.as_str(), shared.seeders), ("The Pirate Bay", 90));
    assert!(result.items.iter().all(|item| item.decision.accepted), "{:?}", result.items);
    // Accepted candidates are ordered by score, then seeders.
    let scores: Vec<i32> = result.items.iter().map(|item| item.decision.score).collect();
    assert!(scores.windows(2).all(|pair| pair[0] >= pair[1]), "{scores:?}");
    assert_eq!(result.items[0].title, "Arrival 2016 1080p BluRay x264 YTS");
}

#[tokio::test]
async fn closed_gate_blocks_every_indexer_request() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = hits.clone();
    let base = serve(Router::new().route(
        "/api",
        get(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { xml(format!("{FEED_HEAD}</channel></rss>")) }
        }),
    ))
    .await;
    let gate = TestGate::closed();
    gate.set_closed("WireGuard tunnel is down");
    let flow = ReleaseFlow::new(gate.clone());
    let configuration = torznab("indexer-1", "Fixture", &base, "");

    // Validation needs no network and works while the gate is closed.
    flow.validate_indexer(&configuration).unwrap();
    assert!(flow.validate_indexer(&torznab("x", "X", "not a url", "")).is_err());
    assert!(flow.validate_indexer(&IndexerConfiguration { indexer_type: "newznab".into(), ..configuration.clone() }).is_err());
    flow.validate_indexer(&builtin("eztv")).unwrap();
    assert!(flow.validate_indexer(&builtin("nonexistent")).is_err());

    assert!(matches!(flow.ensure_available(), Err(AppError::VpnClosed(reason)) if reason == "WireGuard tunnel is down"));
    assert!(matches!(flow.test_indexer(&configuration).await, Err(AppError::VpnClosed(_))));
    assert!(matches!(flow.search(std::slice::from_ref(&configuration), &movie_query("Movie", "1", "any", 0)).await, Err(AppError::VpnClosed(_))));
    // An override does not bypass the gate either.
    let overridden = ReleaseFlow::new(gate.clone()).with_indexer("indexer-1", Arc::new(StaticIndexer::default()));
    assert!(matches!(overridden.search(std::slice::from_ref(&configuration), &movie_query("Movie", "1", "any", 0)).await, Err(AppError::VpnClosed(_))));
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "an indexer was contacted while the gate was closed");

    gate.set_open();
    flow.ensure_available().unwrap();
    let result = flow.search(std::slice::from_ref(&configuration), &movie_query("Movie", "1", "any", 0)).await.unwrap();
    assert_eq!((result.indexers[0].error.as_str(), result.items.len()), ("", 0));
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn indexer_requests_only_use_the_gate_network() {
    // The test gate's network refuses everything but loopback. A search
    // against a public address therefore fails inside the gate's network:
    // had the request used an OS socket, the error would be different (or
    // the request would leave the machine).
    let flow = ReleaseFlow::new(TestGate::open()).with_search_timeout(Duration::from_secs(5));
    let configuration = torznab("public", "Public", "http://192.0.2.10/api", "");
    let started = Instant::now();
    let result = flow.search(std::slice::from_ref(&configuration), &movie_query("Movie", "1", "any", 0)).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(!result.indexers[0].error.is_empty(), "{:?}", result.indexers);
    // Built-in providers resolve host names through the gate's DNS, of
    // which the loopback network has none.
    let result = flow.search(&[builtin("yts")], &movie_query("Movie", "1", "any", 0)).await.unwrap();
    assert!(!result.indexers[0].error.is_empty() && result.items.is_empty(), "{:?}", result.indexers);
}

#[tokio::test]
async fn built_in_providers_require_opt_in_and_remember_it() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(directory.path()).await;
    let flow = Arc::new(ReleaseFlow::new(TestGate::open()));
    assert_eq!(flow.builtin_indexers().iter().map(|builtin| builtin.id.as_str()).collect::<Vec<_>>(), ["apibay", "yts", "eztv", "torrents-csv", "knaben"]);
    let service = Service::new(store.clone(), None, Some(flow), crate::events::Bus::new());
    service.seed_builtin_indexers().await.unwrap();
    let seeded = service.list_builtin_indexers().await.unwrap();
    assert_eq!(seeded.len(), 5);
    assert!(seeded.iter().all(|configuration| !configuration.enabled && configuration.is_builtin() && !configuration.has_api_key && configuration.base_url.is_empty()));
    assert!(seeded.iter().any(|configuration| configuration.id == "builtin-apibay" && configuration.name == "The Pirate Bay"));

    let enabled = service.set_builtin_indexer_enabled("yts", true).await.unwrap();
    assert!(enabled.enabled);
    assert!(service.set_builtin_indexer_enabled("builtin-eztv", true).await.unwrap().enabled);
    service.seed_builtin_indexers().await.unwrap();
    let after: Vec<_> = service.list_builtin_indexers().await.unwrap().into_iter().filter(|configuration| configuration.enabled).map(|configuration| configuration.id).collect();
    assert_eq!(after, ["builtin-eztv", "builtin-yts"]);
    assert!(service.set_builtin_indexer_enabled("nonexistent", true).await.unwrap_err().is_not_found());

    // Built-ins can neither be edited nor deleted, and cannot be created.
    assert!(service.update_indexer("builtin-yts", torznab_command("Renamed")).await.unwrap_err().is_conflict());
    assert!(service.delete_indexer("builtin-yts").await.unwrap_err().is_conflict());
    let mut forged = torznab_command("Forged");
    forged.indexer_type = INDEXER_TYPE_BUILTIN.into();
    assert!(service.create_indexer(forged).await.is_err());
    // A user-added Torznab indexer sits next to them.
    let custom = service.create_indexer(torznab_command("Custom")).await.unwrap();
    assert_eq!(service.list_indexers().await.unwrap().len(), 6);
    assert!(service.set_builtin_indexer_enabled(&custom.id, false).await.unwrap_err().is_not_found());
    service.delete_indexer(&custom.id).await.unwrap();
}
