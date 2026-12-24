//! One torrent: a single actor task owns all state and talks to per-peer
//! reader/writer tasks over channels.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use parking_lot::Mutex;
use sha1::{Digest, Sha1};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::{mpsc, watch},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use vpnnet::{HttpClient, SharedNet, TcpConn};

use crate::{
    bencode::{self, Encoder},
    metainfo::{self, BLOCK, Info, MAX_INFO_BYTES},
    sources::{self, AnnounceParams},
    storage::Storage,
    resume,
    wire::{self, Bits, Msg},
};

const PIPELINE: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SNUB_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_UNCHOKED: usize = 16;
const UT_METADATA: u8 = 1;
const UT_PEX: u8 = 2;
const METADATA_PIECE: usize = 16 * 1024;
/// Blocks a peer may have waiting to be sent; matches the `reqq` we advertise.
const MAX_QUEUED_UPLOADS: usize = 250;
const DISK_RETRY: Duration = Duration::from_secs(30);
/// How often the verified pieces are recorded while a download is running.
const RECORD_EVERY: Duration = Duration::from_secs(60);
/// How far ahead of the reading position a streamed file is fetched first.
const STREAM_WINDOW: u64 = 48 << 20;
/// The end of a streamed file holds the index of most containers; players read it before the picture.
const STREAM_TAIL: u64 = 4 << 20;
/// Pieces right at the reading position that may be asked of a second peer when the first is slow.
const STREAM_URGENT: usize = 4;
const STREAM_URGENT_AFTER: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Payload bytes received from peers, including data that later failed verification.
    pub bytes_read: u64,
    /// Payload bytes sent to peers.
    pub bytes_written: u64,
    pub active_peers: usize,
    pub connected_seeders: usize,
    pub known_peers: usize,
    pub down_rate: u64,
    pub up_rate: u64,
}

#[derive(Clone, Debug)]
pub struct FileStatus {
    pub index: usize,
    pub path: String,
    pub length: u64,
    pub bytes_completed: u64,
    pub wanted: bool,
}

pub(crate) struct Shared {
    pub info: Option<Arc<Info>>,
    pub trackers: Vec<String>,
    pub have: Bits,
    pub wanted_files: Vec<bool>,
    pub stats: Stats,
    pub left: u64,
    pub name_hint: Option<String>,
    pub storage: Option<Arc<Storage>>,
    /// Files whose data on disk is still being checked.
    pub checking: usize,
    /// Counts every change of `have`, so readers can wait for pieces.
    pub progress: watch::Sender<u64>,
}

pub(crate) enum Cmd {
    WantFile(usize),
    /// Fetch this file in playing order from the byte offset inside it.
    Focus { file: usize, offset: u64 },
    Unfocus,
    Incoming(TcpConn),
    Peers(Vec<SocketAddr>),
}

enum Ev {
    Connected {
        id: u64,
        addr: SocketAddr,
        tx: mpsc::UnboundedSender<Msg>,
        extensions: bool,
        cancel: CancellationToken,
        uploads: Arc<AtomicUsize>,
    },
    Msg { id: u64, msg: Msg },
    Gone { id: u64, addr: SocketAddr },
    Peers(Vec<SocketAddr>),
    Verified { index: u32, ok: bool, disk_error: Option<String> },
    Checked { pieces: Vec<u32>, good: Vec<u32> },
    Recorded,
}

struct Peer {
    tx: mpsc::UnboundedSender<Msg>,
    cancel: CancellationToken,
    /// Blocks read for this peer that its writer has not sent yet.
    uploads: Arc<AtomicUsize>,
    bits: Bits,
    raw_bits: Option<Bytes>,
    early_haves: Vec<u32>,
    peer_choking: bool,
    am_interested: bool,
    peer_interested: bool,
    am_choking: bool,
    inflight: usize,
    last_data: Instant,
    ext_metadata: Option<u8>,
    ext_pex: Option<u8>,
    metadata_size: Option<usize>,
}

/// The part of a file that a player is reading, in pieces.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    file: usize,
    first: u32,
    last: u32,
    head: u32,
}

struct Active {
    data: Vec<u8>,
    got: Vec<bool>,
    requested: Vec<Option<(u64, Instant)>>,
    got_count: usize,
}

struct MetaFetch {
    data: Vec<u8>,
    got: Vec<bool>,
    requested: Vec<Option<(u64, Instant)>>,
}

struct AddrState {
    fails: u8,
    connected: bool,
}

pub(crate) struct TorrentCtx {
    pub net: SharedNet,
    pub http: HttpClient,
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    pub dir: PathBuf,
    pub max_peers: usize,
    pub enable_dht: bool,
    pub cancel: CancellationToken,
    pub shared: Arc<Mutex<Shared>>,
    pub ready: watch::Sender<bool>,
}

struct Actor {
    ctx: TorrentCtx,
    events: mpsc::Sender<Ev>,
    info: Option<Arc<Info>>,
    storage: Option<Arc<Storage>>,
    meta: Option<MetaFetch>,
    have: Bits,
    wanted: Bits,
    focus: Option<Focus>,
    availability: Vec<u16>,
    active: HashMap<u32, Active>,
    busy: HashSet<u32>,
    /// Set after a disk write failed; no new blocks are requested until then.
    disk_retry_at: Option<Instant>,
    /// Pieces in the last resume record, when it was written, and whether one is being written now.
    recorded: (usize, Instant),
    recording: bool,
    peers: HashMap<u64, Peer>,
    next_peer: u64,
    connecting: usize,
    addrs: HashMap<SocketAddr, AddrState>,
    candidates: VecDeque<SocketAddr>,
    retries: Vec<(Instant, SocketAddr)>,
    stats: Stats,
    last_rate: (Instant, u64, u64),
}

