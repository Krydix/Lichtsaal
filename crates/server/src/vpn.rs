//! Owns the in-process WireGuard tunnel and the download gate.
//!
//! The gate hands out the tunnel network only while the tunnel is up AND its
//! exit address has been verified to differ from this machine's normal public
//! address. Everything that downloads takes its sockets from that handle, so
//! "gate closed" means "no socket exists", not "please do not send".

use std::{
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tunnel::{Tunnel, WgConfig};
use vpnnet::{HttpClient, SharedNet};

mod storage;

const IP_ECHO_SERVICES: &[&str] = &["https://api.ipify.org", "https://icanhazip.com", "https://ifconfig.me/ip"];
const TRACE: &str = "https://www.cloudflare.com/cdn-cgi/trace";

fn parse_exit(body: &str, trace: bool) -> Result<(Ipv4Addr, Option<String>)> {
    let field = |key| body.lines().find_map(|line| line.strip_prefix(key));
    let ip = if trace { field("ip=").unwrap_or_default() } else { body.trim() };
    let country = field("loc=")
        .filter(|s| trace && s.len() == 2 && s.bytes().all(|c| c.is_ascii_uppercase()) && *s != "XX")
        .map(str::to_owned);
    Ok((ip.parse().context("Expected an IPv4 address")?, country))
}

fn check_exit(direct: Ipv4Addr, exit: Ipv4Addr) -> Result<()> {
    if direct == exit {
        bail!("The VPN exit matches your normal address. Try another VPN server.");
    }
    Ok(())
}

const NORD_MTU: usize = 1420;
const SMALL_MTU: usize = 1280;

// A single unavailable address service is common. Only repeated tunnel
// timeouts justify rebuilding the connection with smaller packets.
#[derive(Debug)]
struct ExitTimeout;
impl std::fmt::Display for ExitTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Two VPN exit checks timed out")
    }
}
impl std::error::Error for ExitTimeout {}

fn nord_mtu(path: &std::path::Path) -> usize {
    if std::fs::read(path.with_file_name("nordvpn-mtu")).is_ok_and(|v| v == b"1280") {
        SMALL_MTU
    } else {
        NORD_MTU
    }
}

fn remember_small_mtu(path: &std::path::Path) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("Missing data folder")?)?;
    write!(file, "{SMALL_MTU}")?;
    file.persist(path.with_file_name("nordvpn-mtu"))?;
    Ok(())
}

const NORD_API: &str = "https://api.nordvpn.com";
const RECHECK_EVERY: Duration = Duration::from_secs(300);
const RECOVERY_GRACE: Duration = Duration::from_secs(25);

