//! Peer discovery: HTTP and UDP trackers plus a client-only DHT lookup.
//! Every request goes through the [`vpnnet::Net`] it is handed.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::time::timeout;
use vpnnet::{HttpClient, Resolver, SharedNet};

use crate::bencode;

pub struct AnnounceParams {
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    pub downloaded: u64,
    pub uploaded: u64,
    pub left: u64,
    pub started: bool,
}

pub struct AnnounceResult {
    pub peers: Vec<SocketAddr>,
    pub interval: Duration,
}

fn compact_peers(data: &[u8]) -> Vec<SocketAddr> {
    data.chunks_exact(6)
        .map(|c| SocketAddr::new(IpAddr::V4(Ipv4Addr::new(c[0], c[1], c[2], c[3])), u16::from_be_bytes([c[4], c[5]])))
        .filter(|addr| addr.port() != 0 && !addr.ip().is_unspecified())
        .collect()
}

fn clamp_interval(seconds: i64) -> Duration {
    Duration::from_secs(seconds.clamp(60, 1800) as u64)
}

pub async fn announce(net: &SharedNet, http: &HttpClient, url: &str, params: &AnnounceParams) -> Result<AnnounceResult> {
    if url.starts_with("udp://") {
        announce_udp(net, http.resolver(), url, params).await
    } else {
        announce_http(http, url, params).await
    }
}

fn escape(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("%{b:02X}")).collect()
}

async fn announce_http(http: &HttpClient, url: &str, params: &AnnounceParams) -> Result<AnnounceResult> {
    let separator = if url.contains('?') { '&' } else { '?' };
    let full = format!(
        "{url}{separator}info_hash={}&peer_id={}&port=6881&uploaded={}&downloaded={}&left={}&compact=1&numwant=200{}",
        escape(&params.info_hash),
        escape(&params.peer_id),
        params.uploaded,
        params.downloaded,
        params.left,
        if params.started { "&event=started" } else { "" },
    );
    let response = http.get(&full).await.map_err(|e| anyhow!("{e}"))?.ok().map_err(|e| anyhow!("{e}"))?;
    let value = bencode::decode(&response.body).context("tracker sent an invalid reply")?;
    if let Some(reason) = value.get("failure reason").and_then(|v| v.str()) {
        bail!("tracker refused the announce: {reason}");
    }
    let mut peers = Vec::new();
    match value.get("peers") {
        Some(bencode::Value::Bytes(data)) => peers = compact_peers(data),
        Some(bencode::Value::List(list)) => {
            for entry in list {
                let ip = entry.get("ip").and_then(|v| v.str()).and_then(|ip| ip.parse::<Ipv4Addr>().ok());
                let port = entry.get("port").and_then(|v| v.int()).and_then(|p| u16::try_from(p).ok());
                if let (Some(ip), Some(port)) = (ip, port) {
                    peers.push(SocketAddr::new(ip.into(), port));
                }
            }
        }
        _ => {}
    }
    let interval = value.get("interval").and_then(|v| v.int()).unwrap_or(900);
    Ok(AnnounceResult { peers, interval: clamp_interval(interval) })
}

async fn announce_udp(net: &SharedNet, resolver: &Resolver, url: &str, params: &AnnounceParams) -> Result<AnnounceResult> {
    let parsed = url::Url::parse(url)?;
    let host = parsed.host_str().context("tracker URL has no host")?;
    let port = parsed.port().context("UDP tracker URL has no port")?;
    let ip = *resolver.resolve(host).await?.first().context("tracker host has no address")?;
    let target = SocketAddr::new(ip.into(), port);
    let socket = net.udp_bind().await?;
    let mut buf = [0u8; 2048];

    let exchange = |request: Vec<u8>, min_len: usize, action: u32, tid: u32| {
        let socket = &socket;
        async move {
            let mut buf = [0u8; 2048];
            for attempt in 0..2u32 {
                socket.send_to(&request, target).await?;
                let wait = Duration::from_secs(5 * (attempt as u64 + 1));
                let reply = timeout(wait, async {
                    loop {
                        let (n, from) = socket.recv_from(&mut buf).await?;
                        if from == target && n >= 8 && u32::from_be_bytes(buf[4..8].try_into().unwrap()) == tid {
                            return std::io::Result::Ok(n);
                        }
                    }
                })
                .await;
                if let Ok(n) = reply {
                    let n = n?;
                    let got = u32::from_be_bytes(buf[0..4].try_into().unwrap());
                    if got == 3 {
                        bail!("tracker error: {}", String::from_utf8_lossy(&buf[8..n]));
                    }
                    if got != action || n < min_len {
                        bail!("tracker sent an unexpected reply");
                    }
                    return Ok(buf[..n].to_vec());
                }
            }
            bail!("UDP tracker did not answer")
        }
    };

    let tid: u32 = rand::random();
    let mut connect = Vec::with_capacity(16);
    connect.extend_from_slice(&0x0417_2710_1980u64.to_be_bytes());
    connect.extend_from_slice(&0u32.to_be_bytes());
    connect.extend_from_slice(&tid.to_be_bytes());
    let reply = exchange(connect, 16, 0, tid).await?;
    let connection_id = &reply[8..16];

    let tid: u32 = rand::random();
    let mut request = Vec::with_capacity(98);
    request.extend_from_slice(connection_id);
    request.extend_from_slice(&1u32.to_be_bytes());
    request.extend_from_slice(&tid.to_be_bytes());
    request.extend_from_slice(&params.info_hash);
    request.extend_from_slice(&params.peer_id);
    request.extend_from_slice(&params.downloaded.to_be_bytes());
    request.extend_from_slice(&params.left.to_be_bytes());
    request.extend_from_slice(&params.uploaded.to_be_bytes());
    request.extend_from_slice(&(if params.started { 2u32 } else { 0 }).to_be_bytes());
    request.extend_from_slice(&0u32.to_be_bytes());
    request.extend_from_slice(&rand::random::<u32>().to_be_bytes());
    request.extend_from_slice(&200i32.to_be_bytes());
    request.extend_from_slice(&6881u16.to_be_bytes());
    let reply = exchange(request, 20, 1, tid).await?;
    let _ = &mut buf;
    let interval = u32::from_be_bytes(reply[8..12].try_into().unwrap()) as i64;
    Ok(AnnounceResult { peers: compact_peers(&reply[20..]), interval: clamp_interval(interval) })
}