pub(crate) fn spawn(ctx: TorrentCtx, info: Option<Info>, cmds: mpsc::UnboundedReceiver<Cmd>) {
    let (events, inbox) = mpsc::channel(2048);
    let now = Instant::now();
    let mut actor = Actor {
        events,
        info: None,
        storage: None,
        meta: None,
        have: Bits::default(),
        wanted: Bits::default(),
        focus: None,
        availability: Vec::new(),
        active: HashMap::new(),
        busy: HashSet::new(),
        disk_retry_at: None,
        recorded: (0, now),
        recording: false,
        peers: HashMap::new(),
        next_peer: 1,
        connecting: 0,
        addrs: HashMap::new(),
        candidates: VecDeque::new(),
        retries: Vec::new(),
        stats: Stats::default(),
        last_rate: (now, 0, 0),
        ctx,
    };
    if let Some(info) = info {
        actor.install_info(info);
    }
    actor.spawn_sources();
    tokio::spawn(actor.run(inbox, cmds));
}

impl Actor {
    async fn run(mut self, mut inbox: mpsc::Receiver<Ev>, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let cancel = self.ctx.cancel.clone();
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                Some(event) = inbox.recv() => self.on_event(event),
                Some(cmd) = cmds.recv() => self.on_cmd(cmd),
                _ = tick.tick() => self.on_tick(),
            }
        }
        for peer in self.peers.values() {
            peer.cancel.cancel();
        }
        self.record();
    }

    /// Writes down which pieces are verified, when that changed.
    fn record(&mut self) {
        let Some(storage) = self.storage.clone() else { return };
        let count = self.have.count();
        if self.recording || count == self.recorded.0 {
            return;
        }
        self.recording = true;
        self.recorded = (count, Instant::now());
        let (dir, info_hash, have, events) = (self.ctx.dir.clone(), self.ctx.info_hash, self.have.clone(), self.events.clone());
        tokio::task::spawn_blocking(move || {
            if let Err(error) = resume::save(&dir, &info_hash, &storage, &have) {
                tracing::debug!(%error, "could not record the verified pieces");
            }
            let _ = events.blocking_send(Ev::Recorded);
        });
    }

    fn spawn_sources(&self) {
        let trackers = self.ctx.shared.lock().trackers.clone();
        for url in trackers {
            let (net, http, shared, events, cancel) =
                (self.ctx.net.clone(), self.ctx.http.clone(), self.ctx.shared.clone(), self.events.clone(), self.ctx.cancel.clone());
            let (info_hash, peer_id) = (self.ctx.info_hash, self.ctx.peer_id);
            tokio::spawn(async move {
                let mut started = true;
                loop {
                    let params = {
                        let shared = shared.lock();
                        AnnounceParams {
                            info_hash,
                            peer_id,
                            downloaded: shared.stats.bytes_read,
                            uploaded: shared.stats.bytes_written,
                            left: if shared.info.is_some() { shared.left } else { u64::from(u32::MAX) },
                            started,
                        }
                    };
                    let attempt = timeout(Duration::from_secs(30), sources::announce(&net, &http, &url, &params));
                    let wait = tokio::select! {
                        _ = cancel.cancelled() => return,
                        result = attempt => match result {
                            Ok(Ok(result)) => {
                                started = false;
                                tracing::debug!(tracker = %url, peers = result.peers.len(), "tracker announce");
                                if events.send(Ev::Peers(result.peers)).await.is_err() { return; }
                                result.interval
                            }
                            Ok(Err(error)) => { tracing::debug!(tracker = %url, %error, "tracker announce failed"); Duration::from_secs(300) }
                            Err(_) => Duration::from_secs(300),
                        },
                    };
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            });
        }
        if self.ctx.enable_dht {
            let (net, http, shared, events, cancel) =
                (self.ctx.net.clone(), self.ctx.http.clone(), self.ctx.shared.clone(), self.events.clone(), self.ctx.cancel.clone());
            let info_hash = self.ctx.info_hash;
            tokio::spawn(async move {
                loop {
                    let needs_peers = {
                        let shared = shared.lock();
                        shared.stats.active_peers < 25 && (shared.info.is_none() || shared.left > 0)
                    };
                    if needs_peers {
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            result = sources::dht_get_peers(&net, http.resolver(), info_hash) => {
                                if let Ok(peers) = result {
                                    tracing::debug!(peers = peers.len(), "DHT lookup finished");
                                    if events.send(Ev::Peers(peers)).await.is_err() { return; }
                                }
                            }
                        }
                    }
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(Duration::from_secs(120)) => {}
                    }
                }
            });
        }
    }

    fn install_info(&mut self, info: Info) {
        let info = Arc::new(info);
        let pieces = info.num_pieces() as usize;
        self.have = Bits::new(pieces);
        self.wanted = Bits::new(pieces);
        self.availability = vec![0; pieces];
        self.storage = Some(Arc::new(Storage::new(&self.ctx.dir, &info)));
        self.meta = None;
        for peer in self.peers.values_mut() {
            peer.bits = match peer.raw_bits.take() {
                Some(raw) => Bits::from_wire(&raw, pieces),
                None => Bits::new(pieces),
            };
            for index in peer.early_haves.drain(..) {
                peer.bits.set(index as usize, true);
            }
            for index in peer.bits.ones() {
                self.availability[index] = self.availability[index].saturating_add(1);
            }
        }
        {
            let mut shared = self.ctx.shared.lock();
            shared.have = self.have.clone();
            shared.wanted_files = vec![false; info.files.len()];
            shared.info = Some(info.clone());
            shared.storage = self.storage.clone();
            shared.left = 0;
        }
        self.info = Some(info);
        let _ = self.ctx.ready.send(true);
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Incoming(stream) => self.start_peer("0.0.0.0:0".parse().unwrap(), Some(stream)),
            Cmd::Peers(peers) => self.on_event(Ev::Peers(peers)),
            Cmd::Unfocus => self.focus = None,
            Cmd::Focus { file, offset } => {
                let Some(info) = self.info.clone() else { return };
                let Some(entry) = info.files.get(file).filter(|f| !f.padding && f.length > 0) else { return };
                let Some((first, last)) = info.file_pieces(entry) else { return };
                let head = (((entry.offset + offset.min(entry.length - 1)) / info.piece_length) as u32).clamp(first, last);
                let focus = Focus { file, first, last, head };
                if self.focus == Some(focus) {
                    return;
                }
                self.focus = Some(focus);
                if !self.ctx.shared.lock().wanted_files.get(file).copied().unwrap_or(false) {
                    self.ctx.shared.lock().checking += 1;
                    return self.on_cmd(Cmd::WantFile(file));
                }
                let ids: Vec<u64> = self.peers.keys().copied().collect();
                for id in ids {
                    self.fill_requests(id);
                }
            }
            Cmd::WantFile(index) => {
                let pieces = self.info.clone().zip(self.storage.clone()).and_then(|(info, storage)| {
                    let file = info.files.get(index).filter(|f| !f.padding)?;
                    self.ctx.shared.lock().wanted_files[index] = true;
                    let pieces = info.file_pieces(file)?;
                    Some((info, storage, pieces))
                });
                let Some((info, storage, (first, last))) = pieces else {
                    self.checked_file();
                    return;
                };
                let fresh: Vec<u32> = (first..=last).filter(|p| !self.wanted.get(*p as usize)).collect();
                for piece in &fresh {
                    self.wanted.set(*piece as usize, true);
                    self.busy.insert(*piece);
                }
                self.publish();
                // Re-check what is already on disk so restarts resume instead of starting over.
                let (events, dir, info_hash) = (self.events.clone(), self.ctx.dir.clone(), self.ctx.info_hash);
                tokio::task::spawn_blocking(move || {
                    let known = resume::load(&dir, &info_hash, &storage, &info);
                    let good = fresh.iter().copied().filter(|p| known.get(*p as usize) || storage.verify_piece(&info, *p)).collect();
                    let _ = events.blocking_send(Ev::Checked { pieces: fresh, good });
                });
            }
        }
    }

    fn start_peer(&mut self, addr: SocketAddr, incoming: Option<TcpConn>) {
        let id = self.next_peer;
        self.next_peer += 1;
        if incoming.is_none() {
            self.connecting += 1;
        }
        let (net, events, cancel) = (self.ctx.net.clone(), self.events.clone(), self.ctx.cancel.child_token());
        let (info_hash, peer_id) = (self.ctx.info_hash, self.ctx.peer_id);
        tokio::spawn(async move {
            let outgoing = incoming.is_none();
            let session = async {
                let mut stream = match incoming {
                    Some(stream) => stream,
                    None => timeout(Duration::from_secs(10), net.tcp_connect(addr)).await??,
                };
                let handshake = timeout(Duration::from_secs(10), async {
                    if outgoing {
                        wire::write_handshake(&mut stream, &info_hash, &peer_id).await?;
                        wire::read_handshake(&mut stream).await
                    } else {
                        let theirs = wire::read_handshake(&mut stream).await?;
                        wire::write_handshake(&mut stream, &info_hash, &peer_id).await?;
                        Ok(theirs)
                    }
                })
                .await??;
                if handshake.info_hash != info_hash || handshake.peer_id == peer_id {
                    anyhow::bail!("peer is serving a different torrent");
                }
                let (reader, mut writer) = tokio::io::split(stream);
                let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
                let uploads = Arc::new(AtomicUsize::new(0));
                events
                    .send(Ev::Connected {
                        id,
                        addr,
                        tx,
                        extensions: handshake.extensions,
                        cancel: cancel.clone(),
                        uploads: uploads.clone(),
                    })
                    .await
                    .map_err(|_| anyhow::anyhow!("torrent stopped"))?;
                let writer_cancel = cancel.clone();
                tokio::spawn(async move {
                    let mut buf = BytesMut::with_capacity(64 * 1024);
                    loop {
                        let msg = tokio::select! {
                            _ = writer_cancel.cancelled() => break,
                            msg = rx.recv() => match msg { Some(msg) => msg, None => break },
                            _ = tokio::time::sleep(Duration::from_secs(60)) => Msg::KeepAlive,
                        };
                        buf.clear();
                        let mut sent_blocks = usize::from(matches!(msg, Msg::Piece { .. }));
                        wire::encode_msg(&msg, &mut buf);
                        while buf.len() < 256 * 1024 {
                            match rx.try_recv() {
                                Ok(next) => {
                                    sent_blocks += usize::from(matches!(next, Msg::Piece { .. }));
                                    wire::encode_msg(&next, &mut buf);
                                }
                                Err(_) => break,
                            }
                        }
                        // A peer that stops reading must not keep this task (and its queue) alive.
                        let write = async { writer.write_all(&buf).await.is_ok() && writer.flush().await.is_ok() };
                        let written = tokio::select! {
                            _ = writer_cancel.cancelled() => false,
                            done = timeout(Duration::from_secs(120), write) => done.unwrap_or(false),
                        };
                        if !written {
                            break;
                        }
                        let _ = uploads.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(sent_blocks)));
                    }
                    writer_cancel.cancel();
                });
                let mut reader = BufReader::with_capacity(128 * 1024, reader);
                loop {
                    let msg = timeout(Duration::from_secs(150), wire::read_msg(&mut reader)).await??;
                    if events.send(Ev::Msg { id, msg }).await.is_err() {
                        break;
                    }
                }
                anyhow::Ok(())
            };
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = session => {}
            }
            cancel.cancel();
            let _ = events.send(Ev::Gone { id, addr }).await;
        });
    }

    fn on_event(&mut self, event: Ev) {
        match event {
            Ev::Peers(peers) => {
                for addr in peers {
                    if self.addrs.len() < 5000 && !self.addrs.contains_key(&addr) {
                        self.addrs.insert(addr, AddrState { fails: 0, connected: false });
                        self.candidates.push_back(addr);
                    }
                }
                self.connect_more();
            }
            Ev::Connected { id, addr, tx, extensions, cancel, uploads } => {
                if !addr.ip().is_unspecified() {
                    self.connecting = self.connecting.saturating_sub(1);
                    if let Some(state) = self.addrs.get_mut(&addr) {
                        state.connected = true;
                    }
                }
                let pieces = self.info.as_ref().map(|i| i.num_pieces() as usize).unwrap_or(0);
                let peer = Peer {
                    tx,
                    cancel,
                    uploads,
                    bits: Bits::new(pieces),
                    raw_bits: None,
                    early_haves: Vec::new(),
                    peer_choking: true,
                    am_interested: false,
                    peer_interested: false,
                    am_choking: true,
                    inflight: 0,
                    last_data: Instant::now(),
                    ext_metadata: None,
                    ext_pex: None,
                    metadata_size: None,
                };
                if extensions {
                    let mut hello = Encoder::default();
                    hello.dict().str("m").dict().str("ut_metadata").int(UT_METADATA as i64).str("ut_pex").int(UT_PEX as i64).end();
                    if let Some(info) = &self.info {
                        hello.str("metadata_size").int(info.raw.len() as i64);
                    }
                    hello.str("reqq").int(250).str("v").str(concat!("Lichtsaal ", env!("CARGO_PKG_VERSION"))).end();
                    let _ = peer.tx.send(Msg::Extended { id: 0, payload: hello.0.into() });
                }
                if self.have.count() > 0 {
                    let _ = peer.tx.send(Msg::Bitfield(Bytes::copy_from_slice(self.have.wire())));
                }
                self.peers.insert(id, peer);
            }
            Ev::Gone { id, addr } => {
                if let Some(peer) = self.peers.remove(&id) {
                    for index in peer.bits.ones() {
                        self.availability[index] = self.availability[index].saturating_sub(1);
                    }
                    self.release_requests(id);
                } else if !addr.ip().is_unspecified() {
                    self.connecting = self.connecting.saturating_sub(1);
                }
                if let Some(state) = self.addrs.get_mut(&addr) {
                    state.fails = if state.connected { 1 } else { state.fails + 1 };
                    state.connected = false;
                    if state.fails < 3 {
                        self.retries.push((Instant::now() + Duration::from_secs(90 * state.fails as u64), addr));
                    }
                }
                self.connect_more();
            }
            Ev::Msg { id, msg } => self.on_msg(id, msg),
            Ev::Verified { index, ok, disk_error } => {
                self.busy.remove(&index);
                if ok {
                    self.mark_have(index);
                } else if let Some(error) = disk_error {
                    // The data was good; fetching it again at once would only fail the same way.
                    tracing::warn!(piece = index, %error, "could not write a verified piece to disk; pausing requests");
                    self.disk_retry_at = Some(Instant::now() + DISK_RETRY);
                } else {
                    tracing::debug!(piece = index, "piece failed verification and will be fetched again");
                }
                self.publish();
            }
            Ev::Recorded => self.recording = false,
            Ev::Checked { pieces, good } => {
                for piece in pieces {
                    self.busy.remove(&piece);
                }
                for piece in good {
                    self.mark_have(piece);
                }
                self.publish();
                self.checked_file();
                let ids: Vec<u64> = self.peers.keys().copied().collect();
                for id in ids {
                    self.update_interest(id);
                    self.fill_requests(id);
                }
            }
        }
    }

    fn checked_file(&self) {
        let mut shared = self.ctx.shared.lock();
        shared.checking = shared.checking.saturating_sub(1);
    }

    fn mark_have(&mut self, index: u32) {
        if self.have.get(index as usize) {
            return;
        }
        self.have.set(index as usize, true);
        for peer in self.peers.values() {
            let _ = peer.tx.send(Msg::Have(index));
        }
    }

    fn release_requests(&mut self, peer_id: u64) {
        for piece in self.active.values_mut() {
            for slot in piece.requested.iter_mut() {
                if slot.is_some_and(|(owner, _)| owner == peer_id) {
                    *slot = None;
                }
            }
        }
        if let Some(meta) = &mut self.meta {
            for slot in meta.requested.iter_mut() {
                if slot.is_some_and(|(owner, _)| owner == peer_id) {
                    *slot = None;
                }
            }
        }
    }

    fn drop_peer(&mut self, id: u64) {
        if let Some(peer) = self.peers.get(&id) {
            peer.cancel.cancel();
        }
    }

    fn on_msg(&mut self, id: u64, msg: Msg) {
        let pieces = self.info.as_ref().map(|i| i.num_pieces()).unwrap_or(0);
        let Some(peer) = self.peers.get_mut(&id) else { return };
        match msg {
            Msg::KeepAlive | Msg::Other | Msg::Cancel { .. } => {}
            Msg::Choke => {
                peer.peer_choking = true;
                peer.inflight = 0;
                self.release_requests(id);
            }
            Msg::Unchoke => {
                peer.peer_choking = false;
                peer.last_data = Instant::now();
                self.fill_requests(id);
            }
            Msg::Interested => {
                peer.peer_interested = true;
                let unchoked = self.peers.values().filter(|p| !p.am_choking).count();
                if unchoked < MAX_UNCHOKED && let Some(peer) = self.peers.get_mut(&id) {
                    peer.am_choking = false;
                    let _ = peer.tx.send(Msg::Unchoke);
                }
            }
            Msg::NotInterested => {
                peer.peer_interested = false;
                if !peer.am_choking {
                    peer.am_choking = true;
                    let _ = peer.tx.send(Msg::Choke);
                }
            }
            Msg::Have(index) => {
                if self.info.is_none() {
                    if peer.early_haves.len() < 100_000 {
                        peer.early_haves.push(index);
                    }
                    return;
                }
                if index >= pieces {
                    return self.drop_peer(id);
                }
                if !peer.bits.get(index as usize) {
                    peer.bits.set(index as usize, true);
                    self.availability[index as usize] = self.availability[index as usize].saturating_add(1);
                }
                self.update_interest(id);
                self.fill_requests(id);
            }
            Msg::Bitfield(raw) => {
                if self.info.is_none() {
                    peer.raw_bits = Some(raw);
                    return;
                }
                for index in peer.bits.ones() {
                    self.availability[index] = self.availability[index].saturating_sub(1);
                }
                peer.bits = Bits::from_wire(&raw, pieces as usize);
                for index in peer.bits.ones() {
                    self.availability[index] = self.availability[index].saturating_add(1);
                }
                self.update_interest(id);
                self.fill_requests(id);
            }
            Msg::Request { index, begin, length } => {
                let (Some(info), Some(storage)) = (&self.info, &self.storage) else { return };
                let valid = index < pieces
                    && self.have.get(index as usize)
                    && length > 0
                    && length <= 128 * 1024
                    && begin.checked_add(length).is_some_and(|end| end <= info.piece_len(index));
                if peer.am_choking || !valid || peer.uploads.load(Ordering::Relaxed) >= MAX_QUEUED_UPLOADS {
                    return;
                }
                peer.uploads.fetch_add(1, Ordering::Relaxed);
                let uploads = peer.uploads.clone();
                let (storage, tx, offset) = (storage.clone(), peer.tx.clone(), index as u64 * info.piece_length + begin as u64);
                self.stats.bytes_written += length as u64;
                tokio::task::spawn_blocking(move || {
                    let mut data = vec![0u8; length as usize];
                    let queued = storage.read_at(offset, &mut data).is_ok() && tx.send(Msg::Piece { index, begin, data: data.into() }).is_ok();
                    if !queued {
                        let _ = uploads.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)));
                    }
                });
            }
            Msg::Piece { index, begin, data } => {
                peer.inflight = peer.inflight.saturating_sub(1);
                peer.last_data = Instant::now();
                self.stats.bytes_read += data.len() as u64;
                self.on_block(index, begin, data);
                self.fill_requests(id);
            }
            Msg::Extended { id: 0, payload } => {
                let Ok(hello) = bencode::decode(&payload) else { return };
                let ext = |name: &str| hello.get("m").and_then(|m| m.get(name)).and_then(|v| v.int()).filter(|v| (1..=255).contains(v)).map(|v| v as u8);
                peer.ext_metadata = ext("ut_metadata");
                peer.ext_pex = ext("ut_pex");
                peer.metadata_size =
                    hello.get("metadata_size").and_then(|v| v.int()).filter(|s| *s > 0 && *s as usize <= MAX_INFO_BYTES).map(|s| s as usize);
                self.request_metadata(id);
            }
            Msg::Extended { id: UT_METADATA, payload } => self.on_metadata_msg(id, payload),
            Msg::Extended { id: UT_PEX, payload } => {
                let Ok(pex) = bencode::decode(&payload) else { return };
                let added = pex.get("added").and_then(|v| v.bytes()).unwrap_or_default();
                let peers: Vec<SocketAddr> = added
                    .chunks_exact(6)
                    .take(100)
                    .map(|c| SocketAddr::from(([c[0], c[1], c[2], c[3]], u16::from_be_bytes([c[4], c[5]]))))
                    .filter(|a| a.port() != 0)
                    .collect();
                self.on_event(Ev::Peers(peers));
            }
            Msg::Extended { .. } => {}
        }
    }

    fn request_metadata(&mut self, id: u64) {
        if self.info.is_some() {
            return;
        }
        let Some(peer) = self.peers.get(&id) else { return };
        let (Some(ext), Some(size)) = (peer.ext_metadata, peer.metadata_size) else { return };
        let count = size.div_ceil(METADATA_PIECE);
        // A fetch started from one peer's size must not block everyone else once that peer is gone or lied.
        if let Some(current) = self.meta.as_ref().map(|meta| meta.data.len())
            && current != size
        {
            if self.peers.values().any(|other| other.metadata_size == Some(current)) {
                return;
            }
            self.meta = None;
        }
        let meta = self.meta.get_or_insert_with(|| MetaFetch { data: vec![0; size], got: vec![false; count], requested: vec![None; count] });
        let already = meta.requested.iter().filter(|slot| slot.is_some_and(|(owner, _)| owner == id)).count();
        if already >= 2 {
            return;
        }
        let now = Instant::now();
        let next = (0..count).find(|i| !meta.got[*i] && meta.requested[*i].is_none_or(|(_, at)| now - at > Duration::from_secs(8)));
        if let Some(piece) = next {
            meta.requested[piece] = Some((id, now));
            let mut request = Encoder::default();
            request.dict().str("msg_type").int(0).str("piece").int(piece as i64).end();
            let _ = peer.tx.send(Msg::Extended { id: ext, payload: request.0.into() });
        }
    }

    fn on_metadata_msg(&mut self, id: u64, payload: Bytes) {
        let Ok((header, used)) = bencode::decode_prefix(&payload) else { return };
        let (Some(kind), Some(piece)) = (header.get("msg_type").and_then(|v| v.int()), header.get("piece").and_then(|v| v.int())) else {
            return;
        };
        if !(0..=(MAX_INFO_BYTES / METADATA_PIECE) as i64).contains(&piece) {
            return;
        }
        let piece = piece as usize;
        match kind {
            0 => {
                let (Some(info), Some(peer)) = (&self.info, self.peers.get(&id)) else { return };
                let Some(ext) = peer.ext_metadata else { return };
                let start = piece * METADATA_PIECE;
                let mut reply = Encoder::default();
                if start >= info.raw.len() {
                    reply.dict().str("msg_type").int(2).str("piece").int(piece as i64).end();
                } else {
                    let end = (start + METADATA_PIECE).min(info.raw.len());
                    reply.dict().str("msg_type").int(1).str("piece").int(piece as i64).str("total_size").int(info.raw.len() as i64).end();
                    reply.raw(&info.raw[start..end]);
                }
                let _ = peer.tx.send(Msg::Extended { id: ext, payload: reply.0.into() });
            }
            1 => {
                let Some(meta) = &mut self.meta else { return };
                let data = &payload[used..];
                let start = piece * METADATA_PIECE;
                if piece >= meta.got.len() || start + data.len() > meta.data.len() || meta.got[piece] {
                    return;
                }
                let expected = (meta.data.len() - start).min(METADATA_PIECE);
                if data.len() != expected {
                    return;
                }
                meta.data[start..start + data.len()].copy_from_slice(data);
                meta.got[piece] = true;
                if meta.got.iter().all(|g| *g) {
                    let raw = std::mem::take(&mut meta.data);
                    self.meta = None;
                    if metainfo::info_hash(&raw) == self.ctx.info_hash
                        && let Ok(info) = metainfo::parse_info(&raw)
                    {
                        self.install_info(info);
                        self.publish();
                    }
                } else {
                    self.request_metadata(id);
                }
            }
            _ => {
                if let Some(meta) = &mut self.meta
                    && piece < meta.requested.len()
                {
                    meta.requested[piece] = None;
                }
            }
        }
    }

    fn update_interest(&mut self, id: u64) {
        let Some(peer) = self.peers.get_mut(&id) else { return };
        let interesting = peer.bits.ones().any(|i| self.wanted.get(i) && !self.have.get(i));
        if interesting != peer.am_interested {
            peer.am_interested = interesting;
            let _ = peer.tx.send(if interesting { Msg::Interested } else { Msg::NotInterested });
        }
    }

    fn on_block(&mut self, index: u32, begin: u32, data: Bytes) {
        let (Some(info), Some(storage)) = (self.info.clone(), self.storage.clone()) else { return };
        let Some(piece) = self.active.get_mut(&index) else { return };
        let block = (begin / BLOCK) as usize;
        let end = begin as usize + data.len();
        if begin % BLOCK != 0 || block >= piece.got.len() || end > piece.data.len() || piece.got[block] {
            return;
        }
        let expected = (piece.data.len() - begin as usize).min(BLOCK as usize);
        if data.len() != expected {
            return;
        }
        piece.data[begin as usize..end].copy_from_slice(&data);
        piece.got[block] = true;
        piece.requested[block] = None;
        piece.got_count += 1;
        if piece.got_count == piece.got.len() {
            let piece = self.active.remove(&index).unwrap();
            self.busy.insert(index);
            let events = self.events.clone();
            tokio::task::spawn_blocking(move || {
                let verified = <[u8; 20]>::from(Sha1::digest(&piece.data)) == info.pieces[index as usize];
                let disk_error = match verified {
                    true => storage.write_at(index as u64 * info.piece_length, &piece.data).err().map(|error| error.to_string()),
                    false => None,
                };
                let _ = events.blocking_send(Ev::Verified { index, ok: verified && disk_error.is_none(), disk_error });
            });
        }
    }

    fn fill_requests(&mut self, id: u64) {
        let Some(info) = self.info.clone() else { return };
        let Some(peer) = self.peers.get_mut(&id) else { return };
        if peer.peer_choking || !peer.am_interested {
            return;
        }
        let now = Instant::now();
        match self.disk_retry_at {
            Some(at) if now < at => return,
            _ => self.disk_retry_at = None,
        }
        let max_active = ((256u64 << 20) / info.piece_length).clamp(4, 512) as usize;
        // A streamed file is fetched in playing order: the pieces at the reading position and
        // the end of the file first, then the rest of the file from the reading position on.
        let streaming: Vec<u32> = match self.focus {
            Some(focus) => stream_order(&info, focus).filter(|p| !self.have.get(*p as usize) && peer.bits.get(*p as usize)).collect(),
            None => Vec::new(),
        };
        while peer.inflight < PIPELINE {
            let mut choice = None;
            let mut fresh = None;
            for (rank, index) in streaming.iter().enumerate() {
                if self.busy.contains(index) || self.have.get(*index as usize) {
                    continue;
                }
                let Some(piece) = self.active.get(index) else {
                    if self.active.len() < max_active + STREAM_URGENT {
                        fresh = Some(*index as usize);
                    }
                    break;
                };
                let free = (0..piece.got.len()).find(|b| !piece.got[*b] && piece.requested[*b].is_none());
                // What the player needs next must not wait for one slow peer.
                let slow = || {
                    (0..piece.got.len())
                        .find(|b| !piece.got[*b] && piece.requested[*b].is_some_and(|(owner, at)| owner != id && now - at > STREAM_URGENT_AFTER))
                };
                if let Some(block) = free.or_else(|| (rank < STREAM_URGENT).then(slow).flatten()) {
                    choice = Some((*index, block));
                    break;
                }
            }
            // Prefer finishing pieces that are already in progress.
            if choice.is_none() && fresh.is_none() {
                for (index, piece) in self.active.iter() {
                    if !peer.bits.get(*index as usize) {
                        continue;
                    }
                    if let Some(block) = (0..piece.got.len()).find(|b| !piece.got[*b] && piece.requested[*b].is_none()) {
                        choice = Some((*index, block));
                        break;
                    }
                }
            }
            if choice.is_none() && (fresh.is_some() || self.active.len() < max_active) {
                let pieces = info.num_pieces() as usize;
                let offset = rand::random_range(0..pieces);
                let mut best: Option<(usize, u16)> = fresh.map(|index| (index, 0));
                for step in 0..pieces {
                    if best.is_some_and(|(_, rarity)| rarity <= 1) {
                        break;
                    }
                    let index = (offset + step) % pieces;
                    if self.wanted.get(index)
                        && !self.have.get(index)
                        && peer.bits.get(index)
                        && !self.active.contains_key(&(index as u32))
                        && !self.busy.contains(&(index as u32))
                    {
                        let rarity = self.availability[index];
                        if best.is_none_or(|(_, current)| rarity < current) {
                            best = Some((index, rarity));
                        }
                    }
                }
                if let Some((index, _)) = best {
                    let len = info.piece_len(index as u32) as usize;
                    let blocks = len.div_ceil(BLOCK as usize);
                    self.active.insert(
                        index as u32,
                        Active { data: vec![0; len], got: vec![false; blocks], requested: vec![None; blocks], got_count: 0 },
                    );
                    choice = Some((index as u32, 0));
                }
            }
            if choice.is_none() && peer.inflight < 4 {
                // Endgame: every remaining block is requested somewhere, so ask this peer too.
                for (index, piece) in self.active.iter() {
                    if !peer.bits.get(*index as usize) {
                        continue;
                    }
                    let duplicate = (0..piece.got.len())
                        .find(|b| !piece.got[*b] && piece.requested[*b].is_some_and(|(owner, at)| owner != id && now - at > Duration::from_secs(3)));
                    if let Some(block) = duplicate {
                        choice = Some((*index, block));
                        break;
                    }
                }
            }
            let Some((index, block)) = choice else { break };
            let piece = self.active.get_mut(&index).unwrap();
            piece.requested[block] = Some((id, now));
            let begin = block as u32 * BLOCK;
            let length = (piece.data.len() as u32 - begin).min(BLOCK);
            peer.inflight += 1;
            if peer.tx.send(Msg::Request { index, begin, length }).is_err() {
                break;
            }
        }
    }

    fn connect_more(&mut self) {
        let wants_peers = self.info.is_none() || self.wanted.ones().any(|i| !self.have.get(i));
        if !wants_peers {
            return;
        }
        while self.peers.len() + self.connecting < self.ctx.max_peers && self.connecting < 24 {
            let Some(addr) = self.candidates.pop_front() else { break };
            self.start_peer(addr, None);
        }
    }

    fn on_tick(&mut self) {
        let now = Instant::now();
        let due: Vec<SocketAddr> = self.retries.iter().filter(|(at, _)| *at <= now).map(|(_, addr)| *addr).collect();
        self.retries.retain(|(at, _)| *at > now);
        self.candidates.extend(due);

        // Free blocks whose request went unanswered so another peer can take them.
        let mut expired: Vec<u64> = Vec::new();
        for piece in self.active.values_mut() {
            for slot in piece.requested.iter_mut() {
                if let Some((owner, at)) = *slot
                    && now - at > REQUEST_TIMEOUT
                {
                    expired.push(owner);
                    *slot = None;
                }
            }
        }
        for owner in expired {
            if let Some(peer) = self.peers.get_mut(&owner) {
                peer.inflight = peer.inflight.saturating_sub(1);
            }
        }
        let snubbed: Vec<u64> =
            self.peers.iter().filter(|(_, p)| p.inflight > 0 && now - p.last_data > SNUB_TIMEOUT).map(|(id, _)| *id).collect();
        for id in snubbed {
            self.drop_peer(id);
        }

        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            if self.info.is_none() {
                self.request_metadata(id);
            } else {
                self.update_interest(id);
                self.fill_requests(id);
            }
        }
        self.connect_more();

        let elapsed = now.duration_since(self.last_rate.0).as_secs_f64();
        if elapsed >= 1.0 {
            self.stats.down_rate = ((self.stats.bytes_read - self.last_rate.1) as f64 / elapsed) as u64;
            self.stats.up_rate = ((self.stats.bytes_written - self.last_rate.2) as f64 / elapsed) as u64;
            self.last_rate = (now, self.stats.bytes_read, self.stats.bytes_written);
        }
        self.publish();
        let whole = self.ctx.shared.lock().left == 0 && self.busy.is_empty();
        if whole || self.recorded.1.elapsed() >= RECORD_EVERY {
            self.record();
        }
    }

    fn publish(&mut self) {
        self.stats.active_peers = self.peers.len();
        self.stats.connected_seeders = self.peers.values().filter(|p| p.bits.all()).count();
        self.stats.known_peers = self.addrs.len();
        let left = match &self.info {
            Some(info) => self.wanted.ones().filter(|i| !self.have.get(*i)).map(|i| info.piece_len(i as u32) as u64).sum(),
            None => 0,
        };
        let mut shared = self.ctx.shared.lock();
        shared.stats = self.stats.clone();
        shared.left = left;
        if shared.have.count() != self.have.count() || shared.have.len() != self.have.len() {
            shared.have = self.have.clone();
            shared.progress.send_modify(|version| *version += 1);
        }
    }
}

