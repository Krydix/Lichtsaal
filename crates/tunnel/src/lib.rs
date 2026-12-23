//! In-process WireGuard tunnel.
//!
//! The tunnel is a userspace TCP/IP stack (smoltcp) whose only link is a
//! WireGuard session (boringtun) carried over one UDP socket to the VPN
//! server. Sockets created from [`Tunnel::net`] therefore cannot send a single
//! packet outside the VPN: there is no operating-system route to fall back
//! to. If the session dies, the sockets stall and [`TunnelStatus::up`] turns
//! false. Nothing here needs root, a TUN device or a system VPN profile, and
//! the rest of the machine keeps its normal connection.

mod config;

use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as TaskContext, Poll},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use boringtun::{
    noise::{Tunn, TunnResult, errors::WireGuardError},
    x25519::{PublicKey, StaticSecret},
};
use futures::{Sink, Stream};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tokio_smoltcp::{
    BufferSize, Net as StackNet, NetConfig,
    device::{AsyncDevice, DeviceCapabilities},
    smoltcp::{
        iface::Config as IfaceConfig,
        phy::Medium,
        wire::{HardwareAddress, IpAddress, IpCidr},
    },
};
use vpnnet::{Net, TcpConn, UdpConn};

pub use config::{WgConfig, decode_key};

/// A WireGuard session re-keys every two minutes. Three minutes without a
/// completed handshake means the server is no longer answering.
const HANDSHAKE_STALE: Duration = Duration::from_secs(180);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStatus {
    pub up: bool,
    pub reason: String,
    pub endpoint: String,
    pub last_handshake_secs: Option<u64>,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
}

struct ChannelDevice {
    caps: DeviceCapabilities,
    inbound: mpsc::Receiver<Vec<u8>>,
    outbound: mpsc::UnboundedSender<Vec<u8>>,
}

impl Stream for ChannelDevice {
    type Item = io::Result<Vec<u8>>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.inbound.poll_recv(cx).map(|packet| packet.map(Ok))
    }
}

