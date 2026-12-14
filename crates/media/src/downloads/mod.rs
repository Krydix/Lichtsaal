//! Torrent downloads: a supervisor that owns one engine per VPN session,
//! chooses the files a request needs, mirrors progress into the store and
//! tears everything down the moment the VPN gate closes.

mod acquisition;
mod metainfo;
pub mod readiness;
pub mod runtime;
mod selection;
mod supervisor;
mod update;
pub mod watch;

#[cfg(test)]
mod tests;

pub use acquisition::{AcquisitionHandler, AutoSelectHandler};
pub use runtime::{RuntimeFactory, RuntimeFile, RuntimeStats, RuntimeTorrent, TorrentRuntime};
pub use supervisor::{DownloadsConfig, Supervisor};
pub use watch::{WatchPhase, WatchStatus, Watcher};

/// Persisted on a download (and mirrored to its request) when the gate
/// closes underneath a running torrent.
pub const PAUSED_VPN_REASON: &str = "VPN gate closed; torrent networking stopped";