/// Pieces of a streamed file in the order a player needs them.
fn stream_order(info: &Info, focus: Focus) -> impl Iterator<Item = u32> + use<> {
    let per_piece = info.piece_length.max(1);
    let window = (STREAM_WINDOW / per_piece).clamp(8, 512) as u32;
    let tail = (STREAM_TAIL.div_ceil(per_piece)).clamp(1, 16) as u32;
    let ahead_end = focus.head.saturating_add(window - 1).min(focus.last);
    let tail_start = focus.last.saturating_sub(tail - 1).max(focus.first);
    // The very next pieces come before the index at the end, so a seek does not stall on it.
    let urgent_end = focus.head.saturating_add(STREAM_URGENT as u32 - 1).min(ahead_end);
    (focus.head..=urgent_end)
        .chain((tail_start..=focus.last).filter(move |p| *p > urgent_end))
        .chain((urgent_end + 1..=ahead_end).filter(move |p| *p < tail_start))
        .chain((ahead_end + 1..=focus.last).filter(move |p| *p < tail_start))
        .chain(focus.first..focus.head)
}

/// Verified bytes of a file that can be read without a gap, starting at `offset` inside it.
pub(crate) fn available_from(shared: &Shared, file: usize, offset: u64) -> u64 {
    let Some(info) = &shared.info else { return 0 };
    let Some(entry) = info.files.get(file).filter(|f| !f.padding) else { return 0 };
    if offset >= entry.length {
        return 0;
    }
    let (start, end) = (entry.offset + offset, entry.offset + entry.length);
    let mut piece = (start / info.piece_length) as u32;
    let mut reached = start;
    while reached < end && shared.have.get(piece as usize) {
        reached = (piece as u64 * info.piece_length + info.piece_len(piece) as u64).min(end);
        piece += 1;
    }
    reached - start
}

pub(crate) fn file_statuses(shared: &Shared) -> Vec<FileStatus> {
    let Some(info) = &shared.info else { return Vec::new() };
    info.files
        .iter()
        .enumerate()
        .filter(|(_, file)| !file.padding)
        .map(|(index, file)| {
            let mut completed = 0u64;
            if let Some((first, last)) = info.file_pieces(file) {
                for piece in first..=last {
                    if shared.have.get(piece as usize) {
                        let start = (piece as u64 * info.piece_length).max(file.offset);
                        let end = (piece as u64 * info.piece_length + info.piece_len(piece) as u64).min(file.offset + file.length);
                        completed += end - start;
                    }
                }
            }
            FileStatus {
                index,
                path: file.path.clone(),
                length: file.length,
                bytes_completed: completed,
                wanted: shared.wanted_files.get(index).copied().unwrap_or(false),
            }
        })
        .collect()
}
