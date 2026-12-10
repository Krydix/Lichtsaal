//! The only network surface acquisition code may use.
//!
//! Indexer searches, tracker announces, DHT and peer connections all take an
//! `Arc<dyn Net>`. The single production implementation lives in the `tunnel`
//! crate and creates sockets inside an in-process WireGuard tunnel, so code
//! written against this trait has no route to the internet except the VPN.
//! When the tunnel is down those sockets stall; nothing can fall back to the
//! machine's normal connection.

mod dns;
mod http;
#[cfg(feature = "loopback-test")]
pub mod loopback;

use std::{io, net::SocketAddr, sync::Arc};

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

pub use dns::Resolver;
pub use http::{HttpClient, HttpError, HttpResponse};

pub trait TcpIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> TcpIo for T {}

pub type TcpConn = Box<dyn TcpIo>;

#[async_trait]
pub trait UdpConn: Send + Sync {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize>;
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)>;
}

#[async_trait]
pub trait Net: Send + Sync + 'static {
    async fn tcp_connect(&self, addr: SocketAddr) -> io::Result<TcpConn>;
    async fn udp_bind(&self) -> io::Result<Box<dyn UdpConn>>;
    /// DNS servers reachable through this network. Lookups never use the
    /// operating system resolver.
    fn dns_servers(&self) -> Vec<SocketAddr>;
    /// False once the tunnel is known to be unhealthy. Callers should stop
    /// work early; correctness does not depend on it.
    fn is_up(&self) -> bool;
}

pub type SharedNet = Arc<dyn Net>;
