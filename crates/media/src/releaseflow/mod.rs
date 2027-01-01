//! Connects the configured indexers to identity checks, release parsing and
//! deterministic quality scoring. It performs no downloading.
//!
//! Indexer searches are acquisition traffic: every request is sent through
//! a [`vpnnet::HttpClient`] built from the network the [`VpnGate`] hands
//! out for that one search. While the gate is closed nothing is sent.

mod policy;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use releasekit::{
    indexers::{self, Indexer, builtin::BuiltinId, torznab},
    releases, scoring,
};
use vpnnet::{HttpClient, SharedNet};

use self::policy::*;
use crate::{
    app::{
        BuiltinIndexer, INDEXER_TYPE_BUILTIN, INDEXER_TYPE_TORZNAB, IndexerConfiguration, IndexerSearchStatus, ReleaseCandidate, ReleaseSearchQuery,
        ReleaseSearchResult, ReleaseSearcher, autopick::fallback_level, redact_secret,
    },
    error::{AppError, AppResult},
    ports::VpnGate,
};

pub const DEFAULT_SEARCH_TIMEOUT: Duration = Duration::from_secs(12);
pub const DEFAULT_FAST_RESULT_GRACE: Duration = Duration::from_millis(1500);

pub struct ReleaseFlow {
    gate: Arc<dyn VpnGate>,
    search_timeout: Duration,
    fast_result_grace: Duration,
    /// Replaces the provider of a configuration id (tests, embedding).
    overrides: HashMap<String, Arc<dyn Indexer>>,
}

impl ReleaseFlow {
    pub fn new(gate: Arc<dyn VpnGate>) -> Self {
        Self { gate, search_timeout: DEFAULT_SEARCH_TIMEOUT, fast_result_grace: DEFAULT_FAST_RESULT_GRACE, overrides: HashMap::new() }
    }

    /// Bounds how long a search waits when no indexer has produced usable
    /// results. Zero keeps the default.
    pub fn with_search_timeout(mut self, timeout: Duration) -> Self {
        if !timeout.is_zero() {
            self.search_timeout = timeout;
        }
        self
    }

    /// How briefly a search waits for stragglers after the first indexer
    /// produced usable releases.
    pub fn with_fast_result_grace(mut self, grace: Duration) -> Self {
        self.fast_result_grace = grace;
        self
    }

    /// Uses `indexer` for the configuration with this id instead of
    /// building a client from its settings. The gate is still required to
    /// be open for searches.
    pub fn with_indexer(mut self, configuration_id: &str, indexer: Arc<dyn Indexer>) -> Self {
        self.overrides.insert(configuration_id.to_string(), indexer);
        self
    }

    fn net(&self) -> AppResult<SharedNet> {
        self.gate.net().ok_or_else(|| {
            let reason = self.gate.closed_reason();
            AppError::VpnClosed(if reason.trim().is_empty() { "VPN is not connected; indexer searches are paused".to_string() } else { reason })
        })
    }

    /// Builds the provider for a configuration on top of `http`.
    fn build(&self, configuration: &IndexerConfiguration, http: &HttpClient) -> Result<Arc<dyn Indexer>, String> {
        if let Some(indexer) = self.overrides.get(&configuration.id) {
            return Ok(indexer.clone());
        }
        match configuration.indexer_type.as_str() {
            INDEXER_TYPE_TORZNAB => {
                let api_key = Some(configuration.api_key.clone()).filter(|key| !key.trim().is_empty());
                torznab::Client::new(http.clone(), configuration.name.clone(), &configuration.base_url, api_key)
                    .map(|client| Arc::new(client) as Arc<dyn Indexer>)
                    .map_err(|error| error.to_string())
            }
            INDEXER_TYPE_BUILTIN => match configuration.builtin_id().and_then(BuiltinId::parse) {
                Some(id) => Ok(id.build(http.clone(), None)),
                None => Err(format!("unknown built-in indexer {:?}", configuration.id)),
            },
            other => Err(format!("unsupported indexer type {other:?}")),
        }
    }
}

