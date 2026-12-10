//! Router-level tests. Nothing here talks to YouTube or launches a browser: every
//! request either needs no network or fails validation before any network call.

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::config::Settings;
use crate::{YtSession, YtSessionConfig};

const FIXTURE_KEY: &str = "fixture-installation-secret-0123456789abcdef";
const FIXTURE_COOKIE: &str =
    "SID=fixture-sid; SAPISID=fixture/sapisid; PREF=f6=40000000&tz=Europe.Berlin; note=grüße";

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ytsession-{name}-{}", crate::js::random_uuid()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn settings(&self, allowed_origin: Option<&str>) -> Settings {
        let config = YtSessionConfig {
            data_dir: self.0.clone(),
            allowed_origin: allowed_origin.map(str::to_owned),
        };
        let mut settings = Settings::defaults(&config);
        // Never pick up a real browser or yt-dlp from the machine running the tests.
        settings.browser_executable = Some("/nonexistent/ytsession-test-browser".to_owned());
        settings.browser_profile_dir = self.0.join("browser-profile");
        settings.browser_debug_port = 9;
        settings.yt_dlp_bin = "/nonexistent/ytsession-test-yt-dlp".to_owned();
        settings
    }

    fn install_node_fixture(&self) {
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/node-session.json");
        std::fs::copy(fixture, self.0.join("youtube-session.json")).unwrap();
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(
            body.map(|body| Body::from(body.to_owned()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (parts.status, parts.headers, json)
}

async fn signed_out(dir: &TestDir) -> YtSession {
    YtSession::with_settings(dir.settings(None)).await.unwrap()
}

async fn with_node_session(dir: &TestDir) -> YtSession {
    dir.install_node_fixture();
    let mut settings = dir.settings(None);
    settings.encryption_key = Some(FIXTURE_KEY.to_owned());
    YtSession::with_settings(settings).await.unwrap()
}

#[tokio::test]
async fn node_encrypted_session_file_decrypts() {
    let dir = TestDir::new("node-fixture");
    let session = with_node_session(&dir).await;
    assert_eq!(
        session.service.health(),
        json!({"ok": true, "connected": true, "queuedWatchEvents": 1})
    );
    assert_eq!(
        session.session_info(),
        json!({
            "connected": true,
            "label": "Local browser session",
            "updatedAt": 1765324800000_i64,
            "cookieNames": ["SID", "SAPISID", "PREF", "note"],
            "capabilities": {"personalizedHome": true, "watchFeedbackRelay": true}
        })
    );

    // Byte-for-byte check of the decrypted cookie header, straight from the store.
    let store = crate::session_store::SessionStore::with_passphrase(
        dir.0.join("youtube-session.json"),
        FIXTURE_KEY,
    );
    assert_eq!(store.load().await.cookie_header(), Some(FIXTURE_COOKIE));
}

#[tokio::test]
async fn node_session_survives_via_the_gateway_installation_secret() {
    // No YT_SYNC_ENCRYPTION_KEY: the key is the gateway's installationSecret in state.json.
    let dir = TestDir::new("installation-secret");
    dir.install_node_fixture();
    std::fs::write(
        dir.0.join("state.json"),
        json!({"installationSecret": FIXTURE_KEY, "queue": []}).to_string(),
    )
    .unwrap();
    let session = YtSession::with_settings(dir.settings(None)).await.unwrap();
    assert_eq!(session.session_info()["connected"], true);
    assert!(!dir.0.join("youtube-session.secret").exists());
}

#[tokio::test]
async fn wrong_key_starts_signed_out_instead_of_failing() {
    let dir = TestDir::new("wrong-key");
    dir.install_node_fixture();
    let mut settings = dir.settings(None);
    settings.encryption_key = Some("some other key".to_owned());
    let session = YtSession::with_settings(settings).await.unwrap();
    assert_eq!(session.session_info()["connected"], false);
    // watchEvents are restored before decryption fails, exactly like the Node loader.
    assert_eq!(session.service.health()["queuedWatchEvents"], 1);
}

#[tokio::test]
async fn health_and_signed_out_session_shapes() {
    let dir = TestDir::new("signed-out");
    let router = signed_out(&dir).await.router();

    let (status, headers, body) = send(&router, Method::GET, "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(
        body,
        json!({"ok": true, "connected": false, "queuedWatchEvents": 0})
    );
    // The Node server answered /health for every method.
    assert_eq!(
        send(&router, Method::POST, "/health", None).await.0,
        StatusCode::OK
    );

    let (status, _, body) = send(&router, Method::GET, "/api/ytsync/session", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body.to_string(),
        r#"{"connected":false,"label":null,"updatedAt":null,"cookieNames":[],"capabilities":{"personalizedHome":false,"watchFeedbackRelay":false}}"#
    );
}

#[tokio::test]
async fn cors_headers_follow_the_configured_origin() {
    let dir = TestDir::new("cors");
    let default_origin = signed_out(&dir).await.router();
    let (_, headers, _) = send(&default_origin, Method::GET, "/health", None).await;
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(
        headers["access-control-allow-methods"],
        "GET,POST,DELETE,OPTIONS"
    );
    assert_eq!(headers["access-control-allow-headers"], "Content-Type");

    let restricted = YtSession::with_settings(dir.settings(Some("https://remote.example")))
        .await
        .unwrap()
        .router();
    for (method, uri) in [
        (Method::GET, "/api/ytsync/session"),
        (Method::GET, "/missing"),
        (Method::POST, "/api/ytsync/watch"),
        (Method::OPTIONS, "/api/ytsync/session/import"),
    ] {
        let (_, headers, _) = send(&restricted, method, uri, None).await;
        assert_eq!(
            headers["access-control-allow-origin"],
            "https://remote.example"
        );
    }
}

#[tokio::test]
async fn options_preflight_is_204_everywhere() {
    let dir = TestDir::new("options");
    let router = signed_out(&dir).await.router();
    for uri in ["/api/ytsync/watch", "/health", "/anything/else"] {
        let (status, headers, body) = send(&router, Method::OPTIONS, uri, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(body, Value::Null);
        assert_eq!(headers["access-control-allow-origin"], "*");
    }
}

#[tokio::test]
async fn unknown_paths_and_wrong_methods_are_json_404s() {
    let dir = TestDir::new("not-found");
    let router = signed_out(&dir).await.router();
    for (method, uri) in [
        (Method::GET, "/"),
        (Method::GET, "/api/ytsync/unknown"),
        (Method::POST, "/api/ytsync/session"),
        (Method::GET, "/api/ytsync/session/import"),
        (Method::POST, "/api/ytsync/home"),
        (Method::DELETE, "/api/ytsync/watch"),
        (Method::GET, "/api/ytsync/watch-context/continuation"),
        (Method::PUT, "/api/ytsync/browser"),
    ] {
        let (status, headers, body) = send(&router, method.clone(), uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(body, json!({"error": "Not found"}));
    }
}

#[tokio::test]
async fn validation_failures_are_400_with_the_node_messages() {
    let dir = TestDir::new("validation");
    let router = signed_out(&dir).await.router();
    let cases: [(Method, &str, Option<&str>, &str); 10] = [
        (
            Method::GET,
            "/api/ytsync/home",
            None,
            "No YouTube session connected.",
        ),
        (
            Method::GET,
            "/api/ytsync/home?continuation=abc",
            None,
            "No YouTube session connected.",
        ),
        (
            Method::GET,
            "/api/ytsync/watch-context",
            None,
            "A valid YouTube video id is required.",
        ),
        (
            Method::GET,
            "/api/ytsync/watch-context?id=bad%20id",
            None,
            "A valid YouTube video id is required.",
        ),
        (
            Method::POST,
            "/api/ytsync/watch-context/continuation",
            Some(r#"{"videoId":"nope","continuation":"x"}"#),
            "A valid YouTube video id is required.",
        ),
        (
            Method::POST,
            "/api/ytsync/watch-context/continuation",
            Some("{oops"),
            "Invalid JSON body.",
        ),
        (
            Method::POST,
            "/api/ytsync/watch",
            Some(r#"{"videoId":"short"}"#),
            "A valid YouTube video id is required.",
        ),
        (
            Method::POST,
            "/api/ytsync/watch",
            Some(r#"{"videoId":"dQw4w9WgXcQ"}"#),
            "No YouTube session connected.",
        ),
        (
            Method::POST,
            "/api/ytsync/session/import",
            None,
            "Provide a YouTube cookie header or Netscape cookie export.",
        ),
        (
            Method::POST,
            "/api/ytsync/session/import",
            Some("not json"),
            "Invalid JSON body.",
        ),
    ];
    for (method, uri, body, message) in cases {
        let (status, _, payload) = send(&router, method.clone(), uri, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}");
        assert_eq!(payload, json!({"error": message}), "{method} {uri}");
    }

    let foreign = json!({"cookieHeader": ".example.com\tTRUE\t/\tTRUE\t0\tevil\t1"}).to_string();
    let (status, _, payload) = send(
        &router,
        Method::POST,
        "/api/ytsync/session/import",
        Some(&foreign),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        payload["error"]
            .as_str()
            .unwrap()
            .starts_with("No supported YouTube account cookies")
    );
}

#[tokio::test]
async fn home_continuation_without_a_fresh_home_is_rejected_before_any_request() {
    let dir = TestDir::new("home-continuation");
    let router = with_node_session(&dir).await.router();
    let (status, _, payload) = send(
        &router,
        Method::GET,
        "/api/ytsync/home?continuation=TOKEN",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        payload,
        json!({"error": "The Home continuation has expired. Refresh Home and try again."})
    );
}

#[tokio::test]
async fn deleting_the_session_clears_state_and_rewrites_the_file() {
    let dir = TestDir::new("delete");
    let session = with_node_session(&dir).await;
    let router = session.router();

    let (status, _, body) = send(&router, Method::DELETE, "/api/ytsync/session", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true}));

    let (_, _, health) = send(&router, Method::GET, "/health", None).await;
    assert_eq!(
        health,
        json!({"ok": true, "connected": false, "queuedWatchEvents": 0})
    );
    let file = std::fs::read_to_string(dir.0.join("youtube-session.json")).unwrap();
    assert_eq!(file, "{\n  \"session\": null,\n  \"watchEvents\": []\n}");
}

#[tokio::test]
async fn responses_and_the_session_file_never_expose_cookie_values() {
    let dir = TestDir::new("no-leak");
    let session = with_node_session(&dir).await;
    let router = session.router();
    for uri in ["/health", "/api/ytsync/session", "/api/ytsync/browser"] {
        let (_, _, body) = send(&router, Method::GET, uri, None).await;
        let text = body.to_string();
        assert!(
            !text.contains("fixture-sid") && !text.contains("fixture/sapisid"),
            "{uri} leaked a cookie value"
        );
    }
    // A rewrite by the Rust code keeps the cookie encrypted and readable with the same key.
    session.service.clear_session().await.unwrap();
    let rewritten = std::fs::read_to_string(dir.0.join("youtube-session.json")).unwrap();
    assert!(!rewritten.contains("fixture-sid"));
}

#[tokio::test]
async fn router_works_when_nested_under_a_prefix() {
    let dir = TestDir::new("nested");
    let session = with_node_session(&dir).await;
    let app = Router::new().nest("/internal/ytsession", session.router());

    let (status, _, body) = send(&app, Method::GET, "/internal/ytsession/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["connected"], true);

    let (status, headers, body) = send(
        &app,
        Method::GET,
        "/internal/ytsession/api/ytsync/session",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(body["label"], "Local browser session");

    let (status, _, body) = send(
        &app,
        Method::GET,
        "/internal/ytsession/api/ytsync/nope",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error": "Not found"}));

    let (status, _, _) = send(
        &app,
        Method::OPTIONS,
        "/internal/ytsession/api/ytsync/watch",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The un-prefixed path is not served by the nested router.
    assert_eq!(
        send(&app, Method::GET, "/health", None).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn browser_routes_report_a_missing_browser_without_launching_anything() {
    let dir = TestDir::new("browser");
    let router = signed_out(&dir).await.router();

    let (status, _, body) = send(&router, Method::GET, "/api/ytsync/browser", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["supported"], false);
    assert_eq!(body["ready"], false);
    assert_eq!(body["browser"], Value::Null);
    assert_eq!(body["account"]["connected"], false);

    let (status, _, body) = send(&router, Method::POST, "/api/ytsync/browser/start", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .starts_with("Chrome or Chromium was not found")
    );

    let (status, _, body) = send(&router, Method::POST, "/api/ytsync/browser/complete", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "The sign-in browser is not ready. Open it and finish signing in first."})
    );

    let (status, _, body) = send(&router, Method::DELETE, "/api/ytsync/browser", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true}));
}
