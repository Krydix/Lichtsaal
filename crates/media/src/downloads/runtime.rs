//! The boundary between the download supervisor and a BitTorrent engine.
//!
//! The supervisor owns policy (which files, when to stop, what to persist);
//! an engine behind these traits owns the wire protocol and the payload
//! files. An engine receives its only network handle from
//! [`RuntimeFactory::create`] and must never open OS sockets of its own.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;

/// Creates one engine instance per VPN session.
#[async_trait]
pub trait RuntimeFactory: Send + Sync {
    /// Starts an engine whose every connection (peers, trackers, DHT, web
    /// seeds, DNS) goes through `net`, and which stores payload below
    /// `data_dir`.
    ///
    /// * `net` is the tunnel-bound network of the currently open VPN gate.
    ///   The engine must not fall back to any other network when `net`
    ///   fails; it should simply stall.
    /// * `data_dir` exists with mode 0700 before this is called. The payload
    ///   of a torrent lives in `<data_dir>/<info hash as lower-case hex>/`,
    ///   and partial data found there must be verified and reused, because
    ///   the same directory is handed to the next engine after a VPN
    ///   reconnect or a restart of the application.
    ///
    /// The supervisor calls this at most once per VPN session and always
    /// calls [`TorrentRuntime::close`] on the result before creating another.
    async fn create(&self, net: vpnnet::SharedNet, data_dir: PathBuf) -> anyhow::Result<Arc<dyn TorrentRuntime>>;
}

/// A running engine.
#[async_trait]
pub trait TorrentRuntime: Send + Sync {
    /// Adds a torrent by magnet URI and starts looking for its metadata.
    /// No payload is downloaded until [`RuntimeTorrent::start_download`].
    /// Adding a torrent that is already present returns its handle.
    async fn add_magnet(&self, magnet: &str) -> anyhow::Result<Arc<dyn RuntimeTorrent>>;

    /// Adds a torrent from the bytes of a `.torrent` file (or of the
    /// metainfo previously returned by [`RuntimeTorrent::metainfo`]).
    /// The returned handle is normally [`ready`](RuntimeTorrent::ready)
    /// immediately. No payload is downloaded until
    /// [`RuntimeTorrent::start_download`].
    async fn add_metainfo(&self, metainfo: &[u8]) -> anyhow::Result<Arc<dyn RuntimeTorrent>>;

    /// Stops all networking and releases every file handle. Returns once no
    /// further packet will be sent. Payload on disk is kept. Idempotent;
    /// every handle of this runtime is unusable afterwards.
    async fn close(&self);
}

/// One torrent inside a runtime. The getters are cheap, never block and
/// return a consistent snapshot; they are polled about once per second.
#[async_trait]
pub trait RuntimeTorrent: Send + Sync {
    /// True once the info dictionary is known (immediately for metainfo,
    /// after the metadata exchange for magnets). Until then `name`, `files`
    /// and `metainfo` have nothing to report.
    fn ready(&self) -> bool;

    /// The v1 info hash as 40 lower-case hex digits. Known from the start.
    fn info_hash(&self) -> String;

    /// The torrent's display name; empty until [`ready`](Self::ready).
    fn name(&self) -> String;

    /// A complete bencoded `.torrent` document that
    /// [`TorrentRuntime::add_metainfo`] accepts, so the torrent can be
    /// resumed without the magnet's metadata exchange. Fails until
    /// [`ready`](Self::ready).
    fn metainfo(&self) -> anyhow::Result<Vec<u8>>;

    /// Every file of the torrent in metainfo order; empty until
    /// [`ready`](Self::ready).
    fn files(&self) -> Vec<RuntimeFile>;

    /// True while data that was already on disk is still being checked.
    /// Until then [`RuntimeFile::bytes_completed`] says too little.
    fn checking(&self) -> bool {
        false
    }

    /// Cumulative transfer counters and current peer counts.
    fn stats(&self) -> RuntimeStats;

    /// Starts (or continues) downloading exactly the files whose
    /// [`RuntimeFile::index`] is listed; all other files stay unrequested.
    /// Called once per attach, after `ready`. Data already on disk is
    /// verified rather than downloaded again. Seeding of completed pieces
    /// continues until the torrent is dropped or the runtime closed.
    async fn start_download(&self, file_indices: &[usize]) -> anyhow::Result<()>;

    /// Fetches a file in playing order from `offset` inside it instead of
    /// in swarm-friendly order, and starts the file if it was not wanted.
    /// The latest call wins. Engines that cannot do this ignore the call.
    fn stream_from(&self, file_index: usize, offset: u64) {
        let _ = (file_index, offset);
    }

    /// Ends [`stream_from`](Self::stream_from); the download itself goes on.
    fn stop_streaming(&self) {}

    /// Verified bytes of a file readable without a gap from `offset`.
    fn available_from(&self, file_index: usize, offset: u64) -> u64 {
        let _ = (file_index, offset);
        0
    }

    /// Up to `max_len` verified bytes of a file at `offset`. Waits while
    /// they are still downloading, returns fewer when only part is there and
    /// nothing at the end of the file, and fails once the torrent is gone.
    async fn read_file(&self, file_index: usize, offset: u64, max_len: usize) -> anyhow::Result<Vec<u8>> {
        let _ = (file_index, offset, max_len);
        anyhow::bail!("this torrent engine cannot stream")
    }

    /// Removes the torrent from the runtime and stops its networking. The
    /// payload on disk is kept (the library may hold hard links to it).
    /// Idempotent.
    async fn drop_torrent(&self);
}

/// A snapshot of one file of a torrent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeFile {
    /// Position in the metainfo file list, as used by
    /// [`RuntimeTorrent::start_download`].
    pub index: usize,
    /// Slash-separated path relative to `<data_dir>/<info hash hex>/`. For a
    /// multi-file torrent it starts with the torrent's root directory name
    /// (`Show.S01/Show.S01E01.mkv`); for a single-file torrent it is the
    /// file name. The file on disk is at exactly
    /// `<data_dir>/<info hash hex>/<path>`. Paths are reported as found in
    /// the metainfo; the supervisor rejects unsafe ones.
    pub path: String,
    /// Size in bytes.
    pub length: i64,
    /// Verified bytes on disk, `0..=length`.
    pub bytes_completed: i64,
}

/// Cumulative counters since the torrent was added to this runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RuntimeStats {
    /// Payload bytes received from peers.
    pub bytes_read: i64,
    /// Payload bytes sent to peers.
    pub bytes_written: i64,
    /// Peers currently connected.
    pub active_peers: i32,
    /// Connected peers that have the complete torrent.
    pub connected_seeders: i32,
}
