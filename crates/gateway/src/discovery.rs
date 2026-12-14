//! Kodi discovery: mDNS/Zeroconf browse for `_xbmc-jsonrpc-h._tcp`, plus a
//! constrained LAN fallback that only probes hosts already present in this
//! machine's ARP table (at most 64) on ports 8080 and 80.

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::state::KodiConfig;

const SERVICE_TYPE: &str = "_xbmc-jsonrpc-h._tcp.local.";
const MDNS_BROWSE: Duration = Duration::from_millis(1_800);
const PROBE_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_ARP_HOSTS: usize = 64;
const MAX_MDNS_DEVICES: usize = 10;
const PROBE_BATCH: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub source: &'static str,
}

/// "Living Room._xbmc-jsonrpc-h._tcp.local." -> "Living Room"
pub fn instance_name(fullname: &str) -> String {
    let name = fullname.strip_suffix(SERVICE_TYPE).map(|name| name.trim_end_matches('.')).unwrap_or(fullname);
    // mDNS escapes dots and backslashes inside instance names.
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub async fn discover_mdns() -> Vec<Candidate> {
    let daemon = match mdns_sd::ServiceDaemon::new() {
        Ok(daemon) => daemon,
        Err(error) => {
            tracing::debug!(%error, "mDNS discovery is unavailable");
            return Vec::new();
        }
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    if let Ok(receiver) = daemon.browse(SERVICE_TYPE) {
        let deadline = tokio::time::Instant::now() + MDNS_BROWSE;
        while candidates.len() < MAX_MDNS_DEVICES {
            let event = match tokio::time::timeout_at(deadline, receiver.recv_async()).await {
                Ok(Ok(event)) => event,
                _ => break,
            };
            if let mdns_sd::ServiceEvent::ServiceResolved(service) = event {
                // Prefer an IPv4 address: it works without an mDNS-capable
                // system resolver. Fall back to the advertised hostname.
                let mut addresses: Vec<Ipv4Addr> = service.get_addresses_v4().into_iter().collect();
                addresses.sort();
                let host = addresses
                    .first()
                    .map(Ipv4Addr::to_string)
                    .unwrap_or_else(|| service.get_hostname().trim_end_matches('.').to_string());
                let candidate = Candidate {
                    name: instance_name(service.get_fullname()),
                    host,
                    port: service.get_port(),
                    source: "mDNS",
                };
                if !candidate.host.is_empty() && !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
        }
        let _ = daemon.stop_browse(SERVICE_TYPE);
    }
    let _ = daemon.shutdown();
    candidates
}

/// Extract probe-worthy IPv4 addresses from `arp -a` (or /proc/net/arp)
/// output: unique unicast addresses that are not our own, capped at 64.
pub fn parse_arp_output(output: &str, local_addresses: &[Ipv4Addr]) -> Vec<String> {
    let mut seen = HashSet::new();
    output
        .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
        .filter_map(|token| token.trim_matches('.').parse::<Ipv4Addr>().ok())
        .filter(|address| {
            !address.is_unspecified()
                && !address.is_loopback()
                && !address.is_multicast()
                && !address.is_broadcast()
                && address.octets()[3] != 255
                && !local_addresses.contains(address)
        })
        .filter(|address| seen.insert(*address))
        .take(MAX_ARP_HOSTS)
        .map(|address| address.to_string())
        .collect()
}

async fn run_briefly(command: &str, args: &[&str], duration: Duration) -> String {
    let Ok(mut child) = tokio::process::Command::from(platform::background_command(command))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return String::new();
    };
    let Some(mut stdout) = child.stdout.take() else { return String::new() };
    let mut output = Vec::new();
    let _ = tokio::time::timeout(duration, (&mut stdout).take(1024 * 1024).read_to_end(&mut output)).await;
    let _ = child.start_kill();
    String::from_utf8_lossy(&output).into_owned()
}

fn local_ipv4_addresses() -> Vec<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .map(|interfaces| {
            interfaces
                .into_iter()
                .filter(|interface| !interface.is_loopback())
                .filter_map(|interface| match interface.ip() {
                    std::net::IpAddr::V4(address) => Some(address),
                    std::net::IpAddr::V6(_) => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub async fn discover_arp_hosts() -> Vec<String> {
    let command = if cfg!(windows) { "arp" } else { "/usr/sbin/arp" };
    let mut output = run_briefly(command, &["-a"], Duration::from_millis(1_000)).await;
    if output.trim().is_empty() && cfg!(target_os = "linux") {
        // Minimal containers ship without net-tools; the kernel table has the same data.
        output = tokio::fs::read_to_string("/proc/net/arp").await.unwrap_or_default();
    }
    parse_arp_output(&output, &local_ipv4_addresses())
}

/// mDNS results first, then the LAN probes; one candidate per host:port.
pub fn merge_candidates(mdns: Vec<Candidate>, arp_hosts: &[String]) -> Vec<Candidate> {
    let lan = arp_hosts.iter().flat_map(|host| {
        [8080u16, 80].map(|port| Candidate { name: host.clone(), host: host.clone(), port, source: "LAN probe" })
    });
    let mut seen = HashSet::new();
    mdns.into_iter().chain(lan).filter(|candidate| seen.insert((candidate.host.clone(), candidate.port))).collect()
}

fn device(candidate: &Candidate, address: &str, requires_auth: bool) -> Value {
    json!({
        "name": candidate.name,
        "host": candidate.host,
        "port": candidate.port,
        "source": candidate.source,
        "address": address,
        "requiresAuth": requires_auth,
        "reachable": true,
    })
}

async fn ping(http: &reqwest::Client, address: &str, credentials: Option<&KodiConfig>) -> Option<(u16, Option<Value>)> {
    let mut request = http
        .post(address)
        .timeout(PROBE_TIMEOUT)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "JSONRPC.Ping" }));
    if let Some(credentials) = credentials {
        request = request.basic_auth(&credentials.username, Some(&credentials.password));
    }
    let response = request.send().await.ok()?;
    let status = response.status().as_u16();
    let ok = response.status().is_success();
    let payload = if ok { response.json::<Value>().await.ok() } else { None };
    Some((status, payload))
}

/// Is there a Kodi JSON-RPC endpoint at this candidate?
///
/// The stored credentials are only offered to the Kodi they were saved for,
/// and only after it answered an unauthenticated ping with 401. Any other
/// device that asks for a password is reported as needing one.
pub async fn probe_kodi(http: &reqwest::Client, candidate: &Candidate, stored: &KodiConfig) -> Option<Value> {
    let port = if candidate.port == 0 { 8080 } else { candidate.port };
    let address = format!("http://{}:{}/jsonrpc", candidate.host, port);
    let is_pong = |payload: &Option<Value>| payload.as_ref().is_some_and(|payload| payload["result"] == "pong");
    let (status, payload) = ping(http, &address, None).await?;
    if status != 401 {
        return is_pong(&payload).then(|| device(candidate, &address, false));
    }
    if stored.has_credentials()
        && crate::kodi::same_kodi_host(&stored.address, &address)
        && let Some((_, payload)) = ping(http, &address, Some(stored)).await
        && is_pong(&payload)
    {
        return Some(device(candidate, &address, false));
    }
    Some(device(candidate, &address, true))
}

pub async fn probe_all(http: &reqwest::Client, candidates: &[Candidate], stored: &KodiConfig) -> Vec<Value> {
    let mut results = Vec::new();
    for batch in candidates.chunks(PROBE_BATCH) {
        let probes = batch.iter().map(|candidate| probe_kodi(http, candidate, stored));
        results.extend(futures::future::join_all(probes).await.into_iter().flatten());
    }
    results
}

pub async fn discover_kodi_devices(http: &reqwest::Client, stored: &KodiConfig) -> Vec<Value> {
    let (mdns, arp_hosts) = tokio::join!(discover_mdns(), discover_arp_hosts());
    probe_all(http, &merge_candidates(mdns, &arp_hosts), stored).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockKodi;

    #[test]
    fn arp_parsing_is_constrained() {
        let output = "? (192.168.1.1) at aa:bb:cc:dd:ee:ff on en0 ifscope [ethernet]\n\
                      ? (192.168.1.20) at 11:22:33:44:55:66 on en0 ifscope [ethernet]\n\
                      ? (192.168.1.20) at 11:22:33:44:55:66 on en1 ifscope [ethernet]\n\
                      ? (192.168.1.50) at (incomplete) on en0\n\
                      ? (192.168.1.255) at ff:ff:ff:ff:ff:ff on en0\n\
                      ? (224.0.0.251) at 1:0:5e:0:0:fb on en0\n\
                      ? (999.1.1.1) at junk\n\
                      mdns.mcast.net (224.0.0.251) at 1:0:5e:0:0:fb on en0";
        let hosts = parse_arp_output(output, &[Ipv4Addr::new(192, 168, 1, 50)]);
        assert_eq!(hosts, ["192.168.1.1", "192.168.1.20"]);

        let many: String = (0..200).map(|i| format!("? (10.0.{}.{}) at x\n", i / 200, i + 1)).collect();
        assert_eq!(parse_arp_output(&many, &[]).len(), 64);

        let proc_arp = "IP address       HW type     Flags       HW address            Mask     Device\n\
                        172.17.0.2       0x1         0x2         02:42:ac:11:00:02     *        docker0\n";
        assert_eq!(parse_arp_output(proc_arp, &[]), ["172.17.0.2"]);
    }

    #[test]
    fn candidates_are_deduplicated_with_mdns_first() {
        let mdns = vec![Candidate { name: "Den".into(), host: "192.168.1.20".into(), port: 8080, source: "mDNS" }];
        let merged = merge_candidates(mdns, &["192.168.1.20".into(), "192.168.1.30".into()]);
        let summary: Vec<(&str, u16, &str)> =
            merged.iter().map(|candidate| (candidate.host.as_str(), candidate.port, candidate.source)).collect();
        assert_eq!(
            summary,
            [
                ("192.168.1.20", 8080, "mDNS"),
                ("192.168.1.20", 80, "LAN probe"),
                ("192.168.1.30", 8080, "LAN probe"),
                ("192.168.1.30", 80, "LAN probe"),
            ]
        );
    }

    #[test]
    fn instance_names_are_unescaped() {
        assert_eq!(instance_name("Living Room._xbmc-jsonrpc-h._tcp.local."), "Living Room");
        assert_eq!(instance_name("Kodi \\(v21\\.1\\)._xbmc-jsonrpc-h._tcp.local."), "Kodi (v21.1)");
        assert_eq!(instance_name("odd"), "odd");
    }

    fn candidate(mock: &MockKodi) -> Candidate {
        Candidate { name: "Den".into(), host: "127.0.0.1".into(), port: mock.port(), source: "mDNS" }
    }

    #[tokio::test]
    async fn probing_open_kodi_never_sends_credentials() {
        let mock = MockKodi::start(|_, _| json!("pong")).await;
        let stored = KodiConfig { address: String::new(), username: "kodi".into(), password: "secret".into() };
        let found = probe_kodi(&reqwest::Client::new(), &candidate(&mock), &stored).await.unwrap();
        assert_eq!(
            found,
            json!({
                "name": "Den", "host": "127.0.0.1", "port": mock.port(), "source": "mDNS",
                "address": format!("http://127.0.0.1:{}/jsonrpc", mock.port()), "requiresAuth": false, "reachable": true
            })
        );
        assert_eq!(mock.calls().len(), 1);
        assert_eq!(mock.calls()[0].authorization, None);
        assert_eq!(mock.calls()[0].body, json!({ "jsonrpc": "2.0", "id": 1, "method": "JSONRPC.Ping" }));
    }

    #[tokio::test]
    async fn probing_protected_kodi_reports_auth_state() {
        let mock = MockKodi::start(|_, _| json!("pong")).await;
        mock.require_basic_auth("Basic a29kaTpzZWNyZXQ=");
        let http = reqwest::Client::new();
        let here = format!("http://127.0.0.1:{}/jsonrpc", mock.port());
        let wrong = KodiConfig { address: here.clone(), username: "kodi".into(), password: "wrong".into() };
        assert_eq!(probe_kodi(&http, &candidate(&mock), &wrong).await.unwrap()["requiresAuth"], json!(true));
        let none = KodiConfig { address: String::new(), username: String::new(), password: String::new() };
        assert_eq!(probe_kodi(&http, &candidate(&mock), &none).await.unwrap()["requiresAuth"], json!(true));
        let right = KodiConfig { address: here, username: "kodi".into(), password: "secret".into() };
        assert_eq!(probe_kodi(&http, &candidate(&mock), &right).await.unwrap()["requiresAuth"], json!(false));

        // A password saved for another device is never offered to this one.
        let before = mock.calls().len();
        let elsewhere =
            KodiConfig { address: "http://192.0.2.7:8080/jsonrpc".into(), username: "kodi".into(), password: "secret".into() };
        assert_eq!(probe_kodi(&http, &candidate(&mock), &elsewhere).await.unwrap()["requiresAuth"], json!(true));
        assert!(mock.calls()[before..].iter().all(|call| call.authorization.is_none()));
    }

    #[tokio::test]
    async fn non_kodi_hosts_are_ignored() {
        let mock = MockKodi::start(|_, _| json!("not pong")).await;
        let http = reqwest::Client::new();
        let stored = KodiConfig::default();
        assert!(probe_kodi(&http, &candidate(&mock), &stored).await.is_none());
        let closed = Candidate { name: "x".into(), host: "127.0.0.1".into(), port: 1, source: "LAN probe" };
        assert!(probe_all(&http, &[closed, candidate(&mock)], &stored).await.is_empty());
    }
}
