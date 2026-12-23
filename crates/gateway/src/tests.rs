//! End-to-end tests of the HTTP/WebSocket surface against local mocks
//! (fake Kodi, fake connector, fake SponsorBlock, stub `yt-dlp` script).
//! Nothing here touches the network beyond 127.0.0.1.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::routing::{get, post};
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::config::Settings;
use crate::testutil::{MockKodi, serve};
use crate::{Gateway, GatewayConfig, state};

const VIDEO: &str = "dQw4w9WgXcQ";

/// What the fake Kodi reports.
#[derive(Default)]
struct Sim {
    active: bool,
    seconds: u64,
    item: Value,
}

struct Harness {
    gateway: Gateway,
    base: String,
    kodi: MockKodi,
    sim: Arc<Mutex<Sim>>,
    watch_events: Arc<Mutex<Vec<Value>>>,
    dir: PathBuf,
    http: reqwest::Client,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stub_yt_dlp(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("yt-dlp-stub");
    std::fs::write(
        &script,
        "#!/bin/sh\ncase \"$*\" in\n  *ytsearch*|*search_query=*) echo '{\"entries\":[{\"id\":\"abcdefghijk\",\"title\":\"Search hit\",\"channel\":\"Chan\"}]}' ;;\n  *avc1*) printf 'MP4BYTES' ;;\n  *OFFLINEVIDE*) echo 'ERROR: Temporary failure in name resolution' >&2; exit 1 ;;\n  *BROKENVIDEO*) echo 'ERROR: Video unavailable' >&2; exit 1 ;;\n  *) echo \"https://cdn.example/stream.mp4?src=$6\" ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.to_string_lossy().into_owned()
}

/// Stands in for ffmpeg's remux: copies stdin to stdout.
fn stub_ffmpeg(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("ffmpeg-stub");
    std::fs::write(&script, "#!/bin/sh\nexec cat\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.to_string_lossy().into_owned()
}

async fn harness() -> Harness {
    harness_with(true).await
}

async fn harness_with(connector_up: bool) -> Harness {
    let dir = std::env::temp_dir().join(format!("gateway-e2e-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();

    let sim = Arc::new(Mutex::new(Sim::default()));
    let kodi_sim = sim.clone();
    let kodi = MockKodi::start(move |method, _| {
        let sim = kodi_sim.lock();
        match method {
            "JSONRPC.Ping" => json!("pong"),
            "Player.GetActivePlayers" => {
                if sim.active { json!([{ "playerid": 1, "type": "video" }]) } else { json!([]) }
            }
            "Application.GetProperties" => json!({ "volume": 77 }),
            "Player.GetProperties" => json!({
                "time": { "hours": 0, "minutes": 0, "seconds": sim.seconds, "milliseconds": 0 },
                "totaltime": { "hours": 0, "minutes": 3, "seconds": 20, "milliseconds": 0 },
                "speed": 1
            }),
            "Player.GetItem" => json!({ "item": sim.item }),
            "VideoLibrary.GetMovies" => json!({ "movies": [{ "movieid": 4, "title": "Film", "thumbnail": "image://t/" }] }),
            "Unknown.Method" => json!({ "__error": { "message": "Method not found." } }),
            _ => json!("OK"),
        }
    })
    .await;

    let watch_events = Arc::new(Mutex::new(Vec::new()));
    let recorded = watch_events.clone();
    let connector = axum::Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/ytsync/session", get(|| async { axum::Json(json!({ "connected": true, "name": "Tester" })) }))
        .route(
            "/api/ytsync/home",
            get(|| async {
                axum::Json(json!({
                    "items": [
                        { "url": "/watch?v=homevideo01", "title": "Home", "uploaderName": "Up", "uploaderUrl": "/channel/UCx" },
                        { "url": "/playlist?list=1", "title": "Not a video" }
                    ],
                    "nextPageToken": "next"
                }))
            }),
        )
        .route(
            "/api/ytsync/watch-context",
            get(|| async {
                axum::Json(json!({ "title": "Ctx", "recommendations": [{ "url": "/watch?v=recommend01", "title": "Rec" }] }))
            }),
        )
        .route(
            "/api/ytsync/watch",
            post(move |body: String| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().push(serde_json::from_str(&body).unwrap_or(Value::Null));
                    axum::Json(json!({ "ok": true }))
                }
            }),
        )
        .route(
            "/api/skipSegments/{prefix}",
            get(|| async { axum::Json(json!([{ "videoID": VIDEO, "segments": [{ "segment": [10, 25], "category": "sponsor" }] }])) }),
        );
    let services = serve(connector).await;

    // An existing Node-format state file pointing at the fake Kodi.
    std::fs::write(
        state::state_file(&dir),
        json!({
            "installationSecret": "ab".repeat(32),
            "kodi": { "address": kodi.address(), "username": "kodi", "password": "hunter2" },
            "queue": [],
            "nowPlaying": null,
            "sponsorSegments": [],
            "playback": { "paused": true, "buffering": false, "currentTime": 0, "duration": 0, "volume": 50 }
        })
        .to_string(),
    )
    .unwrap();

    let config = GatewayConfig {
        data_dir: dir.clone(),
        yt_sync_base_url: if connector_up { services.clone() } else { "http://127.0.0.1:1".into() },
        public_base_url: "http://127.0.0.1:0".into(),
        local: None,
    };
    let settings = Settings {
        yt_dlp_bin: stub_yt_dlp(&dir),
        ffmpeg_bin: stub_ffmpeg(&dir),
        resolve_timeout: Duration::from_secs(10),
        kodi_timeout: Duration::from_secs(2),
        sponsorblock_api_url: services.clone(),
        media_base_url: services,
        browser_debug_port: 1,
        browser_profile_dir: dir.join("profile"),
        browser_executable: Some("/nonexistent/chrome".into()),
        // Tests drive polls explicitly; only the startup poll fires.
        poll_interval: Duration::from_secs(3600),
    };
    let gateway = Gateway::with_settings(config, settings).await.unwrap();
    let base = serve(gateway.router()).await;
    Harness { gateway, base, kodi, sim, watch_events, dir, http: reqwest::Client::new() }
}

impl Harness {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = self.http.get(self.url(path)).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Value) -> (u16, Value) {
        let response = self.http.request(method, self.url(path)).body(body.to_string()).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(reqwest::Method::POST, path, body).await
    }

    fn state_file(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(state::state_file(&self.dir)).unwrap()).unwrap()
    }

    fn rpc_params(&self, method: &str) -> Vec<Value> {
        self.kodi.calls().iter().filter(|call| call.body["method"] == method).map(|call| call.body["params"].clone()).collect()
    }
}

fn video(id: &str, title: &str) -> Value {
    json!({ "id": id, "title": title, "channelName": "Chan", "duration": 200 })
}

#[tokio::test]
async fn status_reports_services_without_leaking_credentials() {
    let h = harness().await;
    let response = h.http.get(h.url("/api/status")).send().await.unwrap();
    assert_eq!(response.headers()["content-type"], "application/json; charset=utf-8");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let text = response.text().await.unwrap();
    assert!(!text.contains("hunter2"));
    assert!(!text.contains(&"ab".repeat(32)));
    let status: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(status["kodi"], json!({ "address": h.kodi.address(), "username": "kodi", "passwordConfigured": true }));
    assert_eq!(status["account"], json!({ "connected": true, "name": "Tester" }));
    assert_eq!(status["kodiConnected"], json!(true));
    assert_eq!(status["mediaBackendConnected"], json!(true));
    for key in ["queue", "nowPlaying", "sponsorSegments", "playback"] {
        assert!(status.get(key).is_some(), "{key}");
    }
    // Kodi was called with the stored credentials.
    assert!(h.kodi.calls().iter().all(|call| call.authorization.as_deref() == Some("Basic a29kaTpodW50ZXIy")));
    assert_eq!(h.gateway.installation_secret(), "ab".repeat(32));
}

#[tokio::test]
async fn status_degrades_when_services_are_down() {
    let h = harness_with(false).await;
    let (code, status) = h.get("/api/status").await;
    assert_eq!(code, 200);
    assert_eq!(status["account"], json!({ "connected": false }));
    let (code, body) = h.get("/api/account/session").await;
    assert_eq!((code, body), (400, json!({ "error": "YouTube account service is unavailable." })));
}

#[tokio::test]
async fn queue_lifecycle_is_persisted_and_broadcast() {
    let h = harness().await;
    let ws_url = h.base.replace("http://", "ws://") + "/api/events";
    let (mut socket, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();
    let mut next_message = async || loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next()).await.unwrap().unwrap().unwrap();
        if let tokio_tungstenite::tungstenite::Message::Text(text) = frame {
            let message: Value = serde_json::from_str(text.as_str()).unwrap();
            if message["type"] == "state" {
                return message;
            }
        }
    };
    let initial = next_message().await;
    assert_eq!(initial["payload"]["queue"], json!([]));
    assert_eq!(initial["payload"]["kodi"]["passwordConfigured"], json!(true));