/// A network that reaches nothing. It lets a provider be constructed for
/// validation while the VPN gate is closed.
struct NoNet;

#[async_trait]
impl vpnnet::Net for NoNet {
    async fn tcp_connect(&self, _: std::net::SocketAddr) -> std::io::Result<vpnnet::TcpConn> {
        Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "validation only"))
    }
    async fn udp_bind(&self) -> std::io::Result<Box<dyn vpnnet::UdpConn>> {
        Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "validation only"))
    }
    fn dns_servers(&self) -> Vec<std::net::SocketAddr> {
        Vec::new()
    }
    fn is_up(&self) -> bool {
        false
    }
}

struct Response {
    configuration: IndexerConfiguration,
    outcome: Result<Vec<indexers::Release>, String>,
}

#[async_trait]
impl ReleaseSearcher for ReleaseFlow {
    fn builtin_indexers(&self) -> Vec<BuiltinIndexer> {
        BuiltinId::ALL.into_iter().map(|id| BuiltinIndexer { id: id.as_str().to_string(), display_name: id.display_name().to_string() }).collect()
    }

    fn validate_indexer(&self, configuration: &IndexerConfiguration) -> AppResult<()> {
        let http = HttpClient::new(Arc::new(NoNet));
        self.build(configuration, &http).map(|_| ()).map_err(AppError::Invalid)
    }

    fn ensure_available(&self) -> AppResult<()> {
        self.net().map(|_| ())
    }

    async fn test_indexer(&self, configuration: &IndexerConfiguration) -> AppResult<()> {
        self.validate_indexer(configuration)?;
        let http = HttpClient::new(self.net()?).with_timeout(self.search_timeout);
        let indexer = self.build(configuration, &http).map_err(AppError::Invalid)?;
        match tokio::time::timeout(self.search_timeout, indexer.test()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(AppError::Invalid(error.to_string())),
            Err(_) => Err(AppError::Invalid(format!("indexer test timed out after {}", human(self.search_timeout)))),
        }
    }