impl Sink<Vec<u8>> for ChannelDevice {
    type Error = io::Error;
    fn poll_ready(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, packet: Vec<u8>) -> io::Result<()> {
        self.outbound.send(packet).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncDevice for ChannelDevice {
    fn capabilities(&self) -> &DeviceCapabilities {
        &self.caps
    }
}

pub struct Tunnel {
    net: Arc<TunnelNet>,
    status: watch::Receiver<TunnelStatus>,
    task: JoinHandle<()>,
}

impl Tunnel {
    /// Brings the tunnel up and waits for the first WireGuard handshake.
    pub async fn connect(config: &WgConfig) -> Result<Self> {
        let endpoint = config.resolve_endpoint().await?;
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.context("open VPN transport socket")?;
        let tunnel = Self::start(config, udp, Some(endpoint))?;
        let mut status = tunnel.status.clone();
        let wait = async {
            loop {
                if status.borrow().up {
                    return;
                }
                if status.changed().await.is_err() {
                    return;
                }
            }
        };
        if tokio::time::timeout(CONNECT_TIMEOUT, wait).await.is_err() || !tunnel.status().up {
            bail!("the VPN server at {} did not complete a WireGuard handshake; check the key and server", config.endpoint);
        }
        Ok(tunnel)
    }

    /// Starts the session on an existing UDP socket. With no fixed endpoint
    /// the tunnel acts as the responder and replies to whoever completes the
    /// handshake, which is how the tests stand up a local VPN server.
    pub fn start(config: &WgConfig, udp: UdpSocket, endpoint: Option<SocketAddr>) -> Result<Self> {
        let tunn = Tunn::new(
            StaticSecret::from(config.private_key),
            PublicKey::from(config.peer_public_key),
            config.preshared_key,
            Some(config.keepalive_secs),
            rand::random::<u32>() >> 8,
            None,
        );
        let (inbound_tx, inbound_rx) = mpsc::channel(4096);
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = config.mtu;
        let device = ChannelDevice { caps, inbound: inbound_rx, outbound: outbound_tx };

        let mut iface = IfaceConfig::new(HardwareAddress::Ip);
        iface.random_seed = rand::random();
        let octets = config.address.octets();
        let gateway = Ipv4Addr::new(octets[0], octets[1], octets[2], if octets[3] == 1 { 2 } else { 1 });
        let mut net_config =
            NetConfig::new(iface, IpCidr::new(IpAddress::Ipv4(config.address), 32), vec![IpAddress::Ipv4(gateway)]);
        net_config.buffer_size = BufferSize {
            tcp_rx_size: 512 << 10,
            tcp_tx_size: 128 << 10,
            udp_rx_size: 256 << 10,
            udp_tx_size: 64 << 10,
            udp_rx_meta_size: 256,
            udp_tx_meta_size: 64,
            ..BufferSize::default()
        };
        let stack = StackNet::new(device, net_config);

        let initial = TunnelStatus {
            up: false,
            reason: "waiting for WireGuard handshake".into(),
            endpoint: endpoint.map(|e| e.to_string()).unwrap_or_default(),
            ..TunnelStatus::default()
        };
        let (status_tx, status_rx) = watch::channel(initial);
        let task = tokio::spawn(run_session(tunn, udp, endpoint, inbound_tx, outbound_rx, status_tx));
        let net = Arc::new(TunnelNet {
            stack,
            dns: config.dns.iter().map(|ip| SocketAddr::new(IpAddr::V4(*ip), 53)).collect(),
            status: status_rx.clone(),
            closed: AtomicBool::new(false),
        });
        Ok(Self { net, status: status_rx, task })
    }

    /// The tunnel-bound network. This is the only way to obtain sockets.
    pub fn net(&self) -> Arc<dyn Net> {
        self.net.clone()
    }

    pub fn status(&self) -> TunnelStatus {
        self.status.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<TunnelStatus> {
        self.status.clone()
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Handles to the network may outlive the tunnel; make them refuse work.
        self.net.closed.store(true, Ordering::SeqCst);
        self.task.abort();
    }
}

async fn run_session(
    mut tunn: Tunn,
    udp: UdpSocket,
    mut endpoint: Option<SocketAddr>,
    inbound: mpsc::Sender<Vec<u8>>,
    mut outbound: mpsc::UnboundedReceiver<Vec<u8>>,
    status: watch::Sender<TunnelStatus>,
) {
    let mut scratch = vec![0u8; 65536];
    let mut datagram = vec![0u8; 65536];
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    let started = Instant::now();
    let mut expired = false;

    if let Some(target) = endpoint
        && let TunnResult::WriteToNetwork(packet) = tunn.format_handshake_initiation(&mut scratch, false)
    {
        let _ = udp.send_to(packet, target).await;
    }

    loop {
        tokio::select! {
            packet = outbound.recv() => {
                let Some(packet) = packet else { break };
                if let (TunnResult::WriteToNetwork(wire), Some(target)) = (tunn.encapsulate(&packet, &mut scratch), endpoint) {
                    let _ = udp.send_to(wire, target).await;
                }
            }
            received = udp.recv_from(&mut datagram) => {
                let Ok((len, from)) = received else { continue };
                if endpoint.is_some_and(|fixed| fixed != from) && !status.borrow().endpoint.is_empty() {
                    continue;
                }
                let mut result = tunn.decapsulate(Some(from.ip()), &datagram[..len], &mut scratch);
                loop {
                    match result {
                        TunnResult::WriteToNetwork(wire) => {
                            endpoint.get_or_insert(from);
                            let _ = udp.send_to(wire, endpoint.unwrap_or(from)).await;
                            result = tunn.decapsulate(None, &[], &mut scratch);
                            continue;
                        }
                        TunnResult::WriteToTunnelV4(packet, _) => {
                            endpoint.get_or_insert(from);
                            // A full queue behaves like a full NIC ring: drop and let TCP retransmit.
                            let _ = inbound.try_send(packet.to_vec());
                        }
                        _ => {}
                    }
                    break;
                }
            }
            _ = ticker.tick() => {
                match tunn.update_timers(&mut scratch) {
                    TunnResult::WriteToNetwork(wire) => {
                        if let Some(target) = endpoint {
                            let _ = udp.send_to(wire, target).await;
                        }
                    }
                    TunnResult::Err(WireGuardError::ConnectionExpired) => expired = true,
                    _ => {}
                }
                let (handshake_age, tx, rx, _, _) = tunn.stats();
                if handshake_age.is_some_and(|age| age < HANDSHAKE_STALE) {
                    expired = false;
                }
                let up = !expired && handshake_age.is_some_and(|age| age < HANDSHAKE_STALE);
                let reason = if up {
                    String::new()
                } else if handshake_age.is_some() {
                    "the VPN server stopped answering; download traffic is blocked".to_string()
                } else if started.elapsed() > CONNECT_TIMEOUT {
                    "no WireGuard handshake from the VPN server".to_string()
                } else {
                    "waiting for WireGuard handshake".to_string()
                };
                status.send_if_modified(|current| {
                    let changed = current.up != up || current.reason != reason;
                    current.up = up;
                    current.reason = reason;
                    current.last_handshake_secs = handshake_age.map(|age| age.as_secs());
                    current.tx_bytes = tx as u64;
                    current.rx_bytes = rx as u64;
                    changed
                });
            }
        }
    }
    status.send_modify(|current| {
        current.up = false;
        current.reason = "the VPN tunnel was closed".into();
    });
}

struct TunnelNet {
    stack: StackNet,
    dns: Vec<SocketAddr>,
    status: watch::Receiver<TunnelStatus>,
    closed: AtomicBool,
}

struct TunnelUdp(tokio_smoltcp::UdpSocket);

#[async_trait]
impl UdpConn for TunnelUdp {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        self.0.send_to(buf, addr).await
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.0.recv_from(buf).await
    }
}

impl TunnelNet {
    fn require_up(&self) -> io::Result<()> {
        if self.is_up() {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::NotConnected, "VPN tunnel is down"))
        }
    }
}