/// Stored in Keychain on macOS, with DPAPI on Windows or in a private file on Linux. A NordVPN access token is exchanged for
/// the WireGuard key once and then discarded.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
enum Stored {
    Nordvpn { private_key: String, country: Option<String> },
    Wireguard { config: String, #[serde(default)] backups: Vec<String> },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    NotConfigured,
    Connecting,
    Verifying,
    Protected,
    Reconnecting,
    Error,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VpnStatus {
    pub configured: bool,
    pub provider: Option<&'static str>,
    pub phase: Phase,
    /// True only while downloads are allowed to use the network.
    pub gate_open: bool,
    pub reason: String,
    pub server: String,
    pub mtu: Option<usize>,
    pub reduced_mtu: bool,
    pub exit_country: Option<String>,
    pub tunnel_ip: Option<String>,
    pub direct_ip: Option<String>,
    pub last_handshake_secs: Option<u64>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub verified_secs_ago: Option<u64>,
}

struct Live {
    tunnel: Tunnel,
    net: SharedNet,
}

struct Inner {
    path: PathBuf,
    nord_api: String,
    direct: reqwest::Client,
    stored: Mutex<Option<Stored>>,
    live: Mutex<Option<Live>>,
    view: Mutex<View>,
    changed: watch::Sender<u64>,
    kick: Notify,
    /// Bumped whenever the settings change or a reconnect is asked for, so a
    /// connection attempt that was already under way cannot open the gate.
    epoch: AtomicU64,
}

struct View {
    phase: Phase,
    reason: String,
    server: String,
    mtu: Option<usize>,
    tunnel_ip: Option<String>,
    direct_ip: Option<String>,
    exit_country: Option<String>,
    verified_at: Option<Instant>,
}

#[derive(Clone)]
pub struct VpnManager {
    inner: Arc<Inner>,
}

impl VpnManager {
    pub fn start(data_dir: PathBuf) -> Result<Self> {
        Self::start_with(data_dir, NORD_API.to_string())
    }

    fn start_with(data_dir: PathBuf, nord_api: String) -> Result<Self> {
        let path = data_dir.join("vpn.json");
        let (stored, failed) = match storage::load(&path) {
            Ok(value) => (value, false),
            Err(_) => (None, true),
        };
        let inner = Arc::new(Inner {
            path,
            nord_api,
            // IPv4 only: the tunnel exit is IPv4, and an IPv6 answer here could never match it.
            direct: reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
                .build()?,
            stored: Mutex::new(stored),
            live: Mutex::new(None),
            view: Mutex::new(View {
                phase: if failed { Phase::Error } else { Phase::NotConfigured },
                reason: if failed { "Could not read the saved VPN. Check credential access and restart or reconfigure downloads." }
                    else { "No VPN is set up yet, so downloads are blocked." }.into(),
                server: String::new(),
                mtu: None,
                tunnel_ip: None,
                direct_ip: None,
                exit_country: None,
                verified_at: None,
            }),
            changed: watch::channel(0).0,
            kick: Notify::new(),
            epoch: AtomicU64::new(0),
        });
        let manager = Self { inner };
        tokio::spawn(manager.clone().run());
        Ok(manager)
    }

    /// The tunnel network, only while protected. Callers must not keep the
    /// handle for long-lived work without also watching [`Self::changed`].
    pub fn net(&self) -> Option<SharedNet> {
        if self.inner.view.lock().phase != Phase::Protected {
            return None;
        }
        let live = self.inner.live.lock();
        live.as_ref().filter(|live| live.net.is_up()).map(|live| live.net.clone())
    }

    pub fn closed_reason(&self) -> String {
        self.inner.view.lock().reason.clone()
    }

    /// Resolves on the next change of gate state or status text.
    pub async fn changed(&self) {
        let mut receiver = self.inner.changed.subscribe();
        let _ = receiver.changed().await;
    }

    pub fn status(&self) -> VpnStatus {
        let stored = self.inner.stored.lock();
        let view = self.inner.view.lock();
        let tunnel = self.inner.live.lock().as_ref().map(|live| live.tunnel.status());
        let gate_open = view.phase == Phase::Protected && tunnel.as_ref().is_some_and(|t| t.up);
        VpnStatus {
            configured: stored.is_some(),
            provider: stored.as_ref().map(|s| match s {
                Stored::Nordvpn { .. } => "nordvpn",
                Stored::Wireguard { .. } => "wireguard",
            }),
            phase: view.phase,
            gate_open,
            reason: if gate_open { String::new() } else { view.reason.clone() },
            server: view.server.clone(),
            mtu: view.mtu,
            reduced_mtu: matches!(stored.as_ref(), Some(Stored::Nordvpn { .. })) && view.mtu == Some(SMALL_MTU),
            exit_country: view.exit_country.clone().filter(|_| gate_open),
            tunnel_ip: view.tunnel_ip.clone().filter(|_| gate_open),
            direct_ip: view.direct_ip.clone(),
            last_handshake_secs: tunnel.as_ref().and_then(|t| t.last_handshake_secs),
            rx_bytes: tunnel.as_ref().map(|t| t.rx_bytes).unwrap_or(0),
            tx_bytes: tunnel.as_ref().map(|t| t.tx_bytes).unwrap_or(0),
            verified_secs_ago: view.verified_at.map(|at| at.elapsed().as_secs()),
        }
    }

    fn set(&self, phase: Phase, reason: impl Into<String>) {
        {
            let mut view = self.inner.view.lock();
            view.phase = phase;
            view.reason = reason.into();
        }
        self.inner.changed.send_modify(|generation| *generation += 1);
    }

    fn close_tunnel(&self) {
        *self.inner.live.lock() = None;
        let mut view = self.inner.view.lock();
        view.tunnel_ip = None;
        view.mtu = None;
    }

    fn save(&self, stored: Option<Stored>) -> Result<()> {
        let mut current = self.inner.stored.lock();
        storage::save(&self.inner.path, stored.as_ref())?;
        *current = stored;
        // A new profile must prove its own packet size.
        let _ = std::fs::remove_file(self.inner.path.with_file_name("nordvpn-mtu"));
        {
            let mut view = self.inner.view.lock();
            view.verified_at = None;
            view.direct_ip = None;
            view.server.clear();
        }
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        self.close_tunnel();
        self.set(Phase::Connecting, "Applying the new VPN settings.");
        self.inner.kick.notify_one();
        Ok(())
    }

    pub async fn configure_nordvpn(&self, token: &str, country: Option<String>) -> Result<()> {
        let token = token.trim();
        if token.is_empty() {
            bail!("Paste a NordVPN access token.");
        }
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("token:{token}"));
        let response = self
            .inner
            .direct
            .get(format!("{}/v1/users/services/credentials", self.inner.nord_api))
            .header("Authorization", format!("Basic {auth}"))
            .send()
            .await
            .context("NordVPN could not be reached")?;
        if response.status() == StatusCode::UNAUTHORIZED || response.status() == StatusCode::FORBIDDEN {
            bail!("NordVPN rejected the access token. Create a new one in your Nord Account under NordVPN > Manual setup.");
        }
        let body: Value = response.error_for_status().context("NordVPN returned an error")?.json().await?;
        let private_key = body
            .get("nordlynx_private_key")
            .and_then(Value::as_str)
            .filter(|key| tunnel::decode_key(key).is_ok())
            .context("NordVPN did not return a WireGuard key for this account")?
            .to_string();
        let country = country.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        self.save(Some(Stored::Nordvpn { private_key, country }))
    }

    pub fn configure_wireguard(&self, config: &str) -> Result<()> {
        self.configure_profiles(config.to_string(), vec![])
    }

    fn configure_profiles(&self, config: String, backups: Vec<String>) -> Result<()> {
        anyhow::ensure!(backups.len() < 8, "Select up to eight WireGuard files.");
        for (i, profile) in std::iter::once(&config).chain(&backups).enumerate() {
            if let Err(e) = WgConfig::parse(profile) { bail!("Profile {}: {e}", i + 1); }
        }
        self.save(Some(Stored::Wireguard { config, backups }))
    }

    pub fn clear(&self) -> Result<()> {
        self.save(None)
    }

    pub fn reconnect(&self) {
        let _guard = self.inner.stored.lock();
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        self.close_tunnel();
        self.set(Phase::Connecting, "Reconnecting the VPN.");
        self.inner.kick.notify_one();
    }

    async fn nord_servers(&self, country: Option<&str>) -> Result<Vec<(String, WgServer)>> {
        let mut url = format!(
            "{}/v1/servers/recommendations?filters[servers_technologies][identifier]=wireguard_udp&filters[servers_groups][identifier]=legacy_p2p&limit=6",
            self.inner.nord_api
        );
        if let Some(country) = country {
            let countries: Value = self.inner.direct.get(format!("{}/v1/servers/countries", self.inner.nord_api)).send().await?.json().await?;
            let wanted = country.to_ascii_lowercase();
            let id = countries
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| {
                    [c.get("name"), c.get("code")].into_iter().flatten().filter_map(Value::as_str).any(|v| v.to_ascii_lowercase() == wanted)
                })
                .and_then(|c| c.get("id").and_then(Value::as_i64))
                .with_context(|| format!("NordVPN has no country named {country}"))?;
            url.push_str(&format!("&filters[country_id]={id}"));
        }
        let servers: Value = self.inner.direct.get(url).send().await?.error_for_status()?.json().await?;
        let mut out = Vec::new();
        for server in servers.as_array().into_iter().flatten() {
            let station = server.get("station").and_then(Value::as_str);
            let key = server
                .get("technologies")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|t| t.get("identifier").and_then(Value::as_str) == Some("wireguard_udp"))
                .flat_map(|t| t.get("metadata").and_then(Value::as_array).into_iter().flatten())
                .find(|m| m.get("name").and_then(Value::as_str) == Some("public_key"))
                .and_then(|m| m.get("value").and_then(Value::as_str));
            if let (Some(station), Some(key)) = (station, key) {
                let label = server.get("hostname").and_then(Value::as_str).unwrap_or(station).to_string();
                out.push((label, WgServer { endpoint: format!("{station}:51820"), public_key: key.to_string() }));
            }
        }
        if out.is_empty() {
            bail!("NordVPN returned no usable P2P WireGuard server");
        }
        Ok(out)
    }

    async fn candidates(&self, stored: &Stored) -> Result<Vec<(String, WgConfig)>> {
        match stored {
            Stored::Wireguard { config, backups } => std::iter::once(config).chain(backups).map(|profile| {
                let config = WgConfig::parse(profile)?;
                Ok((config.endpoint.clone(), config))
            }).collect(),
            Stored::Nordvpn { private_key, country } => {
                let servers = self.nord_servers(country.as_deref()).await.context("Could not get a NordVPN server list")?;
                let mtu = nord_mtu(&self.inner.path);
                servers
                    .into_iter()
                    .map(|(label, server)| {
                        Ok((
                            label,
                            WgConfig {
                                private_key: tunnel::decode_key(private_key)?,
                                peer_public_key: tunnel::decode_key(&server.public_key)?,
                                preshared_key: None,
                                endpoint: server.endpoint,
                                address: "10.5.0.2".parse().unwrap(),
                                dns: vec!["103.86.96.100".parse().unwrap(), "103.86.99.100".parse().unwrap()],
                                keepalive_secs: 25,
                                mtu,
                            },
                        ))
                    })
                    .collect()
            }
        }
    }

    fn progress(&self, message: String) {
        let mut view = self.inner.view.lock();
        if matches!(view.phase, Phase::Verifying | Phase::Reconnecting) {
            view.reason = message;
        }
    }

    async fn direct_ip(&self) -> Result<Ipv4Addr> {
        let mut last = anyhow!("No address service answered");
        for service in IP_ECHO_SERVICES {
            let result = async {
                let text = self.inner.direct.get(*service).send().await?.error_for_status()?.text().await?;
                Ok::<_, anyhow::Error>(text.trim().parse::<Ipv4Addr>()?)
            }.await;
            match result {
                Ok(ip) => return Ok(ip),
                Err(e) => {
                    last = e;
                    self.progress(format!("Normal connection check failed at {service} ({last}). Trying another service."));
                }
            }
        }
        Err(last.context("Could not check your normal IPv4 address"))
    }

    async fn tunnel_ip(&self, net: &SharedNet, try_smaller: bool) -> Result<(Ipv4Addr, Option<String>)> {
        let http = HttpClient::new(net.clone()).with_timeout(Duration::from_secs(10)).with_max_body(4096);
        let mut last = anyhow!("No address service answered");
        let mut timeouts = 0;
        // Country is optional. Only the tunnel contacts the trace endpoint.
        for service in std::iter::once(TRACE).chain(IP_ECHO_SERVICES.iter().copied()) {
            let result = async {
                let response = http.get(service).await?.ok()?;
                parse_exit(&response.text(), service == TRACE)
            }.await;
            match result {
                Ok(exit) => return Ok(exit),
                Err(e) => {
                    if try_smaller && matches!(e.downcast_ref::<vpnnet::HttpError>(), Some(vpnnet::HttpError::Timeout)) {
                        timeouts += 1;
                        if timeouts == 2 {
                            return Err(ExitTimeout.into());
                        }
                    }
                    last = e;
                    self.progress(format!("VPN check failed at {service} ({last}). Trying another service."));
                }
            }
        }
        Err(last.context("Could not check the VPN exit address"))
    }

    async fn verify(&self, net: &SharedNet, epoch: u64, try_smaller: bool) -> Result<()> {
        let tunnel = async {
            let exit = self.tunnel_ip(net, try_smaller).await?;
            self.progress("VPN exit received. Waiting for your normal IPv4 address.".into());
            Ok::<_, anyhow::Error>(exit)
        };
        let normal = async {
            let ip = self.direct_ip().await?;
            self.progress("Normal address received. Waiting for the VPN exit address.".into());
            Ok::<_, anyhow::Error>(ip)
        };
        let ((exit, country), direct) = tokio::try_join!(tunnel, normal)?;
        check_exit(direct, exit)?;
        let mut view = self.inner.view.lock();
        if self.inner.epoch.load(Ordering::SeqCst) != epoch {
            bail!("VPN settings changed during verification");
        }
        view.tunnel_ip = Some(exit.to_string());
        view.exit_country = country;
        view.direct_ip = Some(direct.to_string());
        Ok(())
    }

    async fn run(self) {
        let mut backoff = Duration::from_secs(3);
        loop {
            let epoch = self.inner.epoch.load(Ordering::SeqCst);
            let Some(stored) = self.inner.stored.lock().clone() else {
                self.close_tunnel();
                if self.inner.view.lock().phase != Phase::Error {
                    self.set(Phase::NotConfigured, "No VPN is set up yet, so downloads are blocked.");
                }
                self.inner.kick.notified().await;
                continue;
            };
            self.set(Phase::Connecting, "Connecting to the VPN.");
            match self.connect_and_hold(&stored, epoch).await {
                Ok(()) => backoff = Duration::from_secs(3),
                Err(error) => {
                    self.close_tunnel();
                    self.set(Phase::Error, format!("{error:#}. Retrying in {}s.", backoff.as_secs()));
                    tracing::warn!(error = %format!("{error:#}"), "VPN is not protected; downloads stay blocked");
                    tokio::select! {
                        _ = self.inner.kick.notified() => backoff = Duration::from_secs(3),
                        _ = tokio::time::sleep(backoff) => backoff = (backoff * 2).min(Duration::from_secs(60)),
                    }
                }
            }
        }
    }

    /// Returns `Ok` when the settings changed and `Err` when the tunnel could
    /// not be established or kept.
    async fn connect_and_hold(&self, stored: &Stored, epoch: u64) -> Result<()> {
        let superseded = || self.inner.epoch.load(Ordering::SeqCst) != epoch;
        let mut last = anyhow!("no VPN server is available");
        let mut connected = None;
        let candidates = self.candidates(stored).await?;
        let count = candidates.len();
        let nord = matches!(stored, Stored::Nordvpn { .. });
        'servers: for (index, (label, mut config)) in candidates.into_iter().enumerate() {
            let mut retry = false;
            loop {
                if superseded() { return Ok(()); }
                {
                    let mut view = self.inner.view.lock();
                    view.server = label.clone();
                    view.mtu = Some(config.mtu);
                }
                let attempt = if retry {
                    format!("Exit checks timed out at MTU {NORD_MTU}. Retrying at MTU {SMALL_MTU}")
                } else {
                    format!("Server {} of {count} · MTU {}", index + 1, config.mtu)
                };
                self.set(Phase::Connecting, format!("{attempt} · Waiting for a WireGuard handshake."));
                let tunnel = match Tunnel::connect(&config).await {
                    Ok(tunnel) => tunnel,
                    Err(error) => {
                        last = error.context(format!("server {label}"));
                        continue 'servers;
                    }
                };
                if superseded() { return Ok(()); }
                self.set(Phase::Verifying, format!("{attempt} · Comparing normal and VPN IPv4 addresses."));
                let try_smaller = nord && config.mtu == NORD_MTU;
                match self.verify(&tunnel.net(), epoch, try_smaller).await {
                    Err(e) if try_smaller && e.is::<ExitTimeout>() => {
                        // Drop the old stack before handshaking again. No socket
                        // from either attempt is published until verification.
                        config.mtu = SMALL_MTU;
                        retry = true;
                    }
                    Err(error) => {
                        last = error.context(format!("server {label}, MTU {}", config.mtu));
                        continue 'servers;
                    }
                    Ok(()) => {
                        connected = Some((label, tunnel, retry));
                        break 'servers;
                    }
                }
            }
        }
        let Some((label, tunnel, retry)) = connected else { return Err(last) };
        if superseded() {
            return Ok(());
        }
        let net = tunnel.net();
        let mut status = tunnel.watch();
        {
            let _guard = self.inner.stored.lock();
            if superseded() { return Ok(()); }
            if !net.is_up() { bail!("The VPN disconnected during verification."); }
            if retry && let Err(error) = remember_small_mtu(&self.inner.path) {
                tracing::warn!(%error, "Could not remember the verified NordVPN MTU");
            }
            *self.inner.live.lock() = Some(Live { tunnel, net: net.clone() });
            self.inner.view.lock().verified_at = Some(Instant::now());
            self.set(Phase::Protected, "");
        }
        tracing::info!(server = %label, "VPN protected; download gate open");

        let mut recheck = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK_EVERY, RECHECK_EVERY);
        loop {
            tokio::select! {
                _ = self.inner.kick.notified() => return Ok(()),
                changed = status.changed() => {
                    if changed.is_err() {
                        bail!("The VPN tunnel stopped unexpectedly.");
                    }
                    if status.borrow().up {
                        continue;
                    }
                    // Close the gate first, then give WireGuard a moment to re-handshake.
                    self.set(Phase::Reconnecting, "The VPN connection dropped. Downloads are paused until it is back.");
                    let recovered = tokio::time::timeout(RECOVERY_GRACE, status.wait_for(|s| s.up)).await.is_ok_and(|r| r.is_ok());
                    if !recovered {
                        bail!("The VPN server stopped answering.");
                    }
                    self.set(Phase::Reconnecting, "Handshake restored. Checking both IPv4 addresses.");
                    self.verify(&net, epoch, false).await?;
                    if superseded() { return Ok(()); }
                    self.inner.view.lock().verified_at = Some(Instant::now());
                    self.set(Phase::Protected, "");
                }
                _ = recheck.tick() => {
                    if let Err(error) = self.verify(&net, epoch, false).await {
                        // Close the gate while the check is repeated: one failed lookup may be a
                        // hiccup, but downloads must not run on an unproven tunnel meanwhile.
                        self.set(Phase::Reconnecting, format!("{error:#} · Checking again in 5s."));
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        self.verify(&net, epoch, false).await?;
                        if superseded() {
                            return Ok(());
                        }
                        self.inner.view.lock().verified_at = Some(Instant::now());
                        self.set(Phase::Protected, "");
                    } else {
                        self.inner.view.lock().verified_at = Some(Instant::now());
                        self.inner.changed.send_modify(|generation| *generation += 1);
                    }
                }
            }
        }
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/api/vpn/status", get(status_route))
            .route("/api/vpn/config", axum::routing::put(configure_route).delete(clear_route))
            .route("/api/vpn/reconnect", post(reconnect_route))
            .with_state(self.clone())
    }
}