    async fn search(&self, configurations: &[IndexerConfiguration], query: &ReleaseSearchQuery) -> AppResult<ReleaseSearchResult> {
        if configurations.is_empty() {
            return Err(AppError::NotConfigured);
        }
        let indexer_query = provider_query(query)?;
        // One network handle for the whole search; it is not kept afterwards.
        let http = HttpClient::new(self.net()?).with_timeout(self.search_timeout);

        let profile = profile(&query.request.quality_profile);

        let mut tasks = tokio::task::JoinSet::new();
        let mut pending: HashMap<tokio::task::Id, IndexerConfiguration> = HashMap::new();
        for configuration in configurations {
            let indexer = self.build(configuration, &http);
            let indexer_query = indexer_query.clone();
            let handle = tasks.spawn(async move {
                match indexer {
                    Ok(indexer) => indexer.search(&indexer_query).await.map_err(|error| error.to_string()),
                    Err(error) => Err(error),
                }
            });
            pending.insert(handle.id(), configuration.clone());
        }

        let mut responses: Vec<Response> = Vec::with_capacity(configurations.len());
        let mut search_deadline = std::pin::pin!(tokio::time::sleep(self.search_timeout));
        let mut fast_deadline: Option<Pin<Box<tokio::time::Sleep>>> = None;
        while !pending.is_empty() {
            let fast_wait: Pin<Box<dyn Future<Output = ()> + Send>> = match fast_deadline.as_mut() {
                Some(deadline) => Box::pin(deadline),
                None => Box::pin(std::future::pending()),
            };
            let abandoned = tokio::select! {
                joined = tasks.join_next_with_id() => {
                    let (id, outcome) = match joined {
                        Some(Ok((id, outcome))) => (id, outcome),
                        Some(Err(error)) => (error.id(), Err("indexer search stopped unexpectedly".to_string())),
                        None => break,
                    };
                    if let Some(configuration) = pending.remove(&id) {
                        // Only a release that fits in the requested quality lets the search stop
                        // waiting for slower sources. Unrelated rows and fallbacks do not, as a
                        // slower source may have the real thing.
                        let useful = outcome.as_ref().is_ok_and(|releases| {
                            releases.iter().any(|release| {
                                let item = candidate(&configuration, release.clone(), query, &profile);
                                item.decision.accepted && fallback_level(&item) == 0
                            })
                        });
                        responses.push(Response { configuration, outcome });
                        if useful && !pending.is_empty() && fast_deadline.is_none() {
                            fast_deadline = Some(Box::pin(tokio::time::sleep(self.fast_result_grace)));
                        }
                    }
                    None
                }
                _ = fast_wait => Some("was slower than the other sources and was left out".to_string()),
                _ = &mut search_deadline => Some(format!("search timed out after {}", human(self.search_timeout))),
            };
            if let Some(reason) = abandoned {
                // Dropping the tasks cancels their requests in flight.
                tasks.abort_all();
                responses.extend(pending.drain().map(|(_, configuration)| Response { configuration, outcome: Err(reason.clone()) }));
            }
        }
        drop(tasks);

        responses.sort_by(|left, right| {
            (left.configuration.name.to_lowercase(), &left.configuration.id).cmp(&(right.configuration.name.to_lowercase(), &right.configuration.id))
        });
        let mut result = ReleaseSearchResult::default();
        let mut seen = HashSet::new();
        for response in responses {
            let configuration = response.configuration;
            let mut status = IndexerSearchStatus { indexer_id: configuration.id.clone(), indexer_name: configuration.name.clone(), result_count: 0, error: String::new() };
            let found = match response.outcome {
                Ok(found) => found,
                Err(error) => {
                    status.error = redact_secret(&error, &configuration.api_key);
                    result.indexers.push(status);
                    continue;
                }
            };
            status.result_count = i32::try_from(found.len()).unwrap_or(i32::MAX);
            result.indexers.push(status);
            for provider_release in found {
                if !seen.insert(candidate_key(&configuration.id, &provider_release)) {
                    continue;
                }
                result.items.push(candidate(&configuration, provider_release, query, &profile));
            }
        }
        result.items.sort_by(|a, b| {
            b.decision
                .accepted
                .cmp(&a.decision.accepted)
                .then(b.decision.score.cmp(&a.decision.score))
                .then(b.seeders.cmp(&a.seeders))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then_with(|| a.indexer_name.to_lowercase().cmp(&b.indexer_name.to_lowercase()))
                .then_with(|| a.indexer_id.cmp(&b.indexer_id))
                .then_with(|| a.provider_id.cmp(&b.provider_id))
        });
        Ok(result)
    }
}

fn candidate(configuration: &IndexerConfiguration, release: indexers::Release, query: &ReleaseSearchQuery, profile: &scoring::Profile) -> ReleaseCandidate {
    let parsed = releases::parse(&release.title);
    let mut decision = release_decision(scoring::evaluate(profile, &parsed));
    apply_identity(&mut decision, query, &parsed);
    apply_resolution_fallback(&mut decision, &query.request.quality_profile, &parsed);
    apply_swarm_score(&mut decision, release.seeders);
    ReleaseCandidate {
        indexer_id: configuration.id.clone(),
        indexer_name: configuration.name.clone(),
        provider_id: release.id,
        guid: release.guid,
        title: release.title,
        info_hash: release.info_hash,
        size: release.size,
        seeders: release.seeders,
        peers: release.peers,
        published_at: release.published_at.and_then(|published| DateTime::<Utc>::from_timestamp(published.unix_timestamp(), published.nanosecond())),
        parsed: parsed_release(parsed),
        decision,
        link: release.link,
        download_url: release.download_url,
        ..ReleaseCandidate::default()
    }
}

/// `400ms`, `12s`, `1m30s`: the way Go prints a duration.
fn human(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1_000 {
        return format!("{millis}ms");
    }
    let seconds = duration.as_secs_f64();
    if seconds < 60.0 {
        let text = format!("{seconds:.3}");
        return format!("{}s", text.trim_end_matches('0').trim_end_matches('.'));
    }
    let whole = duration.as_secs();
    format!("{}m{}s", whole / 60, whole % 60)
}
