use super::*;
use crate::pairing::Pairing;
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
    routing::{get, post},
};
use gateway::{Gateway, GatewayConfig, LocalConfig, VideoOutput};
use tower::ServiceExt;

struct Client {
    app: Router,
    token: String,
    access: crate::access::Access,
}

impl Client {
    /// The remote's routes plus the assistant endpoint, behind pairing.
    async fn new(dir: &std::path::Path, routes: Router, screen: Option<Screen>) -> (Self, Pairing) {
        let pairing = Pairing::new(dir.join("devices.json")).unwrap();
        let token = pairing.local_agent(&dir.join("agent-token")).unwrap();
        let access = crate::access::Access::new(std::net::SocketAddr::from(([127, 0, 0, 1], 0)), true, false);
        let mcp = router(Mcp::new(routes.clone(), screen).await, access.clone());
        (Self { app: pairing.protect(routes.merge(mcp)), token, access }, pairing)
    }

    async fn post(&self, token: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
        let mut request = Request::post("/api/mcp").header(header::AUTHORIZATION, format!("Bearer {token}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A tool call as a current client sends it; the tool's data or its error text.
    async fn tool(&self, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {"name": name, "arguments": arguments, "_meta": {VERSION_KEY: MODERN}}});
        let headers = [("mcp-protocol-version", MODERN), ("mcp-method", "tools/call"), ("mcp-name", name)];
        let (status, answer) = self.post(token, &headers, body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let result = &answer["result"];
        assert_eq!(result["resultType"], "complete");
        match result["isError"] == true {
            true => Err(result["content"][0]["text"].as_str().unwrap().to_string()),
            false => Ok(result["structuredContent"].clone()),
        }
    }
}

#[tokio::test]
async fn current_and_handshake_clients_connect_and_strangers_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let (client, pairing) = Client::new(dir.path(), Router::new(), None).await;
    let token = client.token.as_str();
    let modern = |method: &str| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"_meta": {VERSION_KEY: MODERN}}});

    assert_eq!(client.post("guess", &[], modern("server/discover")).await.0, StatusCode::UNAUTHORIZED);
    // A web page in a browser on this network must not reach the endpoint.
    assert_eq!(client.post(token, &[("origin", "https://example.com")], modern("tools/list")).await.0, StatusCode::FORBIDDEN);
    let get = Request::get("/api/mcp").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap();
    assert_eq!(client.app.clone().oneshot(get).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);

    let (status, found) = client.post(token, &[], modern("server/discover")).await;
    assert_eq!((status, &found["result"]["supportedVersions"]), (StatusCode::OK, &json!([MODERN])));
    assert_eq!(found["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "lichtsaal");
    let (_, listed) = client.post(token, &[], modern("tools/list")).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    // Without a window or streaming there is nothing to show or to watch early.
    assert!(names.contains(&"choose_release") && !names.contains(&"show_on_screen") && !names.contains(&"watch_request"), "{names:?}");
    assert_eq!((listed["result"]["resultType"].as_str(), listed["result"]["cacheScope"].as_str()), (Some("complete"), Some("public")));

    let mut future = modern("tools/list");
    future["params"]["_meta"][VERSION_KEY] = json!("2099-01-01");
    let (status, refused) = client.post(token, &[], future).await;
    assert_eq!((status, &refused["error"]["code"], &refused["error"]["data"]["supported"]), (StatusCode::BAD_REQUEST, &json!(-32022), &json!([MODERN])));
    let (status, refused) = client.post(token, &[("mcp-method", "tools/call")], modern("tools/list")).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::BAD_REQUEST, &json!(-32020)));
    assert_eq!(client.post(token, &[], modern("resources/list")).await.0, StatusCode::NOT_FOUND);

    // Clients from before 2026-07-28 open with a handshake.
    let hello = json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}});
    let (status, welcome) = client.post(token, &[], hello).await;
    assert_eq!((status, &welcome["result"]["protocolVersion"], &welcome["id"]), (StatusCode::OK, &json!("2025-06-18"), &json!("a")));
    assert!(welcome["result"].get("resultType").is_none());
    assert_eq!(client.post(token, &[], json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await.0, StatusCode::ACCEPTED);
    let (_, listed) = client.post(token, &[("mcp-protocol-version", "2025-06-18")], json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    assert!(listed["result"]["tools"].as_array().is_some_and(|tools| !tools.is_empty()));
    let (status, unknown) = client.post(token, &[], json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "nope"}})).await;
    assert_eq!((status, &unknown["error"]["code"]), (StatusCode::OK, &json!(-32602)));

    // The token survives restarts, and forgetting every device does not lock the assistant out.
    assert_eq!(pairing.local_agent(&dir.path().join("agent-token")).unwrap(), token);
    pairing.forget_all().await.unwrap();
    assert_eq!(client.post(token, &[], modern("server/discover")).await.0, StatusCode::OK);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.path().join("agent-token")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn an_assistant_finds_plays_and_presents_library_titles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = root.join("library/Movies/Example (2021)");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Example (2021).mkv"), b"").unwrap();
    let output = Arc::new(crate::desktop_tests::Screen::default());
    let gateway = Gateway::new(GatewayConfig {
        data_dir: root.into(),
        yt_sync_base_url: String::new(),
        public_base_url: "http://127.0.0.1:8095".into(),
        local: Some(LocalConfig {
            library_dir: root.join("library"),
            movies_folder: "Movies".into(),
            series_folder: "TV Shows".into(),
            output: Some(output.clone()),
            metadata: None,
        }),
    })
    .await
    .unwrap();
    let tv = Screen::default();
    let (client, _) = Client::new(root, gateway.router(), Some(tv.clone())).await;
    let token = client.token.as_str();

    assert_eq!(client.tool(token, "search_library", json!({"query": "nothing"})).await.unwrap()["total"], 0);
    let found = client.tool(token, "search_library", json!({"query": "exam", "kind": "movies"})).await.unwrap();
    let movie = &found["items"][0];
    assert_eq!((movie["title"].as_str(), movie["year"].as_i64(), movie["type"].as_str()), (Some("Example"), Some(2021), Some("movies")));

    let shown = client
        .tool(token, "show_on_screen", json!({"heading": "Tonight", "items": [{"library": {"type": "movies", "id": movie["id"]}, "subtitle": "A calm one"}, {"title": "Second"}]}))
        .await
        .unwrap();
    assert_eq!(shown, json!({"shown": ["Example", "Second"], "seconds": 600, "visible": true}));
    let display = tv.subscribe().borrow().clone();
    let page = display.page.as_ref().unwrap().titles().unwrap();
    assert!(display.assistant && display.phones == 0);
    assert_eq!((page.section.as_str(), page.cards[0].title.as_str(), page.cards[0].meta.as_str()), ("Tonight", "Example", "A calm one"));
    assert!(client.tool(token, "show_on_screen", json!({"items": [{"subtitle": "nameless"}]})).await.unwrap_err().contains("title"));
    assert!(client.tool(token, "show_on_screen", json!({"view": "canvas", "items": [{"title": "x"}]})).await.is_err());

    // TV mode off switches assistants off with the rest of remote control.
    client.access.set(false);
    let (status, body) = client.post(token, &[], json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::FORBIDDEN, Some(SWITCHED_OFF)));
    client.access.set(true);
    assert_eq!(client.tool(token, "search_library", json!({"query": "nothing"})).await.unwrap()["total"], 0);

    let playing = client.tool(token, "play_library_item", json!({"type": "movies", "id": movie["id"]})).await.unwrap();
    assert!(output.state().active, "{playing}");
    client.tool(token, "control_playback", json!({"action": "volume", "volume": 30})).await.unwrap();
    assert_eq!(output.state().volume, 30.0);
    assert!(client.tool(token, "control_playback", json!({"action": "volume", "volume": 300})).await.is_err());
    client.tool(token, "control_playback", json!({"action": "stop"})).await.unwrap();
    assert!(!output.state().active);

    assert_eq!(client.tool(token, "clear_screen", json!({})).await.unwrap(), json!({"cleared": true}));
    assert_eq!(*tv.subscribe().borrow(), crate::screen::Display::default());
    gateway.shutdown();
}

