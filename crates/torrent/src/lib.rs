//! Download-focused BitTorrent engine.
//!
//! The engine never opens an operating-system socket. Peers, trackers, DHT
//! and DNS all use the [`vpnnet::Net`] given to [`Session::new`], which in the
//! application is the in-process WireGuard tunnel. It makes outbound
//! connections only: a VPN exit without port forwarding cannot receive
//! inbound peers, so there is no listener to misconfigure.

mod bencode;
#[cfg(test)]
mod e2e;
pub mod metainfo;
mod sources;
mod storage;
mod torrent;
mod wire;

use std::{path::PathBuf, sync::Arc};

use anyhow::{Result, bail};
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use vpnnet::{HttpClient, SharedNet, TcpConn};

pub use torrent::{FileStatus, Stats};
use torrent::{Cmd, Shared, TorrentCtx};

#[derive(Clone, Debug)]
pub struct Options {
    pub max_peers: usize,
    pub enable_dht: bool,
    /// Trackers added to every torrent in addition to its own.
    pub extra_trackers: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self { max_peers: 60, enable_dht: true, extra_trackers: Vec::new() }
    }
}

pub struct Session {
    net: SharedNet,
    http: HttpClient,
    root: PathBuf,
    peer_id: [u8; 20],
    options: Options,
    cancel: CancellationToken,
}

impl Session {
    /// `root` receives one directory per torrent, named by its info-hash.
    pub fn new(net: SharedNet, root: PathBuf, options: Options) -> Self {
        let mut peer_id = *b"-KY0020-000000000000";
        for byte in &mut peer_id[8..] {
            *byte = b"0123456789abcdefghijklmnopqrstuvwxyz"[rand::random_range(0..36)];
        }
        Self { http: HttpClient::new(net.clone()), net, root, peer_id, options, cancel: CancellationToken::new() }
    }

    pub fn add_magnet(&self, uri: &str) -> Result<Torrent> {
        let magnet = metainfo::parse_magnet(uri)?;
        self.add(magnet.info_hash, None, magnet.trackers, magnet.name)
    }

    pub fn add_metainfo(&self, bytes: &[u8]) -> Result<Torrent> {
        let meta = metainfo::parse_torrent(bytes)?;
        self.add(meta.info_hash, Some(meta.info), meta.trackers, None)
    }

    fn add(&self, info_hash: [u8; 20], info: Option<metainfo::Info>, mut trackers: Vec<String>, name_hint: Option<String>) -> Result<Torrent> {
        if self.cancel.is_cancelled() {
            bail!("torrent session is closed");
        }
        for tracker in &self.options.extra_trackers {
            if !trackers.contains(tracker) {
                trackers.push(tracker.clone());
            }
        }
        let shared = Arc::new(Mutex::new(Shared {
            info: None,
            trackers,
            have: Default::default(),
            wanted_files: Vec::new(),
            stats: Stats::default(),
            left: 0,
            name_hint,
        }));
        let (ready_tx, ready) = watch::channel(false);
        let (cmd, cmds) = mpsc::unbounded_channel();
        let cancel = self.cancel.child_token();
        let dir = self.root.join(metainfo::hex(&info_hash));
        torrent::spawn(
            TorrentCtx {
                net: self.net.clone(),
                http: self.http.clone(),
                info_hash,
                peer_id: self.peer_id,
                dir: dir.clone(),
                max_peers: self.options.max_peers,
                enable_dht: self.options.enable_dht,
                cancel: cancel.clone(),
                shared: shared.clone(),
                ready: ready_tx,
            },
            info,
            cmds,
        );
        Ok(Torrent { inner: Arc::new(Inner { info_hash, dir, shared, cmd, cancel, ready }) })
    }

    /// Stops every torrent and closes every connection of this session.
    pub fn close(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Inner {
    info_hash: [u8; 20],
    dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    cmd: mpsc::UnboundedSender<Cmd>,
    cancel: CancellationToken,
    ready: watch::Receiver<bool>,
}

#[derive(Clone)]
pub struct Torrent {
    inner: Arc<Inner>,
}

impl Torrent {
    pub fn info_hash(&self) -> String {
        metainfo::hex(&self.inner.info_hash)
    }

    /// True once the metadata (file list and piece hashes) is known.
    pub fn ready(&self) -> bool {
        *self.inner.ready.borrow()
    }

    pub async fn wait_ready(&self) {
        let mut ready = self.inner.ready.clone();
        let _ = ready.wait_for(|ready| *ready).await;
    }

    pub fn name(&self) -> String {
        let shared = self.inner.shared.lock();
        shared.info.as_ref().map(|info| info.name.clone()).or_else(|| shared.name_hint.clone()).unwrap_or_default()
    }

    /// A complete `.torrent` file, available once [`Self::ready`] is true.
    pub fn metainfo(&self) -> Option<Vec<u8>> {
        let shared = self.inner.shared.lock();
        shared.info.as_ref().map(|info| metainfo::encode_torrent(&info.raw, &shared.trackers))
    }

    /// Files with paths relative to [`Self::storage_dir`].
    pub fn files(&self) -> Vec<FileStatus> {
        torrent::file_statuses(&self.inner.shared.lock())
    }

    /// Marks a file as wanted. Nothing is downloaded until a file is wanted.
    pub fn download_file(&self, index: usize) {
        let _ = self.inner.cmd.send(Cmd::WantFile(index));
    }

    pub fn stats(&self) -> Stats {
        self.inner.shared.lock().stats.clone()
    }

    /// Bytes of wanted pieces still missing.
    pub fn left(&self) -> u64 {
        self.inner.shared.lock().left
    }

    pub fn storage_dir(&self) -> PathBuf {
        self.inner.dir.clone()
    }

    /// Adds peer addresses learned outside the trackers and DHT.
    pub fn add_peers(&self, peers: Vec<std::net::SocketAddr>) {
        let _ = self.inner.cmd.send(Cmd::Peers(peers));
    }

    /// Hands the torrent an already-accepted connection from a peer.
    pub fn accept_incoming(&self, stream: TcpConn) {
        let _ = self.inner.cmd.send(Cmd::Incoming(stream));
    }

    /// Disconnects all peers and stops the torrent. Files stay on disk.
    pub fn stop(&self) {
        self.inner.cancel.cancel();
    }
}
