//! Inbound ports of the application service.

use async_trait::async_trait;

use super::types::*;
use crate::error::AppResult;

/// Catalog metadata (ordinary browsing, not acquisition).
#[async_trait]
pub trait Catalog: Send + Sync {
    async fn search(&self, query: &str, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>>;
    async fn discover(&self, media_type: MediaType, limit: usize) -> AppResult<Vec<CatalogResult>>;
    async fn details(&self, media_type: MediaType, id: &str) -> AppResult<CatalogDetails>;
    async fn season(&self, id: &str, season: i32) -> AppResult<CatalogSeasonDetails>;
}

/// Release discovery across the configured indexers. Implementations reach
/// the network only through the VPN gate.
#[async_trait]
pub trait ReleaseSearcher: Send + Sync {
    /// Keyless providers shipped with the application. They are seeded as
    /// enabled indexer configurations on first start.
    fn builtin_indexers(&self) -> Vec<BuiltinIndexer> {
        Vec::new()
    }
    /// Checks a configuration without any network access.
    fn validate_indexer(&self, configuration: &IndexerConfiguration) -> AppResult<()>;
    /// Fails with [`crate::error::AppError::VpnClosed`] while searches cannot
    /// run; checked before a request is moved to `searching`.
    fn ensure_available(&self) -> AppResult<()> {
        Ok(())
    }
    async fn test_indexer(&self, configuration: &IndexerConfiguration) -> AppResult<()>;
    /// Returns candidates without ids; the service assigns ids and persists.
    async fn search(
        &self,
        configurations: &[IndexerConfiguration],
        query: &ReleaseSearchQuery,
    ) -> AppResult<ReleaseSearchResult>;
}
