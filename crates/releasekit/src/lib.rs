//! Finding and ranking releases.
//!
//! * [`releases`] parses scene-style release names into normalized facts.
//! * [`scoring`] applies an explainable quality profile to a parsed release.
//! * [`indexers`] searches release providers. Every byte of indexer traffic
//!   goes through a [`vpnnet::HttpClient`]; this crate never opens a socket
//!   of its own.

pub mod indexers;
pub mod releases;
pub mod scoring;

#[cfg(test)]
pub(crate) mod testutil;