    let (code, first) = h.post("/api/queue", video("aaaaaaaaaaa", "A")).await;
    assert_eq!(code, 201);
    assert_eq!(first["queue"][0]["title"], json!("A"));
    assert_eq!(first["queue"][0]["channelName"], json!("Chan"));
    assert_eq!(next_message().await["payload"]["queue"].as_array().unwrap().len(), 1);
    h.post("/api/queue", video("bbbbbbbbbbb", "B")).await;
    let (_, third) = h.post("/api/queue", video("ccccccccccc", "C")).await;
    let ids: Vec<String> =
        third["queue"].as_array().unwrap().iter().map(|item| item["queueId"].as_str().unwrap().to_string()).collect();

    let (code, moved) = h.post(&format!("/api/queue/{}/move", ids[2]), json!({ "direction": "up" })).await;
    assert_eq!(code, 200);
    let titles = |snapshot: &Value| -> Vec<String> {
        snapshot["queue"].as_array().unwrap().iter().map(|item| item["title"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(titles(&moved), ["A", "C", "B"]);
    let (_, moved) = h.post(&format!("/api/queue/{}/move", ids[0]), json!({ "direction": "down" })).await;
    assert_eq!(titles(&moved), ["C", "A", "B"]);
    let (_, unchanged) = h.post(&format!("/api/queue/{}/move", ids[1]), json!({ "direction": "down" })).await;
    assert_eq!(titles(&unchanged), ["C", "A", "B"]);

    let (code, removed) = h.send(reqwest::Method::DELETE, &format!("/api/queue/{}", ids[0]), Value::Null).await;
    assert_eq!(code, 200);
    assert_eq!(titles(&removed), ["C", "B"]);
    assert_eq!(titles(&h.state_file()), ["C", "B"]);
    assert_eq!(h.state_file()["kodi"]["password"], json!("hunter2"));
    assert_eq!(h.get("/api/queue").await.1["queue"], removed["queue"]);

    assert_eq!(h.post("/api/queue", json!({ "id": "bad" })).await, (400, json!({ "error": "Invalid video." })));
}

#[tokio::test]
async fn request_validation_and_not_found() {
    let h = harness().await;
    let not_found = (404, json!({ "error": "Not found." }));
    assert_eq!(h.get("/api/nope").await, not_found);
    assert_eq!(h.get("/api/kodi/library/music").await, not_found);
    assert_eq!(h.get("/api/kodi/library/movies/abc").await, not_found);
    assert_eq!(h.get("/api/playback/play").await, not_found);
    assert_eq!(h.get("/api/events").await, not_found);
    assert_eq!(h.get("/api/catalog/download/short.mp4").await, not_found);
    assert_eq!(h.get("/api/catalog/download/dQw4w9WgXcQ.mkv").await, not_found);
    assert_eq!(h.send(reqwest::Method::DELETE, "/api/settings/kodi", Value::Null).await, not_found);

    let raw = |body: String| {
        let request = h.http.post(h.url("/api/playback/control")).body(body);
        async move {
            let response = request.send().await.unwrap();
            (response.status().as_u16(), response.json::<Value>().await.unwrap())
        }
    };
    assert_eq!(raw("{ nope".into()).await, (400, json!({ "error": "Invalid JSON body." })));
    assert_eq!(raw(" ".repeat(70 * 1024)).await, (400, json!({ "error": "Request body is too large." })));
    assert_eq!(raw(String::new()).await, (400, json!({ "error": "Unknown playback command." })));
    assert_eq!(
        h.post("/api/kodi/input", json!({ "action": "reboot" })).await,
        (400, json!({ "error": "Unknown remote command." }))
    );
    assert_eq!(h.get("/api/catalog/watch/bad").await, (400, json!({ "error": "Invalid video id." })));
    assert_eq!(h.get("/api/catalog/channel/bad%20id").await, (400, json!({ "error": "Invalid channel id." })));
    assert_eq!(
        h.post("/api/catalog/watch/dQw4w9WgXcQ/continuation", json!({})).await,
        (400, json!({ "error": "Invalid comments continuation." }))
    );
    assert_eq!(
        h.post("/api/kodi/availability", json!({})).await,
        (400, json!({ "error": "Invalid Kodi availability task." }))
    );
    assert_eq!(h.post("/api/kodi/play", json!({ "type": "movies", "id": "x" })).await.0, 400);
}

#[tokio::test]
async fn play_resolves_stream_fetches_segments_and_skips_sponsors() {
    let h = harness().await;
    let (code, snapshot) = h.post("/api/playback/play", video(VIDEO, "Song")).await;
    assert_eq!(code, 200, "{snapshot}");
    assert_eq!(snapshot["nowPlaying"]["id"], json!(VIDEO));
    assert_eq!(snapshot["nowPlaying"]["source"], json!("youtube"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while h.gateway.core.snapshot()["sponsorSegments"] == json!([]) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(h.gateway.core.snapshot()["sponsorSegments"], json!([{ "segment": [10, 25], "category": "sponsor" }]));
    assert_eq!(snapshot["playback"]["buffering"], json!(false));
    assert_eq!(
        h.rpc_params("Player.Open"),
        [json!({ "item": { "file": format!("https://cdn.example/stream.mp4?src=https://www.youtube.com/watch?v={VIDEO}") } })]
    );
    assert_eq!(h.state_file()["nowPlaying"]["id"], json!(VIDEO));

    // Let the poll that play triggers finish (against the still-idle fake
    // Kodi) so the explicit polls below are the only ones running.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Playback is inside the sponsor segment: the poller seeks to its end.
    *h.sim.lock() = Sim { active: true, seconds: 12, item: json!({ "type": "unknown", "label": "stream" }) };
    h.gateway.core.poll().await;
    assert_eq!(
        h.rpc_params("Player.Seek"),
        [json!({ "playerid": 1, "value": { "time": { "hours": 0, "minutes": 0, "seconds": 25, "milliseconds": 0 } } })]
    );
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(state["playback"]["currentTime"], json!(25));
    assert_eq!(state["playback"]["duration"], json!(200));
    assert_eq!(state["playback"]["volume"], json!(77));
    assert_eq!(state["playback"]["error"], Value::Null);
    assert_eq!(state["nowPlaying"]["id"], json!(VIDEO));
    // The segment is only skipped once.
    h.gateway.core.poll().await;
    assert_eq!(h.rpc_params("Player.Seek").len(), 1);

    // Watch history: a start event reached the connector.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let events = h.watch_events.lock().clone();
    assert_eq!(events[0]["eventType"], json!("start"));
    assert_eq!(events[0]["videoId"], json!(VIDEO));

    // Remote control goes through the player and re-polls.
    // seekBy is relative to the last observed position (12s).
    assert_eq!(h.post("/api/playback/control", json!({ "action": "seekBy", "seconds": 30 })).await, (200, json!({ "ok": true })));
    let seeks = h.rpc_params("Player.Seek");
    assert_eq!(seeks[1]["value"]["time"], json!({ "hours": 0, "minutes": 0, "seconds": 42, "milliseconds": 0 }));
    h.post("/api/playback/control", json!({ "action": "volume", "volume": 130 })).await;
    assert_eq!(h.rpc_params("Application.SetVolume"), [json!({ "volume": 100 })]);
    h.post("/api/playback/control", json!({ "action": "select" })).await;
    assert!(h.kodi.methods().contains(&"Input.Select".to_string()));
}

#[tokio::test]
async fn failed_playback_reports_the_error() {
    let h = harness().await;
    let (code, body) = h.post("/api/playback/play", video("BROKENVIDEO", "Broken")).await;
    assert_eq!(code, 400);
    assert_eq!(body, json!({ "error": "yt-dlp failed: ERROR: Video unavailable" }));
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(state["playback"]["paused"], json!(true));
    assert_eq!(state["playback"]["buffering"], json!(false));
    assert_eq!(state["playback"]["error"], json!("yt-dlp failed: ERROR: Video unavailable"));
    assert!(h.rpc_params("Player.Open").is_empty());
    assert_eq!(
        h.post("/api/playback/play", json!({ "title": "no id" })).await,
        (400, json!({ "error": "A valid YouTube video is required." }))
    );
}

#[tokio::test]
async fn queue_advances_when_the_player_goes_idle() {
    let h = harness().await;
    h.post("/api/queue", video("aaaaaaaaaaa", "First")).await;
    h.post("/api/queue", video("bbbbbbbbbbb", "Second")).await;

    // Idle player that never played: nothing starts.
    h.gateway.core.poll().await;
    assert!(h.rpc_params("Player.Open").is_empty());

    h.sim.lock().active = true;
    h.gateway.core.poll().await;
    h.sim.lock().active = false;
    h.gateway.core.poll().await;
    let opened = h.rpc_params("Player.Open");
    assert_eq!(opened.len(), 1);
    assert!(opened[0]["item"]["file"].as_str().unwrap().ends_with("aaaaaaaaaaa"));
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(state["nowPlaying"]["title"], json!("First"));
    assert_eq!(state["queue"].as_array().unwrap().len(), 1);
    assert_eq!(state["queue"][0]["title"], json!("Second"));

    // Still idle on the next poll (Kodi has not started yet): no double advance.
    h.gateway.core.poll().await;
    assert_eq!(h.rpc_params("Player.Open").len(), 1);
}

#[tokio::test]
async fn stop_ends_playback_without_starting_the_queue() {
    let h = harness().await;
    assert_eq!(h.post("/api/playback/play", video("aaaaaaaaaaa", "First")).await.0, 200);
    h.post("/api/queue", video("bbbbbbbbbbb", "Second")).await;
    h.sim.lock().active = true;
    h.gateway.core.poll().await;

    assert_eq!(h.post("/api/kodi/input", json!({ "action": "stop" })).await.0, 200);
    h.sim.lock().active = false;
    h.gateway.core.poll().await;
    h.gateway.core.poll().await;
    // Only the first video was ever opened, nothing is "now playing", the queue is untouched.
    assert_eq!(h.rpc_params("Player.Open").len(), 1);
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(state["nowPlaying"], Value::Null);
    assert_eq!(state["queue"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn next_starts_the_queued_video_and_an_ended_video_can_be_replayed() {
    let h = harness().await;
    assert_eq!(h.post("/api/playback/play", video("aaaaaaaaaaa", "First")).await.0, 200);
    h.post("/api/queue", video("bbbbbbbbbbb", "Second")).await;
    h.sim.lock().active = true;
    h.gateway.core.poll().await;

    assert_eq!(h.post("/api/kodi/input", json!({ "action": "next" })).await.0, 200);
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(state["nowPlaying"]["title"], json!("Second"));
    assert!(state["queue"].as_array().unwrap().is_empty());
    assert_eq!(h.rpc_params("Player.Open").len(), 2);

    // The video ends with nothing queued; play starts it over instead of doing nothing.
    h.gateway.core.poll().await;
    h.sim.lock().active = false;
    h.gateway.core.poll().await;
    assert_eq!(h.post("/api/playback/control", json!({ "action": "playpause" })).await.0, 200);
    let opened = h.rpc_params("Player.Open");
    assert_eq!(opened.len(), 3);
    assert!(opened[2]["item"]["file"].as_str().unwrap().ends_with("bbbbbbbbbbb"));
}

#[tokio::test]
async fn library_playback_becomes_now_playing_and_clears_when_stopped() {
    let h = harness().await;
    *h.sim.lock() = Sim {
        active: true,
        seconds: 5,
        item: json!({ "id": 9, "type": "episode", "title": "Pilot", "showtitle": "Show", "season": 1, "episode": 1,
                      "art": { "tvshow.fanart": "image://fan/" }, "thumbnail": "image://thumb/" }),
    };
    assert_eq!(h.post("/api/kodi/play", json!({ "type": "episodes", "id": 9, "resume": true })).await.0, 200);
    assert_eq!(h.rpc_params("Player.Open"), [json!({ "item": { "episodeid": 9 }, "options": { "resume": true } })]);
    h.gateway.core.poll().await;
    let (_, state) = h.get("/api/queue").await;
    assert_eq!(
        state["nowPlaying"],
        json!({
            "id": 9, "identity": "episode:9", "source": "kodi", "mediaType": "episode", "title": "Pilot",
            "channelName": "Show · S1 E1", "thumbnail": "/api/kodi/image?url=image%3A%2F%2Ffan%2F",
            "poster": "/api/kodi/image?url=image%3A%2F%2Fthumb%2F", "libraryId": 9
        })
    );
    h.sim.lock().active = false;
    h.gateway.core.poll().await;
    assert_eq!(h.get("/api/queue").await.1["nowPlaying"], Value::Null);
}

#[tokio::test]
async fn kodi_library_remote_and_artwork_routes() {
    let h = harness().await;
    let (code, library) = h.get("/api/kodi/library/movies").await;
    assert_eq!(code, 200);
    assert_eq!(library["items"][0]["id"], json!(4));
    assert_eq!(library["items"][0]["poster"], json!("/api/kodi/image?url=image%3A%2F%2Ft%2F"));

    assert_eq!(h.post("/api/kodi/scan", Value::Null).await, (202, json!({ "ok": true })));
    assert!(h.kodi.methods().contains(&"VideoLibrary.Scan".to_string()));
    h.gateway.player().scan_library().await.unwrap();

    assert_eq!(h.post("/api/kodi/watched", json!({ "type": "movies", "id": 4, "watched": true })).await.0, 200);
    assert_eq!(h.rpc_params("VideoLibrary.SetMovieDetails"), [json!({ "movieid": 4, "playcount": 1 })]);
    assert_eq!(h.post("/api/kodi/input", json!({ "action": "text", "value": "hello" })).await.0, 200);
    assert_eq!(h.rpc_params("Input.SendText"), [json!({ "text": "hello", "done": true })]);
    assert_eq!(h.post("/api/kodi/input", json!({ "action": "osd" })).await.0, 200);
    assert!(h.kodi.methods().contains(&"Input.ShowOSD".to_string()));
    // No active player: stop is a no-op, not an error.
    assert_eq!(h.post("/api/kodi/input", json!({ "action": "stop" })).await.0, 200);
    assert!(!h.kodi.methods().contains(&"Player.Stop".to_string()));

    let image = h.http.get(h.url("/api/kodi/image?url=image%3A%2F%2Ft%2F")).send().await.unwrap();
    assert_eq!(image.status(), 200);
    assert_eq!(image.headers()["content-type"], "image/png");
    assert_eq!(image.headers()["cache-control"], "private, max-age=86400");
    assert_eq!(image.headers()["x-content-type-options"], "nosniff");
    assert_eq!(&image.bytes().await.unwrap()[..], b"PNGDATA");
    assert_eq!(h.get("/api/kodi/image").await, (404, json!({ "error": "Artwork not found." })));
    assert_eq!(h.get("/api/kodi/image?url=missing").await, (400, json!({ "error": "Kodi artwork returned HTTP 404." })));
}

#[tokio::test]
async fn kodi_settings_keep_the_password_private() {
    let h = harness().await;
    let other = MockKodi::start(|_, _| json!("pong")).await;
    let put = |body: Value| h.send(reqwest::Method::PUT, "/api/settings/kodi", body);

    assert_eq!(put(json!({ "address": "ftp://kodi" })).await, (400, json!({ "error": "Kodi must use an HTTP or HTTPS address." })));
    assert_eq!(put(json!({ "address": "" })).await, (400, json!({ "error": "Enter a valid Kodi address." })));

    // An empty password keeps the stored one for the same Kodi.
    let stored = h.state_file()["kodi"]["address"].as_str().unwrap().to_string();
    let (code, saved) = put(json!({ "address": stored, "username": "admin", "password": "" })).await;
    assert_eq!(code, 200);
    assert_eq!(saved, json!({ "kodi": { "address": stored, "username": "admin", "passwordConfigured": true } }));
    assert_eq!(h.state_file()["kodi"]["password"], json!("hunter2"));

    // A different address does not inherit it: the stored password is never sent elsewhere.
    let base = other.address().replace("/jsonrpc", "");
    let (code, saved) = put(json!({ "address": base, "username": "admin", "password": "" })).await;
    assert_eq!(code, 200);
    assert_eq!(saved, json!({ "kodi": { "address": other.address(), "username": "admin", "passwordConfigured": false } }));
    assert_eq!(h.state_file()["kodi"], json!({ "address": other.address(), "username": "admin", "password": "" }));
    // The player now talks to the new address.
    assert_eq!(h.get("/api/status").await.1["kodiConnected"], json!(true));
    assert!(other.methods().contains(&"JSONRPC.Ping".to_string()));

    let (_, saved) = put(json!({ "address": other.address(), "username": "admin", "password": "new-secret" })).await;
    assert!(!saved.to_string().contains("new-secret"));
    assert_eq!(h.state_file()["kodi"]["password"], json!("new-secret"));

    assert_eq!(h.post("/api/settings/kodi/test", json!({ "address": other.address() })).await, (200, json!({ "ok": true })));
    let (code, failed) = h.post("/api/settings/kodi/test", json!({ "address": "http://127.0.0.1:1" })).await;
    assert_eq!(code, 400);
    assert!(failed["error"].as_str().unwrap().starts_with("Unable to reach Kodi"));
    // Testing does not change the saved configuration.
    assert_eq!(h.state_file()["kodi"]["address"], json!(other.address()));
}

#[tokio::test]
async fn catalog_routes() {
    let h = harness().await;
    let (code, search) = h.get("/api/catalog/search?q=cats").await;
    assert_eq!(code, 200);
    assert_eq!(search["items"][0]["title"], json!("Search hit"));
    assert_eq!(h.get("/api/catalog/search").await, (200, json!({ "items": [] })));

    let (_, home) = h.get("/api/catalog/home").await;
    assert_eq!(home["personalized"], json!(true));
    assert_eq!(home["nextPageToken"], json!("next"));
    assert_eq!(home["items"].as_array().unwrap().len(), 1);
    assert_eq!(home["items"][0]["id"], json!("homevideo01"));
    assert_eq!(home["items"][0]["channelId"], json!("UCx"));

    let (_, context) = h.get("/api/catalog/watch/dQw4w9WgXcQ").await;
    assert_eq!(context["title"], json!("Ctx"));
    assert_eq!(context["recommendations"][0]["id"], json!("recommend01"));
    assert_eq!(context["recommendations"][0]["source"], json!("youtube"));

    let (_, browser) = h.get("/api/account/browser").await;
    assert_eq!(
        browser,
        json!({ "supported": false, "ready": false, "browser": null, "account": { "connected": true, "name": "Tester" } })
    );
    let (code, start) = h.post("/api/account/browser/start", Value::Null).await;
    assert_eq!(code, 400);
    assert!(start["error"].as_str().unwrap().starts_with("Chrome or Chromium was not found"));
    assert_eq!(h.send(reqwest::Method::DELETE, "/api/account/browser", Value::Null).await, (200, json!({ "ok": true })));
}

#[tokio::test]
async fn home_falls_back_to_search_without_the_connector() {
    let h = harness_with(false).await;
    let (code, home) = h.get("/api/catalog/home").await;
    assert_eq!(code, 200);
    assert_eq!(home["personalized"], json!(false));
    assert_eq!(home["nextPageToken"], Value::Null);
    assert_eq!(home["items"][0]["title"], json!("Search hit"));
    assert_eq!(
        h.get("/api/catalog/home?continuation=abc").await,
        (400, json!({ "error": "Unable to load more Home recommendations." }))
    );
}

#[tokio::test]
async fn silent_audio_supports_ranges() {
    let h = harness().await;
    let full = h.http.get(h.url("/api/playback/silent.wav?duration=0.5")).send().await.unwrap();
    assert_eq!(full.status(), 200);
    assert_eq!(full.headers()["content-type"], "audio/wav");
    assert_eq!(full.headers()["accept-ranges"], "bytes");
    assert_eq!(full.bytes().await.unwrap().len(), 4044);
    let partial =
        h.http.get(h.url("/api/playback/silent.wav?duration=0.5")).header("range", "bytes=0-43").send().await.unwrap();
    assert_eq!(partial.status(), 206);
    assert_eq!(partial.headers()["content-range"], "bytes 0-43/4044");
    assert_eq!(&partial.bytes().await.unwrap()[..4], b"RIFF");
    let head = h.http.head(h.url("/api/playback/silent.wav?duration=2")).send().await.unwrap();
    assert_eq!(head.headers()["content-length"], "16044");
}

#[tokio::test]
async fn catalog_enrichment_is_best_effort() {
    let h = harness().await;
    let payload = json!({ "items": [{ "title": "Film", "year": 2020, "media": { "source": "tmdb", "type": "movie", "id": 1 } }] });
    let enriched = h.gateway.enrich_catalog_availability(payload.clone()).await;
    assert_eq!(enriched["items"][0]["inLibrary"], json!(false));
    h.gateway.core.kodi.set_config(crate::KodiConfig { address: "http://127.0.0.1:1/jsonrpc".into(), ..Default::default() });
    assert_eq!(h.gateway.enrich_catalog_availability(payload.clone()).await, payload);
}

#[tokio::test]
async fn download_pipes_yt_dlp_through_ffmpeg() {
    let h = harness().await;
    let response =
        h.http.get(h.url("/api/catalog/download/dQw4w9WgXcQ.mp4?title=Caf%C3%A9%3A%20live")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "video/mp4");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename=\"Cafe  live.mp4\"; filename*=UTF-8''Caf%C3%A9%20%20live.mp4"
    );
    assert_eq!(&response.bytes().await.unwrap()[..], b"MP4BYTES");
}

#[tokio::test]
async fn router_merges_with_host_routes_under_api_media() {
    let h = harness().await;
    let host = axum::Router::new()
        .nest("/api/media", axum::Router::new().route("/v1/ping", get(|| async { "media" })))
        .merge(h.gateway.router())
        .fallback(|| async { "static" });
    let base = serve(host).await;
    let text = async |path: &str| h.http.get(format!("{base}{path}")).send().await.unwrap().text().await.unwrap();
    assert_eq!(text("/api/media/v1/ping").await, "media");
    assert_eq!(text("/index.html").await, "static");
    assert_eq!(text("/api/unknown").await, r#"{"error":"Not found."}"#);
    assert!(text("/api/queue").await.contains("\"queue\""));
}

#[tokio::test]
async fn the_queue_waits_for_the_connection_and_skips_only_broken_videos() {
    let h = harness().await;
    for (id, title) in [("OFFLINEVIDE", "First"), ("BROKENVIDEO", "Broken"), ("ccccccccccc", "Third")] {
        h.post("/api/queue", video(id, title)).await;
    }
    h.sim.lock().active = true;
    h.gateway.core.poll().await;
    h.sim.lock().active = false;
    for _ in 0..5 {
        h.gateway.core.poll().await;
    }
    let (_, state) = h.get("/api/queue").await;
    let titles = |state: &Value| state["queue"].as_array().unwrap().iter().map(|item| item["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(titles(&state), ["First", "Broken", "Third"]);
    assert!(state["playback"]["error"].as_str().unwrap().contains("name resolution"), "{}", state["playback"]);

    // A video that is broken by itself does not hold up the others.
    let id = state["queue"][0]["queueId"].as_str().unwrap().to_owned();
    h.send(reqwest::Method::DELETE, &format!("/api/queue/{id}"), Value::Null).await;
    h.gateway.core.retry_queue_now();
    h.gateway.core.poll().await;
    h.gateway.core.poll().await;
    let (_, state) = h.get("/api/queue").await;
    assert_eq!((titles(&state).len(), &state["nowPlaying"]["title"]), (0, &json!("Third")));
}
