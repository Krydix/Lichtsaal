//! Test-only [`Net`] that can reach nothing but this machine's loopback
//! interface. It exists so the torrent engine and indexers can be exercised
//! against local fixtures without any internet traffic.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
};

use async_trait::async_trait;

use crate::{Net, TcpConn, UdpConn};

#[derive(Default)]
pub struct LoopbackNet {
    dns: Vec<SocketAddr>,
}

impl LoopbackNet {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_dns(dns: SocketAddr) -> Self {
        Self { dns: vec![dns] }
    }
}

fn check(addr: SocketAddr) -> io::Result<()> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "LoopbackNet refuses non-loopback addresses"))
    }
}

struct LoopbackUdp(tokio::net::UdpSocket);

#[async_trait]
impl UdpConn for LoopbackUdp {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        check(addr)?;
        self.0.send_to(buf, addr).await
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.0.recv_from(buf).await
    }
}

#[async_trait]
impl Net for LoopbackNet {
    async fn tcp_connect(&self, addr: SocketAddr) -> io::Result<TcpConn> {
        check(addr)?;
        Ok(Box::new(tokio::net::TcpStream::connect(addr).await?))
    }
    async fn udp_bind(&self) -> io::Result<Box<dyn UdpConn>> {
        Ok(Box::new(LoopbackUdp(tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?)))
    }
    fn dns_servers(&self) -> Vec<SocketAddr> {
        self.dns.clone()
    }
    fn is_up(&self) -> bool {
        true
    }
}
