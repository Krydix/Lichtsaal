//! Whether other devices may reach this server. The native app turns it off
//! with TV mode, so a laptop that never projects isn't open to the network.
//! This computer keeps full access, because the window, the player's streams
//! and `Lichtsaal mcp` all talk to the server over loopback. Paired devices
//! stay paired and work again as soon as access is back on.
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
};

#[derive(Clone)]
pub struct Access(Arc<Inner>);

struct Inner {
    open: AtomicBool,
    addr: SocketAddr,
    announce: bool,
    discovery: Mutex<Option<mdns_sd::ServiceDaemon>>,
}

impl Access {
    pub(crate) fn new(addr: SocketAddr, open: bool, announce: bool) -> Self {
        let access = Self(Arc::new(Inner {
            open: AtomicBool::new(open),
            addr,
            announce,
            discovery: Mutex::new(None),
        }));
        access.set(open);
        access
    }

    pub fn is_open(&self) -> bool {
        self.0.open.load(Ordering::SeqCst)
    }

    /// Opens or closes the server to other devices. Closing also drops
    /// connections that phones already have open.
    pub fn set(&self, open: bool) {
        self.0.open.store(open, Ordering::SeqCst);
        let mut discovery = self.0.discovery.lock().unwrap_or_else(|e| e.into_inner());
        match (open && self.0.announce, discovery.is_some()) {
            (true, false) => *discovery = super::network::announce(self.0.addr).ok(),
            (false, true) => {
                if let Some(daemon) = discovery.take() {
                    let _ = daemon.shutdown();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn shutdown(&self) {
        if let Some(daemon) = self
            .0
            .discovery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = daemon.shutdown();
        }
    }

    pub(crate) fn listener(&self, listener: TcpListener) -> Gate {
        Gate {
            listener,
            access: self.clone(),
        }
    }

    fn allows(&self, peer: IpAddr) -> bool {
        local(peer) || self.is_open()
    }
}

fn local(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Accepts only loopback connections while access is closed.
pub(crate) struct Gate {
    listener: TcpListener,
    access: Access,
}

impl axum::serve::Listener for Gate {
    type Io = Gated;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, peer) = axum::serve::Listener::accept(&mut self.listener).await;
            if self.access.allows(peer.ip()) {
                let access = (!local(peer.ip())).then(|| self.access.clone());
                return (Gated { stream, access }, peer);
            }
            drop(stream);
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// A connection from another device, cut off once access closes.
pub(crate) struct Gated {
    stream: TcpStream,
    access: Option<Access>,
}

impl Gated {
    fn closed(&self) -> bool {
        self.access.as_ref().is_some_and(|access| !access.is_open())
    }
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "Lichtsaal is closed to other devices",
    )
}

impl AsyncRead for Gated {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.closed() {
            return Poll::Ready(Err(refused()));
        }
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Gated {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.closed() {
            return Poll::Ready(Err(refused()));
        }
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        if self.closed() {
            return Poll::Ready(Err(refused()));
        }
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn this_computer_always_gets_in_and_others_only_while_open() {
        let access = Access::new(SocketAddr::from(([127, 0, 0, 1], 0)), false, false);
        let phone = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
        assert!(access.allows(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(access.allows(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(access.allows("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!access.allows(phone));
        access.set(true);
        assert!(access.allows(phone));
    }

    #[tokio::test]
    async fn closing_refuses_new_devices_and_cuts_open_connections() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let access = Access::new(addr, true, false);
        let mut gate = access.listener(tcp);
        let _client = TcpStream::connect(addr).await.unwrap();
        let (mut stream, _) = axum::serve::Listener::accept(&mut gate).await;
        // Loopback stays usable; a remote connection is simulated by its access.
        stream.access = Some(access.clone());
        stream.write_all(b"hi").await.unwrap();
        access.set(false);
        assert_eq!(
            stream.write_all(b"hi").await.unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        let mut buf = [0; 2];
        assert_eq!(
            stream.read(&mut buf).await.unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
    }
}
