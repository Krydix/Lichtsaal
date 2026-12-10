//! Application core: domain types, the request state machine and the service
//! operations every adapter (HTTP, job runner, supervisors) goes through.

mod ports;
mod service;
mod service_downloads;
mod service_imports;
pub use service_imports::PreparedImport;
pub(crate) use service_releases::redact_secret;
mod service_releases;
#[cfg(test)]
mod tests;
mod types;

pub use ports::{Catalog, ReleaseSearcher};
pub use service::{Clock, Service, new_id, system_clock};
pub use types::*;