const DHT_BOOTSTRAP: &[(&str, u16)] =
    &[("router.bittorrent.com", 6881), ("dht.transmissionbt.com", 6881), ("router.utorrent.com", 6881), ("dht.libtorrent.org", 25401)];

struct Node {
    id: [u8; 20],
    addr: SocketAddr,
    queried: bool,
}

fn distance(a: &[u8; 20], b: &[u8; 20]) -> [u8; 20] {
    std::array::from_fn(|i| a[i] ^ b[i])
}

/// Iterative `get_peers` lookup (BEP 5). The client never announces itself
/// and never answers queries: behind the VPN it cannot accept connections.
pub async fn dht_get_peers(net: &SharedNet, resolver: &Resolver, info_hash: [u8; 20]) -> Result<Vec<SocketAddr>> {
    let socket = net.udp_bind().await?;
    let node_id: [u8; 20] = rand::random();
    let mut nodes: Vec<Node> = Vec::new();
    for (host, port) in DHT_BOOTSTRAP {
        if let Ok(Ok(addrs)) = timeout(Duration::from_secs(5), resolver.resolve(host)).await {
            for ip in addrs.into_iter().take(2) {
                // Unknown id: sort bootstrap nodes first by pretending they are the target.
                nodes.push(Node { id: info_hash, addr: SocketAddr::new(ip.into(), *port), queried: false });
            }
        }
    }
    if nodes.is_empty() {
        bail!("no DHT bootstrap node could be resolved");
    }

    let mut query = bencode::Encoder::default();
    query.dict().str("a").dict().str("id").bytes(&node_id).str("info_hash").bytes(&info_hash).end();
    query.str("q").str("get_peers").str("t").str("gp").str("y").str("q").end();
    let query = query.0;

    let mut peers: Vec<SocketAddr> = Vec::new();
    let started = Instant::now();
    let mut buf = vec![0u8; 4096];
    for _round in 0..16 {
        if started.elapsed() > Duration::from_secs(40) || peers.len() >= 200 {
            break;
        }
        nodes.sort_by_key(|node| distance(&node.id, &info_hash));
        nodes.truncate(300);
        let batch: Vec<usize> = nodes.iter().enumerate().filter(|(i, n)| !n.queried && *i < 24).map(|(i, _)| i).take(8).collect();
        if batch.is_empty() {
            break;
        }
        for index in batch {
            nodes[index].queried = true;
            let _ = socket.send_to(&query, nodes[index].addr).await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
        while let Ok(Ok((n, _from))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
            let Ok(reply) = bencode::decode(&buf[..n]) else { continue };
            let Some(body) = reply.get("r") else { continue };
            for value in body.get("values").and_then(|v| v.list()).unwrap_or_default() {
                for peer in compact_peers(value.bytes().unwrap_or_default()) {
                    if !peers.contains(&peer) {
                        peers.push(peer);
                    }
                }
            }
            for chunk in body.get("nodes").and_then(|v| v.bytes()).unwrap_or_default().chunks_exact(26) {
                let Some(addr) = compact_peers(&chunk[20..]).pop() else { continue };
                if !nodes.iter().any(|node| node.addr == addr) {
                    nodes.push(Node { id: chunk[..20].try_into().unwrap(), addr, queried: false });
                }
            }
        }
    }
    Ok(peers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_compact_peers_and_skips_unusable_ones() {
        let data = [10, 0, 0, 1, 0x1A, 0xE1, 0, 0, 0, 0, 0, 80, 10, 0, 0, 2, 0, 0];
        assert_eq!(compact_peers(&data), vec!["10.0.0.1:6881".parse().unwrap()]);
    }
}
