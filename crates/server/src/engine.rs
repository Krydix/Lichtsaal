//! Adapts the tunnel-only BitTorrent engine to the media core's runtime traits.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use media::downloads::runtime::{RuntimeFactory, RuntimeFile, RuntimeStats, RuntimeTorrent, TorrentRuntime};
use parking_lot::Mutex;
use torrent::{Options, Session, Torrent};

pub struct EngineFactory;

#[async_trait]
impl RuntimeFactory for EngineFactory {
    async fn create(&self, net: vpnnet::SharedNet, data_dir: PathBuf) -> anyhow::Result<Arc<dyn TorrentRuntime>> {
        Ok(Arc::new(Engine { session: Session::new(net, data_dir, Options::default()), torrents: Arc::default() }))
    }
}

type Registry = Arc<Mutex<HashMap<String, Arc<Handle>>>>;

struct Engine {
    session: Session,
    torrents: Registry,
}

impl Engine {
    fn track(&self, torrent: Torrent) -> Arc<dyn RuntimeTorrent> {
        let mut torrents = self.torrents.lock();
        let hash = torrent.info_hash();
        if let Some(existing) = torrents.get(&hash) {
            // The engine just started a second copy; keep the one already running.
            torrent.stop();
            return existing.clone();
        }
        let handle = Arc::new(Handle(torrent, self.torrents.clone()));
        torrents.insert(hash, handle.clone());
        handle
    }
}

#[async_trait]
impl TorrentRuntime for Engine {
    async fn add_magnet(&self, magnet: &str) -> anyhow::Result<Arc<dyn RuntimeTorrent>> {
        let hash = torrent::metainfo::hex(&torrent::metainfo::parse_magnet(magnet)?.info_hash);
        if let Some(existing) = self.torrents.lock().get(&hash) {
            return Ok(existing.clone());
        }
        Ok(self.track(self.session.add_magnet(magnet)?))
    }

    async fn add_metainfo(&self, metainfo: &[u8]) -> anyhow::Result<Arc<dyn RuntimeTorrent>> {
        let hash = torrent::metainfo::hex(&torrent::metainfo::parse_torrent(metainfo)?.info_hash);
        if let Some(existing) = self.torrents.lock().get(&hash) {
            return Ok(existing.clone());
        }
        Ok(self.track(self.session.add_metainfo(metainfo)?))
    }

    async fn close(&self) {
        self.session.close();
        self.torrents.lock().clear();
        // Let the cancelled peer tasks drop their sockets before reporting closed.
        tokio::task::yield_now().await;
    }
}

struct Handle(Torrent, Registry);

#[async_trait]
impl RuntimeTorrent for Handle {
    fn ready(&self) -> bool {
        self.0.ready()
    }

    fn info_hash(&self) -> String {
        self.0.info_hash()
    }

    fn name(&self) -> String {
        if self.0.ready() { self.0.name() } else { String::new() }
    }

    fn metainfo(&self) -> anyhow::Result<Vec<u8>> {
        self.0.metainfo().ok_or_else(|| anyhow::anyhow!("torrent metadata is not known yet"))
    }

    fn checking(&self) -> bool {
        self.0.checking()
    }

    fn files(&self) -> Vec<RuntimeFile> {
        self.0
            .files()
            .into_iter()
            .map(|file| RuntimeFile {
                index: file.index,
                path: file.path,
                length: file.length as i64,
                bytes_completed: file.bytes_completed as i64,
            })
            .collect()
    }

    fn stats(&self) -> RuntimeStats {
        let stats = self.0.stats();
        RuntimeStats {
            bytes_read: stats.bytes_read as i64,
            bytes_written: stats.bytes_written as i64,
            active_peers: stats.active_peers as i32,
            connected_seeders: stats.connected_seeders as i32,
        }
    }

    async fn start_download(&self, file_indices: &[usize]) -> anyhow::Result<()> {
        anyhow::ensure!(self.0.ready(), "torrent metadata is not known yet");
        for index in file_indices {
            self.0.download_file(*index);
        }
        Ok(())
    }

    fn stream_from(&self, file_index: usize, offset: u64) {
        self.0.stream_from(file_index, offset);
    }

    fn stop_streaming(&self) {
        self.0.stop_streaming();
    }

    fn available_from(&self, file_index: usize, offset: u64) -> u64 {
        self.0.available_from(file_index, offset)
    }

    async fn read_file(&self, file_index: usize, offset: u64, max_len: usize) -> anyhow::Result<Vec<u8>> {
        self.0.read_file(file_index, offset, max_len).await
    }

    async fn drop_torrent(&self) {
        self.0.stop();
        self.1.lock().remove(&self.0.info_hash());
    }
}