struct WgServer {
    endpoint: String,
    public_key: String,
}

#[derive(Clone)]
pub(crate) struct Remote;
async fn status_route(State(vpn): State<VpnManager>, remote: Option<axum::Extension<Remote>>) -> Json<Value> {
    let v = vpn.status();
    if remote.is_some() {
        return Json(json!({"configured": v.configured, "phase":v.phase, "gateOpen":v.gate_open,
            "reason": if v.gate_open { "" } else { "Downloads paused. Check VPN settings in the desktop app." }}));
    }
    Json(json!(v))
}

#[derive(Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
enum ConfigureBody {
    Nordvpn { token: String, country: Option<String> },
    Wireguard { config: String, #[serde(default)] backups: Vec<String> },
}

type ApiError = (StatusCode, Json<Value>);

fn bad_request(error: anyhow::Error) -> ApiError {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{error:#}") })))
}

async fn configure_route(State(vpn): State<VpnManager>, Json(body): Json<ConfigureBody>) -> Result<Json<VpnStatus>, ApiError> {
    match body {
        ConfigureBody::Nordvpn { token, country } => vpn.configure_nordvpn(&token, country).await,
        ConfigureBody::Wireguard { config, backups } => vpn.configure_profiles(config, backups),
    }
    .map_err(bad_request)?;
    Ok(Json(vpn.status()))
}

async fn clear_route(State(vpn): State<VpnManager>) -> Result<Json<VpnStatus>, ApiError> {
    vpn.clear().map_err(bad_request)?;
    Ok(Json(vpn.status()))
}

async fn reconnect_route(State(vpn): State<VpnManager>) -> Json<VpnStatus> {
    vpn.reconnect();
    Json(vpn.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StalledNet;

    #[async_trait::async_trait]
    impl vpnnet::Net for StalledNet {
        async fn tcp_connect(&self, _: std::net::SocketAddr) -> std::io::Result<vpnnet::TcpConn> {
            unreachable!("DNS never finished")
        }

        async fn udp_bind(&self) -> std::io::Result<Box<dyn vpnnet::UdpConn>> {
            std::future::pending().await
        }

        fn dns_servers(&self) -> Vec<std::net::SocketAddr> {
            vec!["127.0.0.1:53".parse().unwrap()]
        }

        fn is_up(&self) -> bool {
            true
        }
    }

    #[tokio::test(start_paused = true)]
    async fn two_exit_timeouts_request_one_smaller_retry_without_opening_or_caching() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().into()).unwrap();
        let net: SharedNet = Arc::new(StalledNet);
        let start = tokio::time::Instant::now();
        let error = vpn.tunnel_ip(&net, true).await.unwrap_err();
        assert!(error.is::<ExitTimeout>());
        assert_eq!(start.elapsed(), Duration::from_secs(20));
        let error = vpn.tunnel_ip(&net, false).await.unwrap_err();
        assert!(!error.is::<ExitTimeout>());
        assert_eq!(start.elapsed(), Duration::from_secs(60));
        assert!(vpn.net().is_none() && !vpn.status().gate_open);
        assert_eq!(nord_mtu(&vpn.inner.path), NORD_MTU);
    }

    #[tokio::test]
    async fn remembered_mtu_is_bounded_and_does_not_override_manual_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().into()).unwrap();
        let path = &vpn.inner.path;
        std::fs::write(path.with_file_name("nordvpn-mtu"), b"9999").unwrap();
        assert_eq!(nord_mtu(path), NORD_MTU);
        remember_small_mtu(path).unwrap();
        assert_eq!(nord_mtu(path), SMALL_MTU);
        let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let config = format!("[Interface]\nPrivateKey={key}\nAddress=10.0.0.2\nDNS=10.0.0.1\nMTU=1360\n[Peer]\nPublicKey={key}\nAllowedIPs=0.0.0.0/0\nEndpoint=127.0.0.1:51820");
        let profiles = vpn.candidates(&Stored::Wireguard { config, backups: vec![] }).await.unwrap();
        assert_eq!(profiles[0].1.mtu, 1360);
        vpn.clear().unwrap();
        assert_eq!(nord_mtu(path), NORD_MTU);
    }

    #[test]
    fn exit_checks_require_distinct_ipv4_addresses_and_country_is_optional() {
        let (ip, country) = parse_exit("ip=203.0.113.1\nloc=DE\n", true).unwrap();
        assert_eq!(country.as_deref(), Some("DE"));
        assert!(check_exit(ip, ip).is_err());
        let (other, country) = parse_exit("198.51.100.1\n", false).unwrap();
        assert!(country.is_none());
        assert!(check_exit(ip, other).is_ok());
        assert!(parse_exit("ip=::1", true).is_err());
        assert!(parse_exit("loc=DE", true).is_err());
        assert!(parse_exit("ip=203.0.113.1\nloc=invalid", true).unwrap().1.is_none());
    }

    #[tokio::test]
    async fn paused_status_retains_check_age_but_hides_exit_and_blocks_network() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().into()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let mut view = vpn.inner.view.lock();
            view.verified_at = Some(Instant::now());
            view.exit_country = Some("DE".into());
            view.tunnel_ip = Some("203.0.113.1".into());
        }
        vpn.set(Phase::Reconnecting, "Waiting");
        vpn.progress("Waiting for the VPN exit address.".into());
        let status = vpn.status();
        assert!(status.verified_secs_ago.is_some());
        assert_eq!(status.reason, "Waiting for the VPN exit address.");
        assert!(status.exit_country.is_none() && status.tunnel_ip.is_none());
        assert!(!status.gate_open && vpn.net().is_none());
        vpn.clear().unwrap();
        assert!(vpn.status().verified_secs_ago.is_none());
    }

    #[tokio::test]
    async fn gate_is_closed_without_configuration_and_rejects_bad_configs() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().to_path_buf()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(vpn.net().is_none());
        let status = vpn.status();
        assert!(!status.configured && !status.gate_open);
        assert_eq!(status.phase, Phase::NotConfigured);
        assert!(vpn.configure_wireguard("[Interface]\nAddress = 10.0.0.2/32\n").is_err());
        assert!(!dir.path().join("vpn.json").exists());
    }

    #[tokio::test]
    async fn backups_are_ordered_and_invalid_import_keeps_previous_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().into()).unwrap();
        let key = base64::engine::general_purpose::STANDARD.encode([7u8;32]);
        let profile = |host: &str| format!("[Interface]\nPrivateKey={key}\nAddress=10.0.0.2\nDNS=10.0.0.1\n[Peer]\nPublicKey={key}\nAllowedIPs=0.0.0.0/0\nEndpoint={host}:51820");
        vpn.configure_profiles(profile("first.example"),vec![profile("second.example")]).unwrap();
        assert!(vpn.configure_profiles(profile("third.example"),vec!["invalid".into()]).is_err());
        let stored = storage::load(&dir.path().join("vpn.json")).unwrap().unwrap();
        let profiles = vpn.candidates(&stored).await.unwrap();
        assert_eq!(profiles[0].0,"first.example:51820");
        assert_eq!(profiles[1].0,"second.example:51820");
        assert!(vpn.net().is_none());
        let Json(status) = status_route(State(vpn),Some(axum::Extension(Remote))).await;
        for key in ["directIp","tunnelIp","exitCountry","verifiedSecsAgo","server","provider","mtu","reducedMtu"] { assert!(status.get(key).is_none()); }
    }

    #[tokio::test]
    async fn unreachable_server_keeps_gate_closed_and_secret_file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let vpn = VpnManager::start(dir.path().to_path_buf()).unwrap();
        let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        // A local port nobody answers on: the handshake can never complete.
        let dead = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let config = format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 10.7.0.2/32\nDNS = 10.7.0.1\n[Peer]\nPublicKey = {key}\nAllowedIPs = 0.0.0.0/0\nEndpoint = {}\n",
            dead.local_addr().unwrap()
        );
        vpn.configure_wireguard(&config).unwrap();
        #[cfg(windows)]
        {
            let bytes = std::fs::read(dir.path().join("vpn.json")).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains(&key));
            assert!(storage::load(&dir.path().join("vpn.json")).unwrap().is_some());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("vpn.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let status = vpn.status();
        assert!(status.configured && !status.gate_open);
        assert!(vpn.net().is_none());
        let serialized = serde_json::to_string(&status).unwrap();
        assert!(!serialized.contains(&key), "status must never expose key material");
        vpn.clear().unwrap();
        assert!(!dir.path().join("vpn.json").exists());
    }
}
