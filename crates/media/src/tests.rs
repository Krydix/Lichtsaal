//! End-to-end tests of the assembled media core. Everything runs against
//! fixtures on 127.0.0.1, a fake torrent engine and temporary directories.

use std::{sync::Arc, time::Duration};

use axum::{Router, body::Body, http::Request, response::IntoResponse, routing::get};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    CatalogEndpoints, Media, MediaConfig, RuntimeFile, RuntimeStats,
    catalog::testserver,
    downloads::PAUSED_VPN_REASON,
    libraryscan::tests::FakePlayer,
    testutil::{TestGate, fake_runtime::*},
};

const INFO_HASH: &str = "0123456789abcdef0123456789abcdef01234567";

async fn call(router: &Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let request = Request::builder().method(method).uri(path);
    let request = match body {
        Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn wait_for(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn torznab_fixture() -> String {
    let app = Router::new().route(
        "/api",
        get(|| async {
            let feed = format!(
                r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                <item><title>The.Matrix.1999.1080p.BluRay.x264-GROUP</title><guid>matrix</guid><link>magnet:?xt=urn:btih:{INFO_HASH}&amp;dn=The.Matrix</link><size>1000</size><torznab:attr name="seeders" value="50" /></item>
                </channel></rss>"#
            );
            ([("content-type", "application/rss+xml")], feed).into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{address}/api")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_flows_from_keyless_catalog_to_library_through_the_vpn_gate() {
    let directory = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(directory.path()).unwrap();
    let cinemeta = testserver::serve(|path, _| match path {
        "/catalog/movie/top/search=matrix.json" => Some((200, json!({"metas": [{"id": "tt0133093", "type": "movie", "name": "The Matrix", "releaseInfo": "1999"}]}).to_string())),
        "/meta/movie/tt0133093.json" => Some((200, json!({"meta": {"id": "tt0133093", "type": "movie", "name": "The Matrix", "releaseInfo": "1999", "moviedb_id": 603}}).to_string())),
        _ => None,
    })
    .await;
    let indexer_url = torznab_fixture().await;

    // The server prepares managed storage before Media starts. A missing
    // root represents an offline drive and must never be recreated by a job.
    std::fs::create_dir(root.join("media")).unwrap();
    let mut config = MediaConfig::defaults(root.join("data"), root.join("media"));
    config.tmdb_token_env = None;
    config.min_free_bytes = 0;
    let gate = TestGate::closed();
    gate.set_closed("VPN is connecting");
    let factory = FakeFactory::new(TorrentState {
        ready: true,
        info_hash: INFO_HASH.into(),
        name: "The.Matrix.1999".into(),
        files: vec![RuntimeFile { index: 0, path: "The.Matrix.1999/The.Matrix.1999.1080p.mkv".into(), length: 1_000, bytes_completed: 0 }, RuntimeFile { index: 1, path: "The.Matrix.1999/sample.mkv".into(), length: 10, bytes_completed: 0 }],
        stats: RuntimeStats::default(),
    });
    let player = Arc::new(FakePlayer::default());
    let endpoints = CatalogEndpoints { cinemeta_base_url: Some(cinemeta.base_url.clone()), ..Default::default() };
    let media = Media::start_with_endpoints(config, endpoints, gate.clone(), factory.clone(), player.clone()).await.unwrap();
    let router = media.router();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(root.join("data/media.db.key")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(root.join("data")).unwrap().permissions().mode() & 0o777, 0o700);
    }

    // Zero configuration: the keyless catalog is active and the built-in
    // indexers are present and require opt-in.
    assert_eq!(call(&router, "GET", "/api/media/v1/catalog/source", None).await.1["source"], "imdb");
    let (_, builtin) = call(&router, "GET", "/api/media/v1/settings/indexers/builtin", None).await;
    assert_eq!(builtin["items"].as_array().unwrap().len(), 5);
    let (_, found) = call(&router, "GET", "/api/media/v1/catalog/search?q=matrix", None).await;
    assert_eq!(found["items"][0]["media"], json!({"source": "imdb", "type": "movie", "id": "tt0133093"}));

    // This test must not reach the public providers: use a local Torznab
    // indexer and switch the built-in ones off.
    for item in builtin["items"].as_array().unwrap() {
        let id = item["id"].as_str().unwrap();
        assert_eq!(call(&router, "PUT", &format!("/api/media/v1/settings/indexers/builtin/{id}"), Some(json!({"enabled": false}))).await.0, 200);
    }
    let (status, _) = call(&router, "POST", "/api/media/v1/settings/indexers", Some(json!({"name": "Local", "type": "torznab", "baseUrl": indexer_url, "enabled": true}))).await;
    assert_eq!(status, 201);

    // This test picks the release itself. The automatic search would race with it once the gate opens.
    let (status, request) = call(&router, "POST", "/api/media/v1/requests", Some(json!({"media": found["items"][0]["media"], "title": "The Matrix", "scope": {"kind": "movie"}, "qualityProfile": "1080p", "requestedBy": "user:e2e", "autoDownload": false}))).await;
    assert_eq!(status, 201, "{request}");
    let request_id = request["id"].as_str().unwrap().to_string();
    let request_path = format!("/api/media/v1/requests/{request_id}");
    let search_path = format!("{request_path}/releases/search");

    // Gate closed: no search leaves the machine.
    let (status, refused) = call(&router, "POST", &search_path, None).await;
    assert_eq!((status, refused["error"]["code"].as_str()), (503, Some("vpn_unavailable")));
    assert_eq!(factory.count(), 0);

    gate.set_open();
    let (status, search) = call(&router, "POST", &search_path, None).await;
    assert_eq!(status, 200, "{search}");
    assert_eq!(search["items"][0]["decision"]["accepted"], true, "{search}");
    let candidate_id = search["items"][0]["id"].as_str().unwrap();
    // The catalog's TMDB id was learned at search time.
    assert_eq!(call(&router, "GET", &request_path, None).await.1["externalIds"], json!({"imdb": "tt0133093", "tmdb": "603"}));

    // Close the gate before selecting: the job must wait, not download.
    gate.set_closed("VPN dropped");
    let (status, _) = call(&router, "POST", &format!("{request_path}/releases/{candidate_id}/select"), None).await;
    assert_eq!(status, 202);
    wait_for("the request to wait for the VPN", async || call(&router, "GET", &request_path, None).await.1["status"] == "awaiting_vpn").await;
    let (_, waiting) = call(&router, "GET", &request_path, None).await;
    assert_eq!(waiting["error"], "VPN dropped");
    // A runtime may exist from the earlier open session, but it never saw a torrent.
    assert!(factory.count() == 0 || factory.runtime().torrents.lock().unwrap().is_empty(), "a torrent was started while the gate was closed");
    let jobs_path = format!("/api/media/v1/jobs?requestId={request_id}");
    wait_for("the job to wait", async || call(&router, "GET", &jobs_path, None).await.1["items"][0]["status"] == "waiting").await;
    let (_, jobs) = call(&router, "GET", &jobs_path, None).await;
    assert_eq!((jobs["items"][0]["status"].as_str(), jobs["items"][0]["lastError"].as_str()), (Some("waiting"), Some("VPN dropped")));

    // Gate opens: the waiting job is woken and the torrent starts.
    gate.set_open();
    wait_for("the download to start", async || call(&router, "GET", &request_path, None).await.1["status"] == "downloading").await;
    wait_for("the magnet to reach a runtime", async || !factory.runtime().magnets.lock().unwrap().is_empty()).await;
    let first_runtime = factory.runtime();
    let sessions = factory.count();
    assert_eq!(first_runtime.data_dir, root.join("media/torrents"));
    assert!(first_runtime.magnets.lock().unwrap()[0].starts_with(&format!("magnet:?xt=urn:btih:{INFO_HASH}")));
    wait_for("the file selection", async || !first_runtime.torrent().started.lock().unwrap().is_empty()).await;
    assert_eq!(first_runtime.torrent().started.lock().unwrap()[0], vec![0], "only the feature file is downloaded, not the sample");

    // The tunnel drops mid-download: runtime closed, download paused.
    gate.set_closed("VPN dropped again");
    wait_for("the runtime to be torn down", async || first_runtime.is_closed()).await;
    wait_for("the download to be paused", async || call(&router, "GET", &format!("/api/media/v1/downloads?requestId={request_id}"), None).await.1["items"][0]["state"] == "paused_vpn").await;
    // The download is stored first and its request right after it.
    wait_for("the request to wait for the VPN again", async || call(&router, "GET", &request_path, None).await.1["status"] == "awaiting_vpn").await;
    let (_, paused) = call(&router, "GET", &request_path, None).await;
    assert_eq!((paused["status"].as_str(), paused["error"].as_str()), (Some("awaiting_vpn"), Some(PAUSED_VPN_REASON)));

    // Reconnect: a fresh runtime resumes the same torrent.
    gate.set_open();
    wait_for("a new runtime", async || factory.count() > sessions).await;
    wait_for("the download to resume", async || call(&router, "GET", &request_path, None).await.1["status"] == "downloading").await;
    wait_for("the torrent to be restored", async || !factory.runtime().torrents.lock().unwrap().is_empty()).await;
    let second_runtime = factory.runtime();
    assert!(!Arc::ptr_eq(&first_runtime, &second_runtime), "each VPN session gets its own runtime");
    assert!(second_runtime.magnets.lock().unwrap().is_empty() && second_runtime.metainfos.lock().unwrap().len() == 1, "the torrent resumes from stored metainfo");

    // The engine finishes the payload.
    let payload = root.join("media/torrents").join(INFO_HASH).join("The.Matrix.1999/The.Matrix.1999.1080p.mkv");
    std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
    std::fs::write(&payload, vec![7u8; 1_000]).unwrap();
    second_runtime.torrent().state.lock().unwrap().files[0].bytes_completed = 1_000;

    wait_for("the import and the library scan request", async || {
        let status = call(&router, "GET", &request_path, None).await.1["status"].clone();
        status == "kodi_scanning" && *player.scans.lock().unwrap() >= 1
    })
    .await;
    // The folder is tagged with the TMDB id the catalog supplied.
    let library_file = root.join("media/library/Movies/The Matrix (1999) {tmdb=603}/The Matrix (1999) {tmdb=603} [1080p BLU-RAY].mkv");
    assert!(library_file.exists(), "library file is missing: {:?}", std::fs::read_dir(root.join("media/library/Movies")).map(|entries| entries.flatten().map(|entry| entry.path()).collect::<Vec<_>>()));
    assert!(same_file::is_same_file(&library_file, &payload).unwrap());
    let (_, imports) = call(&router, "GET", &format!("/api/media/v1/imports?requestId={request_id}"), None).await;
    assert_eq!(imports["items"][0]["state"], "completed");
    let exposed = imports.to_string();
    assert!(!exposed.contains(root.to_str().unwrap()), "{exposed}");
    let (_, downloads) = call(&router, "GET", &format!("/api/media/v1/downloads?requestId={request_id}"), None).await;
    assert_eq!(downloads["items"][0]["state"], "completed");
    assert!(!downloads.to_string().contains(root.to_str().unwrap()) && !downloads.to_string().contains("magnet"));
    // The torrent keeps seeding after the import.
    assert!(!second_runtime.torrent().is_dropped() && !second_runtime.is_closed());

    media.shutdown().await;
    assert!(second_runtime.is_closed(), "shutdown must stop the torrent runtime");
    // Shutting down twice is harmless.
    media.shutdown().await;
}

#[derive(Default)]
struct Screen(std::sync::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl crate::ScreenPlayer for Screen {
    fn stream_url(&self, token: &str) -> String {
        format!("{}/{token}", crate::http::STREAM_PREFIX)
    }
    async fn play(&self, source: &str, _: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(source.to_string());
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_requested_film_downloads_by_itself_and_plays_over_http_while_it_downloads() {
    let directory = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(directory.path()).unwrap();
    let cinemeta = testserver::serve(|_, _| None).await;
    let indexer_url = torznab_fixture().await;
    std::fs::create_dir(root.join("media")).unwrap();
    let mut config = MediaConfig::defaults(root.join("data"), root.join("media"));
    config.tmdb_token_env = None;
    config.min_free_bytes = 0;
    let gate = TestGate::open();
    const LENGTH: u64 = 3_000_000;
    let factory = FakeFactory::new(TorrentState::single("The.Matrix.1999.1080p.mkv", LENGTH as i64, 0));
    let endpoints = CatalogEndpoints { cinemeta_base_url: Some(cinemeta.base_url.clone()), ..Default::default() };
    let media = Media::start_with_endpoints(config, endpoints, gate.clone(), factory.clone(), Arc::new(FakePlayer::default())).await.unwrap();
    let screen = Arc::new(Screen::default());
    media.watcher().set_screen(screen.clone());
    let router = media.router();
    let (_, builtin) = call(&router, "GET", "/api/media/v1/settings/indexers/builtin", None).await;
    for item in builtin["items"].as_array().unwrap() {
        call(&router, "PUT", &format!("/api/media/v1/settings/indexers/builtin/{}", item["id"].as_str().unwrap()), Some(json!({"enabled": false}))).await;
    }
    call(&router, "POST", "/api/media/v1/settings/indexers", Some(json!({"name": "Local", "type": "torznab", "baseUrl": indexer_url, "enabled": true}))).await;

    // No session yet: the status is empty and there is nothing to play or stream.
    assert_eq!(call(&router, "GET", "/api/media/v1/watch", None).await, (200, json!({"watch": null})));
    assert_eq!(call(&router, "POST", "/api/media/v1/watch/play", None).await.0, 404);
    assert_eq!(call(&router, "GET", "/api/stream/torrent/unknown", None).await.0, 404);

    // One request with autoDownload; nobody searches or selects.
    let body = json!({"media": {"source": "imdb", "type": "movie", "id": "tt0133093"}, "title": "The Matrix", "scope": {"kind": "movie"}, "qualityProfile": "1080p", "requestedBy": "user:e2e", "autoDownload": true});
    let (status, request) = call(&router, "POST", "/api/media/v1/requests", Some(body)).await;
    assert_eq!(status, 201, "{request}");
    let request_path = format!("/api/media/v1/requests/{}", request["id"].as_str().unwrap());
    wait_for("the download to start by itself", async || call(&router, "GET", &request_path, None).await.1["status"] == "downloading").await;

    // "Play this film": the session reports until something can be played.
    let (status, started) = call(&router, "POST", &format!("{request_path}/watch"), Some(json!({"autoPlay": false}))).await;
    assert_eq!((status, started["watch"]["title"].as_str(), started["watch"]["autoPlay"].as_bool()), (200, Some("The Matrix"), Some(false)));
    assert_eq!(call(&router, "POST", &format!("{request_path}/watch"), Some(json!({"auto": 1}))).await.0, 400);
    wait_for("the session to follow the download", async || call(&router, "GET", "/api/media/v1/watch", None).await.1["watch"]["phase"] == "buffering").await;
    assert_eq!(call(&router, "POST", "/api/media/v1/watch/play", None).await.0, 409, "nothing is buffered yet");
    let torrent = factory.runtime().torrent();
    assert_eq!(torrent.stream.lock().unwrap().focus.first(), Some(&(0, 0)));
    torrent.stream.lock().unwrap().buffered = 1_000_000;
    wait_for("something to play", async || call(&router, "GET", "/api/media/v1/watch", None).await.1["watch"]["canPlayNow"] == true).await;

    // Playing anyway starts the screen on the session's stream.
    let (status, playing) = call(&router, "POST", "/api/media/v1/watch/play", None).await;
    assert_eq!((status, playing["watch"]["phase"].as_str()), (200, Some("playing")), "{playing}");
    let url = screen.0.lock().unwrap().first().cloned().expect("the screen was started");
    assert!(url.starts_with("/api/stream/torrent/") && url.len() > 60);
    assert!(!playing.to_string().contains(url.rsplit('/').next().unwrap()), "the stream token stays between server and player");

    // The player reads ranges; what is on disk is served, and reading steers the download.
    let get = async |range: Option<&str>, method: &str| {
        let request = Request::builder().method(method).uri(&url);
        let request = match range {
            Some(range) => request.header("range", range),
            None => request,
        };
        let response = router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
        let head = (response.status().as_u16(), header("content-range"), header("content-length"), header("content-type"));
        (head, response.into_body().collect().await.map(|body| body.to_bytes().to_vec()))
    };
    let (head, body) = get(Some("bytes=500000-899999"), "GET").await;
    assert_eq!(head, (206, format!("bytes 500000-899999/{LENGTH}"), "400000".to_string(), "video/x-matroska".to_string()));
    let body = body.unwrap();
    assert_eq!(body.len(), 400_000);
    assert!(body.iter().enumerate().all(|(index, byte)| *byte == fake_byte(500_000 + index as u64)));
    assert!(torrent.stream.lock().unwrap().focus.contains(&(0, 500_000)));
    let (head, body) = get(None, "HEAD").await;
    assert_eq!((head.0, head.2.as_str(), body.unwrap().len()), (200, "3000000", 0));
    assert_eq!(get(Some("bytes=3000000-"), "GET").await.0, (416, format!("bytes */{LENGTH}"), "0".to_string(), String::new()));
    // The fake engine fails where a real one waits: a read past the buffer ends the body early instead of inventing data.
    assert!(get(Some("bytes=999000-1000999"), "GET").await.1.is_err());

    // The film is still on the screen, so ending the session keeps its stream.
    let (status, stopped) = call(&router, "DELETE", "/api/media/v1/watch", None).await;
    assert_eq!((status, stopped["watch"]["phase"].as_str()), (200, Some("playing")));
    assert_eq!(get(None, "HEAD").await.0.0, 200);
    assert_eq!(call(&router, "GET", "/api/media/v1/watch", None).await.1, json!({"watch": null}));
    media.shutdown().await;
}
