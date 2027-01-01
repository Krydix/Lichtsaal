//! Application core: domain types, the request state machine and the service
//! operations every adapter (HTTP, job runner, supervisors) goes through.

pub mod autopick;
mod monitor;
pub use monitor::{MonitorCommand, ReleaseMonitor};
mod ports;
mod service;
mod service_downloads;
mod service_imports;
pub use service_imports::PreparedImport;
pub(crate) use service_releases::redact_secret;
pub use service_releases::{best_release, ranked_release};
mod service_releases;
#[cfg(test)]
mod tests;
mod types;

pub use ports::{Catalog, ReleaseSearcher};
pub use service::{Clock, Service, new_id, system_clock};
pub use types::*;
