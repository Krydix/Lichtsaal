//! Pairing codes exist only for this process. Persist only digests of the
//! independent, random credentials issued to each browser.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

const LIFETIME: u64 = 90 * 86400;
#[derive(Clone, Serialize, Deserialize)]
struct Device {
    admin: bool,
    #[serde(default)]
    household: bool,
    expiry: u64,
}

#[derive(Clone)]
pub struct Pairing {
    pub screen: crate::screen::Screen,
    pub remote: String,
    pub admin: String,
    pub household: String,
    pub(crate) native_settings: bool,
    /// Digest of the token of assistants on this computer. Never a device:
    /// it grants household rights and survives "forget all devices".
    agent: Arc<parking_lot::Mutex<Option<String>>>,
    devices: Arc<Mutex<BTreeMap<String, Device>>>,
    attempts: Arc<parking_lot::Mutex<Vec<Instant>>>,
    path: PathBuf,
}

fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}
/// Who passed the pairing check, for handlers that decide by role.
#[derive(Clone, Copy)]
pub(crate) struct Caller {
    pub household: bool,
}

fn credential(headers: &HeaderMap) -> String {
    // Assistants are not browsers and send their credential as a bearer token.
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty());
    if let Some(token) = bearer {
        return hash(token);
    }
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            // Accept existing 90-day credentials until they expire. Prefer the
            // current cookie regardless of the order sent by the browser.
            let find = |name: &str| v.split(';').find_map(|s| s.trim().strip_prefix(name));
            find("lichtsaal_device=").or_else(|| find("kodiyt_device="))
        })
        .map(hash)
        .unwrap_or_default()
}
fn denied(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

impl Pairing {
    pub fn new(path: PathBuf) -> anyhow::Result<Self> {
        let mut devices: BTreeMap<String, Device> = match platform::files::read_private(&path, |bytes| serde_json::from_slice(bytes)) {
            Ok(devices) => devices.unwrap_or_default(),
            // Pairing again is easier than an app that does not start.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        // Old non-owner cookies predate roles. Do not silently grant download access.
        devices.retain(|_, d| (d.admin || d.household) && d.expiry > now());
        Ok(Self {
            household: format!("{:09}", rand::random_range(0..1_000_000_000u32)),
            native_settings: false,
            agent: Default::default(),
            screen: Default::default(),
            remote: format!("{:08}", rand::random_range(0..100_000_000u32)),
            admin: format!("{:010}", rand::random_range(0..10_000_000_000u64)),
            devices: Arc::new(Mutex::new(devices)),
            attempts: Default::default(),
            path,
        })
    }

    /// The token for assistants on this computer, created on first use. It
    /// lives in the private data folder, which only this user can read.
    pub(crate) fn local_agent(&self, path: &std::path::Path) -> anyhow::Result<String> {
        use std::io::Write;
        let valid = |token: &str| token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit());
        let token = match std::fs::read_to_string(path) {
            Ok(token) if valid(token.trim()) => token.trim().to_string(),
            _ => {
                let token: String = rand::random::<[u8; 32]>().iter().map(|n| format!("{n:02x}")).collect();
                let _ = std::fs::remove_file(path);
                platform::private_file().open(path)?.write_all(token.as_bytes())?;
                token
            }
        };
        *self.agent.lock() = Some(hash(&token));
        Ok(token)
    }

    fn device(&self, devices: &BTreeMap<String, Device>, key: &str) -> Option<Device> {
        if self.agent.lock().as_deref() == Some(key) {
            return Some(Device { admin: false, household: true, expiry: u64::MAX });
        }
        devices.get(key).filter(|d| d.expiry > now()).cloned()
    }

    // Serialize screen claims with credential revocation.
    pub(crate) async fn with_device<T>(&self, headers: &HeaderMap, f: impl FnOnce(String) -> T) -> Result<T, StatusCode> {
        let key = credential(headers);
        let devices = self.devices.lock().await;
        if !devices.get(&key).is_some_and(|d| d.expiry > now()) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(f(key))
    }

    /// Only the window owns this capability. There is no HTTP route to it.
    pub(crate) async fn forget_all(&self) -> anyhow::Result<()> {
        let mut devices = self.devices.lock().await;
        self.persist(&BTreeMap::new()).await?;
        devices.clear();
        self.screen.retain(|_| false);
        Ok(())
    }

    pub fn protect(&self, router: Router) -> Router {
        let routes = Router::new().route("/api/pair", get(identity).post(pair).delete(forget)).with_state(self.clone());
        router.merge(routes).layer(middleware::from_fn_with_state(self.clone(), authorize))
    }

    async fn persist(&self, devices: &BTreeMap<String, Device>) -> anyhow::Result<()> {
        let persistent: BTreeMap<_, _> = devices.iter().filter(|(_, d)| d.admin || d.household).collect();
        platform::files::write_private(&self.path, &serde_json::to_vec(&persistent)?)?;
        // A device that was forgotten must not return with an old copy.
        platform::files::forget_copies(&self.path);
        Ok(())
    }
}

fn admin_only(method: &Method, path: &str) -> bool {
    path.starts_with("/api/account/")
        || path == "/api/kodi/scan"
        || path.starts_with("/api/settings/")
        || path.starts_with("/api/media/v1/settings/")
        || path.starts_with("/api/devices/")
        || (path.starts_with("/api/vpn/") && path != "/api/vpn/status")
        || (path == "/api/player" && method == Method::PUT)
}
async fn authorize(State(pairing): State<Pairing>, mut req: Request, next: Next) -> Response {
    let path = req.extensions().get::<axum::extract::OriginalUri>().map_or_else(|| req.uri().path(), |original| original.0.path());
    if !path.starts_with("/api/") || path.starts_with("/api/stream/") {
        return next.run(req).await;
    }
    let headers = req.headers();
    if let Some(origin) = headers.get(header::ORIGIN) {
        let host = headers.get(header::HOST).and_then(|s| s.to_str().ok()).unwrap_or("");
        if !["http", "https"].iter().any(|scheme| origin == format!("{scheme}://{host}").as_str()) {
            return denied(StatusCode::FORBIDDEN, "Open the remote from its own address.");
        }
    }
    if path == "/api/pair" {
        return next.run(req).await;
    }
    let device = pairing.device(&*pairing.devices.lock().await, &credential(headers));
    let Some(device) = device else {
        return denied(StatusCode::UNAUTHORIZED, "Pair this device with Lichtsaal.");
    };
    if !device.admin && admin_only(req.method(), path) {
        return denied(StatusCode::FORBIDDEN, "Unlock administrator settings on this device.");
    }
    if pairing.native_settings && req.method() != Method::GET
        && (path.starts_with("/api/account/") || path.starts_with("/api/media/v1/settings/")
            || path.starts_with("/api/vpn/") || path.starts_with("/api/settings/kodi")) {
        return denied(StatusCode::FORBIDDEN, "Configure accounts and downloads in the Lichtsaal desktop app.");
    }
    if !device.admin && !device.household && path.starts_with("/api/media/v1/requests/")
        && (req.method() != Method::GET || path.contains("/releases")) {
        return denied(StatusCode::FORBIDDEN, "A household member must approve this request.");
    }
    // Starting a film searches and downloads; like a request, that is for the household.
    if !device.admin && !device.household && path.starts_with("/api/media/v1/watch") && req.method() != Method::GET {
        return denied(StatusCode::FORBIDDEN, "A household member must approve this request.");
    }
    if (pairing.native_settings || !device.admin) && path == "/api/vpn/status" {
        req.extensions_mut().insert(crate::vpn::Remote);
    }
    req.extensions_mut().insert(Caller { household: device.household || device.admin });
    next.run(req).await
}

async fn identity(State(pairing): State<Pairing>, headers: HeaderMap) -> Response {
    let devices = pairing.devices.lock().await;
    let device = devices.get(&credential(&headers)).filter(|d| d.expiry > now());
    ([(header::CACHE_CONTROL, "no-store")], Json(json!({"paired":device.is_some(),"admin":device.is_some_and(|d|d.admin),"household":device.is_some_and(|d|d.household || d.admin),"nativeSettings":pairing.native_settings}))).into_response()
}

#[derive(Deserialize)]
struct Code {
    code: String,
}
async fn pair(State(pairing): State<Pairing>, headers: HeaderMap, Json(input): Json<Code>) -> Response {
    let household = input.code == pairing.household;
    let admin = input.code == pairing.admin;
    {
        let mut attempts = pairing.attempts.lock();
        attempts.retain(|t| t.elapsed().as_secs() < 60);
        if attempts.len() >= 8 {
            return denied(StatusCode::TOO_MANY_REQUESTS, "Wait one minute and try again.");
        }
        if !admin && !household && input.code != pairing.remote {
            attempts.push(Instant::now());
            return denied(StatusCode::FORBIDDEN, "Check the code in the Lichtsaal desktop app.");
        }
    }
    let mut devices = pairing.devices.lock().await;
    let mut next = devices.clone();
    next.retain(|_, device| device.expiry > now());
    let previous = next.remove(&credential(&headers));
    let household = household || admin || previous.as_ref().is_some_and(|d| d.household || d.admin);
    let lifetime = if household { LIFETIME } else { 12 * 3600 };
    let admin = admin || previous.is_some_and(|device| device.admin);
    if next.len() >= 128 {
        return denied(StatusCode::CONFLICT, "Remove unused devices from Settings.");
    }
    let token: String = rand::random::<[u8; 32]>().iter().map(|n| format!("{n:02x}")).collect();
    next.insert(hash(&token), Device { admin, household, expiry: now() + lifetime });
    if pairing.persist(&next).await.is_err() {
        return denied(StatusCode::INTERNAL_SERVER_ERROR, "Could not save this device.");
    }
    pairing.screen.retain(|key| next.contains_key(key));
    *devices = next;
    if !admin {
        pairing.screen.joined();
    }
    let cookie = format!("lichtsaal_device={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={lifetime}");
    ([(header::SET_COOKIE, cookie)], Json(json!({"paired":true,"admin":admin,"household":household,"nativeSettings":pairing.native_settings}))).into_response()
}
async fn forget(
    State(pairing): State<Pairing>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<BTreeMap<String, String>>,
) -> Response {
    let key = credential(&headers);
    let mut devices = pairing.devices.lock().await;
    let mut next = devices.clone();
    let others = params.contains_key("others");
    if others {
        if !next.get(&key).is_some_and(|d| d.admin && d.expiry > now()) {
            return denied(StatusCode::FORBIDDEN, "Administrator access required.");
        }
        next.retain(|k, _| *k == key);
    } else {
        next.remove(&key);
    }
    if pairing.persist(&next).await.is_err() {
        return denied(StatusCode::INTERNAL_SERVER_ERROR, "Could not remove devices.");
    }
    pairing.screen.retain(|key| next.contains_key(key));
    *devices = next;
    Json(json!({"ok":true})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;
    #[tokio::test]
    async fn pairing_persists_separate_roles_and_revokes() {
        let dir = tempfile::tempdir().unwrap();
        let mut pairing = Pairing::new(dir.path().join("devices.json")).unwrap();
        pairing.native_settings = true;
        let routes = || {
            Router::new()
                .route("/api/settings/quality", axum::routing::put(|| async { "ok" }))
                .nest("/api/media/v1", Router::new().route("/settings/tmdb", get(|| async { "ok" })))
                .route("/api/media/v1/requests/monitors", axum::routing::post(|| async { "ok" }))
                .route("/api/media/v1/requests/123/releases", get(|| async { "ok" }))
                .route("/api/vpn/config", axum::routing::put(|| async { "ok" }))
                .route("/api/status", get(|| async { "ok" }))
                .route("/api/account/session", get(|| async { "ok" }))
        };
        let app = pairing.protect(routes());
        let access = |app: Router, path: &str, cookie: &str| {
            app.oneshot(Request::builder().uri(path).header("cookie", cookie).body(Body::empty()).unwrap())
        };
        assert_eq!(access(app.clone(), "/api/status", "").await.unwrap().status(), 401);
        let login = |code: &str| {
            app.clone().oneshot(
                Request::post("/api/pair")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"code":code}).to_string()))
                    .unwrap(),
            )
        };
        assert_eq!(login("invalid").await.unwrap().status(), 403);
        let cross_site = Request::post("/api/pair")
            .header("content-type", "application/json")
            .header("host", "localhost:8095")
            .header("origin", "http://other.invalid")
            .body(Body::from(json!({"code":pairing.remote}).to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(cross_site).await.unwrap().status(), 403);
        let guest = login(&pairing.remote).await.unwrap().headers()[header::SET_COOKIE].to_str().unwrap().to_string();
        let cookie = login(&pairing.household).await.unwrap().headers()[header::SET_COOKIE].to_str().unwrap().to_string();
        let admin = login(&pairing.admin).await.unwrap().headers()[header::SET_COOKIE].to_str().unwrap().to_string();
        assert_eq!(access(app.clone(), "/api/media/v1/settings/tmdb", &cookie).await.unwrap().status(), 403);
        assert_eq!(access(app.clone(), "/api/media/v1/settings/tmdb", "").await.unwrap().status(), 401);
        assert_eq!(access(app.clone(), "/api/account/session", &cookie).await.unwrap().status(), 403);
        assert_eq!(access(app.clone(), "/api/account/session", &admin).await.unwrap().status(), 200);
        let quality = Request::put("/api/settings/quality").header("cookie", &cookie).body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(quality).await.unwrap().status(), 403);
        for path in ["/api/settings/languages", "/api/settings/series-option"] {
            let req = Request::put(path).header("cookie", &cookie).body(Body::empty()).unwrap();
            assert_eq!(app.clone().oneshot(req).await.unwrap().status(), 403);
        }
        for (device, status) in [(&guest, 403), (&cookie, 200)] {
            let follow = Request::post("/api/media/v1/requests/monitors").header("cookie", device).body(Body::empty()).unwrap();
            assert_eq!(app.clone().oneshot(follow).await.unwrap().status(), status);
        }
        let release = "/api/media/v1/requests/123/releases";
        assert_eq!(access(app.clone(), release, &guest).await.unwrap().status(), 403);
        assert_eq!(access(app.clone(), release, &cookie).await.unwrap().status(), 200);
        let change = Request::put("/api/vpn/config").header("cookie", &admin).body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(change).await.unwrap().status(), 403);
        let restored = Pairing::new(pairing.path.clone()).unwrap().protect(routes());
        assert_eq!(access(restored.clone(), "/api/status", &guest).await.unwrap().status(), 401);
        assert!(cookie.starts_with("lichtsaal_device="));
        let old_cookie = cookie.replacen("lichtsaal_device=", "kodiyt_device=", 1);
        assert_eq!(access(restored.clone(), "/api/status", &old_cookie).await.unwrap().status(), 200);
        let both = format!("{old_cookie}; lichtsaal_device=revoked");
        assert_eq!(access(restored.clone(), "/api/status", &both).await.unwrap().status(), 401);
        assert_eq!(access(restored.clone(), "/api/status", &cookie).await.unwrap().status(), 200);
        let remove = Request::delete("/api/pair?others=1").header("cookie", admin).body(Body::empty()).unwrap();
        assert_eq!(restored.clone().oneshot(remove).await.unwrap().status(), 200);
        assert_eq!(access(restored, "/api/status", &cookie).await.unwrap().status(), 401);
    }

    #[tokio::test]
    async fn paired_gateway_uses_embedded_session_and_persists_quality() {
        use gateway::{Gateway, GatewayConfig, LocalConfig};
        use ytsession::{YtSession, YtSessionConfig};
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let mut config = GatewayConfig::from_env(data_dir.clone(), 8095);
        config.yt_sync_base_url = String::new();
        config.local = Some(LocalConfig {
            library_dir: data_dir.join("library"),
            movies_folder: "Movies".into(),
            series_folder: "TV Shows".into(),
            output: None,
            metadata: None,
        });
        let gateway = Gateway::new(config.clone()).await.unwrap();
        let session = YtSession::new(YtSessionConfig::from_env(data_dir.clone())).await.unwrap();
        let info = session.session_info();
        gateway.attach_session(session).unwrap();
        let pairing = Pairing::new(dir.path().join("devices.json")).unwrap();
        let app = pairing.protect(gateway.router());
        let login = Request::post("/api/pair")
            .header("content-type", "application/json")
            .body(Body::from(json!({"code":pairing.admin}).to_string()))
            .unwrap();
        let response = app.clone().oneshot(login).await.unwrap();
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let read = |app: Router, path: &str| {
            let request = Request::get(path).header("cookie", cookie).body(Body::empty()).unwrap();
            async move {
                let response = app.oneshot(request).await.unwrap();
                assert_eq!(response.status(), 200);
                let bytes = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        assert_eq!(read(app.clone(), "/api/account/session").await, info);
        assert_eq!(read(app.clone(), "/api/status").await["playerInfo"]["player"], "builtin");
        let prefs = json!({"audio":"de","subtitles":"always","subtitleLanguage":"fr"});
        let change = Request::put("/api/settings/languages")
            .header("cookie", cookie)
            .body(Body::from(prefs.to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(change).await.unwrap().status(), 200);
        let change = Request::put("/api/settings/quality")
            .header("cookie", cookie)
            .body(Body::from(r#"{"maxHeight":1440}"#))
            .unwrap();
        assert_eq!(app.oneshot(change).await.unwrap().status(), 200);
        gateway.shutdown();
        drop(gateway);
        let restarted = Gateway::new(config).await.unwrap();
        assert_eq!(read(pairing.protect(restarted.router()), "/api/settings/languages").await["preferences"], prefs);
        assert_eq!(read(pairing.protect(restarted.router()), "/api/player/options").await["maxHeight"], 1440);
    }
}