#[tokio::test]
async fn an_assistant_browses_youtube_beyond_search() {
    let video = |id: &str| json!({"id": id, "title": format!("Video {id}"), "channelName": "Channel", "channelId": "UCabc", "duration": 61, "thumbnail": "https://i.ytimg.com/x.jpg", "source": "youtube"});
    let (first, second) = (video("aaaaaaaaaaa"), video("bbbbbbbbbbb"));
    let (home, results, uploads, related) = (json!([first, second]), json!([first, second]), json!([second, first]), json!([first, second]));
    let query = |uri: &axum::http::Uri| uri.query().unwrap_or_default().to_string();
    let routes = Router::new()
        .route("/api/catalog/home", get(move |uri: axum::http::Uri| async move { Json(json!({"personalized": true, "items": home, "nextPageToken": format!("after:{}", query(&uri))})) }))
        .route("/api/catalog/search", get(move |uri: axum::http::Uri| async move { Json(json!({"items": results, "channel": {"channelId": "UCabc", "channelName": "Channel"}, "nextOffset": 24, "asked": query(&uri)})) }))
        .route(
            "/api/catalog/channel/{id}",
            get(move |axum::extract::Path(id): axum::extract::Path<String>, uri: axum::http::Uri| async move {
                Json(json!({"id": id, "title": "Channel", "description": "d".repeat(900), "items": uploads, "nextOffset": query(&uri)}))
            }),
        )
        .route(
            "/api/catalog/watch/aaaaaaaaaaa",
            get(move || async move {
                Json(json!({"recommendations": related, "commentsDisabled": false, "nextPageToken": "more",
                    "comments": [{"id": "c", "author": "@ann", "text": "Great", "likeCount": "12", "replyCount": 2, "avatar": "https://x/a.jpg"}, {"author": "@two", "text": "Second"}]}))
            }),
        )
        .route("/api/catalog/watch/aaaaaaaaaaa/continuation", post(|Json(body): Json<Value>| async move { Json(json!({"comments": [{"author": "@bo", "text": body["continuation"]}], "nextPageToken": null})) }));
    let dir = tempfile::tempdir().unwrap();
    let (client, _) = Client::new(dir.path(), routes, None).await;
    let token = client.token.as_str();

    let home = client.tool(token, "youtube_home", json!({"limit": 1, "page": "p 2"})).await.unwrap();
    assert_eq!((&home["personalized"], home["items"].as_array().unwrap().len(), &home["nextPage"]), (&json!(true), 2, &json!("after:continuation=p+2")));
    assert_eq!(home["items"][0], json!({"id": "aaaaaaaaaaa", "title": "Video aaaaaaaaaaa", "channelName": "Channel", "channelId": "UCabc", "duration": 61, "thumbnail": "https://i.ytimg.com/x.jpg"}));

    let found = client.tool(token, "search_youtube", json!({"query": "the channel", "offset": 24, "limit": 1})).await.unwrap();
    assert_eq!((&found["channel"]["channelId"], &found["nextOffset"], found.get("asked")), (&json!("UCabc"), &json!(24), None));

    assert_eq!(found["items"][1]["id"], "bbbbbbbbbbb");

    let channel = client.tool(token, "youtube_channel", json!({"channel": "@name", "offset": 30, "limit": 1})).await.unwrap();
    assert_eq!((&channel["id"], &channel["nextOffset"], &channel["items"][0]["id"]), (&json!("@name"), &json!("offset=30"), &json!("bbbbbbbbbbb")));
    assert_eq!(channel["description"].as_str().unwrap().chars().count(), 400);
    assert_eq!(channel["items"][1]["id"], "aaaaaaaaaaa");

    let about = client.tool(token, "youtube_video", json!({"video_id": "aaaaaaaaaaa", "limit": 1})).await.unwrap();
    assert_eq!(about["comments"], json!([{"author": "@ann", "text": "Great", "likeCount": "12", "replyCount": 2}, {"author": "@two", "text": "Second"}]));
    assert_eq!((about["related"].as_array().unwrap().len(), &about["nextCommentsPage"], &about["commentsDisabled"]), (1, &json!("more"), &json!(false)));
    let more = client.tool(token, "youtube_video", json!({"video_id": "aaaaaaaaaaa", "comments_page": "more"})).await.unwrap();
    assert_eq!(more, json!({"comments": [{"author": "@bo", "text": "more"}]}));
}