#[async_trait]
impl Net for TunnelNet {
    async fn tcp_connect(&self, addr: SocketAddr) -> io::Result<TcpConn> {
        self.require_up()?;
        if !addr.is_ipv4() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "IPv6 is disabled inside the tunnel"));
        }
        Ok(Box::new(self.stack.tcp_connect(addr).await?))
    }

    async fn udp_bind(&self) -> io::Result<Box<dyn UdpConn>> {
        self.require_up()?;
        let socket = self.stack.udp_bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await?;
        Ok(Box::new(TunnelUdp(socket)))
    }

    fn dns_servers(&self) -> Vec<SocketAddr> {
        self.dns.clone()
    }

    fn is_up(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && self.status.borrow().up
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn keypair() -> ([u8; 32], [u8; 32]) {
        let secret = StaticSecret::from(rand::random::<[u8; 32]>());
        (secret.to_bytes(), PublicKey::from(&secret).to_bytes())
    }

    /// Two userspace stacks joined only by WireGuard over loopback UDP: the
    /// "server" listens on its tunnel address and the client reaches it
    /// through the encrypted session.
    #[tokio::test(flavor = "multi_thread")]
    async fn carries_tcp_and_udp_through_wireguard_and_fails_closed() {
        let (client_secret, client_public) = keypair();
        let (server_secret, server_public) = keypair();
        let server_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_udp.local_addr().unwrap();
        let base = WgConfig {
            private_key: server_secret,
            peer_public_key: client_public,
            preshared_key: None,
            endpoint: String::new(),
            address: Ipv4Addr::new(10, 9, 0, 1),
            dns: vec![],
            keepalive_secs: 25,
            mtu: 1420,
        };
        let server = Tunnel::start(&base, server_udp, None).unwrap();
        let listener_net = server.net.clone();
        let dns = listener_net.stack.udp_bind("10.9.0.1:53".parse().unwrap()).await.unwrap();
        let mut listener = listener_net.stack.tcp_bind("10.9.0.1:7000".parse().unwrap()).await.unwrap();
        let echo_udp = listener_net.stack.udp_bind("10.9.0.1:7001".parse().unwrap()).await.unwrap();
        let peer_task = tokio::spawn(async move {
            let (mut stream, peer) = listener.accept().await.unwrap();
            assert_eq!(peer.ip(), Ipv4Addr::new(10, 9, 0, 2));
            let mut payload = vec![0u8; 300_000];
            stream.read_exact(&mut payload).await.unwrap();
            stream.write_all(&payload).await.unwrap();
            stream.flush().await.unwrap();
            stream
        });
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (n, from) = echo_udp.recv_from(&mut buf).await.unwrap();
            echo_udp.send_to(&buf[..n], from).await.unwrap();
            // Dropping a socket discards datagrams the stack has not sent yet.
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let dns_task = tokio::spawn(async move {
            let mut query = [0u8; 512];
            let (n, from) = dns.recv_from(&mut query).await.unwrap();
            assert_eq!(from.ip(), Ipv4Addr::new(10, 9, 0, 2));
            assert_eq!(&query[12..n], b"\x04peer\x07invalid\0\0\x01\0\x01");
            let mut reply = query[..n].to_vec();
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            reply[7] = 1;
            reply.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 9, 0, 1]);
            dns.send_to(&reply, from).await.unwrap();
            dns
        });
        let client_config = WgConfig {
            dns: vec![Ipv4Addr::new(10, 9, 0, 1)],
            private_key: client_secret,
            peer_public_key: server_public,
            endpoint: server_addr.to_string(),
            address: Ipv4Addr::new(10, 9, 0, 2),
            ..base
        };
        let client = Tunnel::connect(&client_config).await.unwrap();
        assert!(client.status().up);
        let net = client.net();

        let resolver = vpnnet::Resolver::new(net.clone());
        let addr = resolver.resolve("peer.invalid").await.unwrap()[0];
        let _dns = dns_task.await.unwrap();
        assert_eq!(addr, Ipv4Addr::new(10, 9, 0, 1));
        assert!(net.tcp_connect("[::1]:7000".parse().unwrap()).await.is_err());
        let mut stream = net.tcp_connect(SocketAddr::new(addr.into(), 7000)).await.unwrap();
        let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();
        let (mut reader, mut writer) = tokio::io::split(stream.as_mut());
        let (_, echoed) = tokio::join!(
            async {
                writer.write_all(&payload).await.unwrap();
                writer.flush().await.unwrap();
            },
            async {
                let mut echoed = vec![0u8; expected.len()];
                reader.read_exact(&mut echoed).await.unwrap();
                echoed
            }
        );
        assert_eq!(echoed, expected);

        let udp = net.udp_bind().await.unwrap();
        udp.send_to(b"ping", "10.9.0.1:7001".parse().unwrap()).await.unwrap();
        let mut buf = [0u8; 16];
        let (n, _) = tokio::time::timeout(Duration::from_secs(5), udp.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..n], b"ping");

        // A wrong key never produces a session, so no socket is ever handed out.
        let (stranger_secret, _) = keypair();
        let rejected = WgConfig { private_key: stranger_secret, ..client_config.clone() };
        let rejected_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let rejected = Tunnel::start(&rejected, rejected_udp, Some(server_addr)).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!rejected.status().up);
        let error = rejected.net().tcp_connect("10.9.0.1:7000".parse().unwrap()).await.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        assert!(rejected.net().udp_bind().await.is_err());

        // Handles kept after the tunnel is gone refuse to create sockets.
        let mut peer = peer_task.await.unwrap();
        drop(client);
        // Existing streams may buffer writes, but cannot deliver data after teardown.
        let _ = tokio::time::timeout(Duration::from_millis(100), stream.write_all(b"blocked")).await;
        let received = tokio::time::timeout(Duration::from_millis(300), peer.read(&mut buf)).await;
        assert!(!matches!(received, Ok(Ok(n)) if n > 0));
        assert!(!net.is_up());
        assert!(net.udp_bind().await.is_err());
        assert!(resolver.resolve("another.invalid").await.is_err());
        assert!(net.tcp_connect("10.9.0.1:7000".parse().unwrap()).await.is_err());
    }
}