#[tokio::test]
async fn the_assistant_picks_the_release_and_guests_cannot_download() {
    let candidate = |id: &str, score: i64, accepted: bool| {
        json!({"id": id, "title": format!("Film.2020.{id}"), "indexerName": "Local", "size": 4_200_000_000_i64, "seeders": 40, "peers": 2,
            "parsed": {"Resolution": "1080p", "Source": "", "Languages": ["en"]},
            "decision": {"accepted": accepted, "score": score, "reasons": [{"kind": "rejection", "message": "Too small for 1080p"}, {"kind": "score", "message": "Preferred source"}]}})
    };
    let search = json!({"items": [candidate("low", 10, true), candidate("bad", 99, false), candidate("best", 80, true)],
        "indexers": [{"indexerName": "Local", "resultCount": 3}, {"indexerName": "Down", "error": "timed out"}]});
    let asked = Arc::new(parking_lot::Mutex::new(Value::Null));
    let seen = asked.clone();
    let found = search.clone();
    let routes = Router::new()
        .route(
            "/api/media/v1/requests",
            post(move |Json(body): Json<Value>| async move {
                *seen.lock() = body;
                (StatusCode::CREATED, Json(json!({"id": "r1", "title": "Film", "status": "requested"})))
            }),
        )
        .route("/api/media/v1/requests/r1/releases/search", post(move || async move { Json(found) }))
        .route("/api/media/v1/requests/r2/releases/search", post(|| async { (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": {"message": "VPN is not connected"}}))) }))
        .route(
            "/api/media/v1/requests/r1/releases/{id}/select",
            post(|axum::extract::Path(id): axum::extract::Path<String>| async move {
                Json(json!({"request": {"id": "r1", "status": "release_selected", "selectedReleaseId": id}, "candidate": {"id": id, "title": "Film.2020.best", "decision": {"accepted": true, "score": 80}}, "job": {"id": "j"}}))
            }),
        )
        .route("/api/media/v1/requests/r1/watch", post(|Json(body): Json<Value>| async move { Json(json!({"asked": body})) }))
        .route("/api/media/v1/watch", get(|| async { Json(json!({"watch": {"phase": "buffering", "message": "Starts in about a minute.", "lowSeeders": false}})) }))
        .route(
            "/api/media/v1/activity",
            get(|| async {
                Json(json!({"requests": [{"id": "r1", "title": "Film", "status": "downloading"}, {"id": "r9", "title": "Other", "status": "available"}],
                    "downloads": [{"requestId": "r1", "state": "downloading", "progress": 0.25, "totalBytes": 4000, "completedBytes": 1000, "downloadRate": 100, "seeders": 12, "peers": 3}]}))
            }),
        );
    let dir = tempfile::tempdir().unwrap();
    let (client, pairing) = Client::new(dir.path(), routes, None).await;
    let token = client.token.as_str();

    let pair = Request::post("/api/pair").header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"code": pairing.remote}).to_string())).unwrap();
    let cookie = client.app.clone().oneshot(pair).await.unwrap().headers()[header::SET_COOKIE].to_str().unwrap().to_string();
    let guest = cookie.split_once('=').unwrap().1.split(';').next().unwrap();
    let wanted = json!({"type": "movie", "id": "tt0133093", "title": "Film", "quality": "4k"});
    assert!(client.tool(guest, "request_title", wanted.clone()).await.unwrap_err().contains("household"));
    assert!(asked.lock().is_null());
    assert!(client.tool(guest, "list_activity", json!({})).await.is_ok());

    // The whole way to the download is automatic unless the assistant asks to choose.
    let automatic = client.tool(token, "request_title", wanted.clone()).await.unwrap();
    assert!(asked.lock().get("autoDownload").is_none() && automatic.get("releases").is_none(), "{automatic}");
    assert_eq!((&automatic["request"]["id"], automatic["download"].is_string()), (&json!("r1"), true));
    let mut wanted = wanted;
    wanted["choose"] = json!(true);
    let requested = client.tool(token, "request_title", wanted).await.unwrap();
    assert_eq!(
        *asked.lock(),
        json!({"media": {"source": "imdb", "type": "movie", "id": "tt0133093"}, "title": "Film", "scope": {"kind": "movie"}, "qualityProfile": "4k", "requestedBy": "assistant:mcp", "autoDownload": false})
    );
    let ids: Vec<&str> = requested["releases"].as_array().unwrap().iter().map(|release| release["id"].as_str().unwrap()).collect();
    assert_eq!((ids, &requested["acceptedCount"], &requested["request"]["id"]), (vec!["best", "low", "bad"], &json!(2), &json!("r1")));
    assert_eq!(requested["releases"][0], json!({"id": "best", "title": "Film.2020.best", "indexerName": "Local", "seeders": 40, "peers": 2,
        "sizeGb": 4.2, "resolution": "1080p", "languages": ["en"], "accepted": true, "score": 80}));
    assert_eq!(requested["releases"][2]["rejectedBecause"], json!(["Too small for 1080p"]));
    assert_eq!(requested["failedIndexers"], json!([{"indexerName": "Down", "error": "timed out"}]));
    assert!(client.tool(token, "request_title", json!({"type": "tv", "id": "1", "title": "Show"})).await.unwrap_err().contains("season"));
    assert!(client.tool(token, "find_releases", json!({"request_id": "r2", "refresh": true})).await.unwrap_err().contains("VPN"));

    let chosen = client.tool(token, "choose_release", json!({"request_id": "r1", "release_id": "best"})).await.unwrap();
    assert_eq!((&chosen["request"]["status"], &chosen["chosen"]["id"]), (&json!("release_selected"), &json!("best")));
    let activity = client.tool(token, "list_activity", json!({"request_id": "r1"})).await.unwrap();
    assert_eq!(activity["requests"].as_array().unwrap().len(), 1);
    assert_eq!((&activity["requests"][0]["download"]["secondsLeft"], &activity["requests"][0]["download"]["seeders"]), (&json!(30.0), &json!(12)));
    assert!(client.tool(token, "list_activity", json!({"request_id": "missing"})).await.is_err());

    // Offered because this build answers the watch route.
    assert!(client.tool(guest, "watch_request", json!({"request_id": "r1"})).await.is_err());
    let watching = client.tool(token, "watch_request", json!({"request_id": "r1"})).await.unwrap();
    assert_eq!(watching["watch"]["message"], "Starts in about a minute.");
    assert_eq!(client.tool(guest, "watch_status", json!({})).await.unwrap()["watch"]["phase"], "buffering");
}

#[tokio::test]
async fn an_assistant_prints_and_refreshes_an_a2ui_board() {
    let routes = Router::new().route("/api/queue", get(|| async { Json(json!({"nowPlaying": null, "playback": {}, "queue": []})) }));
    let dir = tempfile::tempdir().unwrap();
    let tv = Screen::default();
    let (client, _) = Client::new(dir.path(), routes, Some(tv.clone())).await;
    let token = client.token.as_str();
    let board = || match tv.subscribe().borrow().page.clone() {
        Some(crate::screen::Page::Board(board)) => board,
        other => panic!("{other:?}"),
    };

    let (_, listed) = client.post(token, &[], json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": {VERSION_KEY: MODERN}}})).await;
    let show = listed["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "show_on_screen").unwrap().clone();
    assert_eq!(show["inputSchema"]["properties"]["view"]["enum"], json!(["titles", "a2ui"]));
    assert!(show["inputSchema"]["properties"]["messages"]["description"].as_str().unwrap().contains("subway"));

    let sample: Value = serde_json::from_str(include_str!("../../../../design/boards/sample.json")).unwrap();
    let shown = client.tool(token, "show_on_screen", sample).await.unwrap();
    assert_eq!((&shown["shown"]["surfaceId"], &shown["seconds"], &shown["visible"]), (&json!("evening"), &json!(900), &json!(true)));
    let first = board();
    assert!(tv.subscribe().borrow().assistant);

    // Refreshing the departures needs only the data, and the page keeps its place.
    let refresh = json!({"view": "a2ui", "messages": [{"version": "1.0", "updateDataModel": {"surfaceId": "evening", "path": "/transit/departures/0/due", "value": "1 min"}}]});
    client.tool(token, "show_on_screen", refresh).await.unwrap();
    let second = board();
    assert_ne!(first.root, second.root);
    assert!(second.as_of >= first.as_of);
    assert!(format!("{:?}", second.root).contains("1 min"));

    let invalid = json!({"view": "a2ui", "messages": [{"version": "1.0", "updateComponents": {"surfaceId": "evening", "components": [{"id": "go", "component": "Button", "child": "x"}]}}]});
    let error = client.tool(token, "show_on_screen", invalid).await.unwrap_err();
    assert!(error.contains("\"code\": \"VALIDATION_FAILED\"") && error.contains("/messages/0/updateComponents/components/0/component"), "{error}");
    assert_eq!(board(), second);
    assert!(client.tool(token, "show_on_screen", json!({"view": "a2ui"})).await.unwrap_err().contains("messages"));

    let delete = json!({"view": "a2ui", "messages": [{"version": "1.0", "deleteSurface": {"surfaceId": "evening"}}]});
    assert_eq!(client.tool(token, "show_on_screen", delete.clone()).await.unwrap(), json!({"cleared": true}));
    assert_eq!(*tv.subscribe().borrow(), crate::screen::Display::default());
    assert!(client.tool(token, "show_on_screen", delete).await.unwrap_err().contains("createSurface"));
    // Titles still work as before and replace a board.
    client.tool(token, "show_on_screen", serde_json::from_str(include_str!("../../../../design/boards/sample.json")).unwrap()).await.unwrap();
    client.tool(token, "show_on_screen", json!({"items": [{"title": "Second"}]})).await.unwrap();
    assert!(tv.subscribe().borrow().page.as_ref().unwrap().titles().is_some());
    assert_eq!(client.tool(token, "clear_screen", json!({})).await.unwrap(), json!({"cleared": true}));
}
