//! Domain types. JSON field names match the Go backend's JSON tags and the
//! OpenAPI contract in `contracts/media-api.openapi.yaml`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::error::{AppError, AppResult};

/// Catalog source of TMDB-backed references; ids are decimal TMDB ids.
pub const SOURCE_TMDB: &str = "tmdb";
/// Catalog source of Cinemeta-backed references; ids are IMDb `tt…` ids.
pub const SOURCE_IMDB: &str = "imdb";

/// Value of `Download.engine`. The Go backend reported `anacrolix`.
pub const DOWNLOAD_ENGINE: &str = "torrent";

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    Movie,
    Tv,
}

impl MediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Tv => "tv",
        }
    }

    pub fn parse(value: &str) -> AppResult<Self> {
        match value {
            "movie" => Ok(Self::Movie),
            "tv" => Ok(Self::Tv),
            other => Err(AppError::Invalid(format!("unsupported media type {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaRef {
    pub source: String,
    #[serde(rename = "type")]
    pub media_type: MediaType,
    pub id: String,
}

impl MediaRef {
    pub fn new(source: &str, media_type: MediaType, id: &str) -> Self {
        Self { source: source.to_string(), media_type, id: id.to_string() }
    }

    pub fn validate(&self) -> AppResult<()> {
        if self.source.trim().is_empty() || self.id.trim().is_empty() {
            return Err(AppError::invalid("media source and id are required"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopeKind {
    Movie,
    Show,
    Season,
    Episode,
}

impl ScopeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Show => "show",
            Self::Season => "season",
            Self::Episode => "episode",
        }
    }

    pub fn parse(value: &str) -> AppResult<Self> {
        match value {
            "movie" => Ok(Self::Movie),
            "show" => Ok(Self::Show),
            "season" => Ok(Self::Season),
            "episode" => Ok(Self::Episode),
            other => Err(AppError::Invalid(format!("unsupported request scope {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestScope {
    pub kind: ScopeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
}

impl RequestScope {
    pub fn movie() -> Self {
        Self { kind: ScopeKind::Movie, season: None, episode: None }
    }

    pub fn season(season: i32) -> Self {
        Self { kind: ScopeKind::Season, season: Some(season), episode: None }
    }

    pub fn episode(season: i32, episode: i32) -> Self {
        Self { kind: ScopeKind::Episode, season: Some(season), episode: Some(episode) }
    }

    pub fn validate(&self, media_type: MediaType) -> AppResult<()> {
        match self.kind {
            ScopeKind::Movie => {
                if media_type != MediaType::Movie {
                    return Err(AppError::invalid("movie scope requires movie media"));
                }
            }
            ScopeKind::Show => {
                return Err(AppError::invalid("full-show requests are not supported yet; request a season or episode"));
            }
            ScopeKind::Season => {
                if media_type != MediaType::Tv || self.season.is_none_or(|season| season < 0) {
                    return Err(AppError::invalid("season scope requires TV media and a non-negative season"));
                }
            }
            ScopeKind::Episode => {
                if media_type != MediaType::Tv
                    || self.season.is_none_or(|season| season < 0)
                    || self.episode.is_none_or(|episode| episode < 1)
                {
                    return Err(AppError::invalid(
                        "episode scope requires TV media, a non-negative season, and a positive episode",
                    ));
                }
            }
        }
        Ok(())
    }
}

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(value: &str) -> $crate::error::AppResult<Self> {
                match value {
                    $($text => Ok(Self::$variant),)+
                    other => Err($crate::error::AppError::Invalid(format!(
                        concat!("unknown ", stringify!($name), " {:?}"), other
                    ))),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(
    /// The request state machine. See [`RequestStatus::can_transition_to`].
    RequestStatus {
        Requested => "requested",
        Searching => "searching",
        ReleaseSelected => "release_selected",
        AwaitingVpn => "awaiting_vpn",
        FetchingMetadata => "fetching_metadata",
        Downloading => "downloading",
        Verifying => "verifying",
        Importing => "importing",
        KodiScanning => "kodi_scanning",
        Seeding => "seeding",
        Available => "available",
        Failed => "failed",
        Cancelled => "cancelled",
    }
);

/// Where a failed request picks up its work again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryFrom {
    Search,
    Import,
    LibraryScan,
}

impl RequestStatus {
    pub const ACTIVE: &'static [RequestStatus] = &[
        Self::Requested,
        Self::Searching,
        Self::ReleaseSelected,
        Self::AwaitingVpn,
        Self::FetchingMetadata,
        Self::Downloading,
        Self::Verifying,
        Self::Importing,
        Self::KodiScanning,
        Self::Seeding,
    ];

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Available | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        Self::ACTIVE.contains(&self)
    }

    pub fn can_transition_to(self, next: RequestStatus) -> bool {
        use RequestStatus::*;
        if self == next {
            return true;
        }
        let allowed: &[RequestStatus] = match self {
            Requested => &[Searching, Cancelled, Failed],
            Searching => &[ReleaseSelected, Cancelled, Failed],
            ReleaseSelected => &[AwaitingVpn, Cancelled, Failed],
            AwaitingVpn => &[FetchingMetadata, Downloading, Cancelled, Failed],
            FetchingMetadata => &[Downloading, AwaitingVpn, Cancelled, Failed],
            Downloading => &[Verifying, AwaitingVpn, Cancelled, Failed],
            Verifying => &[Importing, Cancelled, Failed],
            Importing => &[KodiScanning, Cancelled, Failed],
            KodiScanning => &[Seeding, Available, Failed],
            Seeding => &[Available, Failed],
            Available | Failed | Cancelled => &[],
        };
        allowed.contains(&next)
    }
}

/// External identifiers keyed by lower-case namespace (`imdb`, `tmdb`).
pub type ExternalIds = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaRequest {
    pub id: String,
    pub media: MediaRef,
    /// Every external id known for the media (`imdb` and/or `tmdb`). Always
    /// contains the catalog reference itself; indexer queries and library
    /// folder names are derived from it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external_ids: ExternalIds,
    pub title: String,
    pub scope: RequestScope,
    pub quality_profile: String,
    pub status: RequestStatus,
    pub requested_by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub selected_release_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl MediaRequest {
    pub fn tmdb_id(&self) -> Option<&str> {
        self.external_ids.get(SOURCE_TMDB).map(String::as_str).filter(|id| !id.is_empty())
    }

    pub fn imdb_id(&self) -> Option<&str> {
        self.external_ids.get(SOURCE_IMDB).map(String::as_str).filter(|id| !id.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateRequestCommand {
    pub media: MediaRef,
    #[serde(default)]
    pub title: String,
    pub scope: RequestScope,
    #[serde(default)]
    pub quality_profile: String,
    #[serde(default)]
    pub requested_by: String,
    /// Optional extra ids the client already knows (for example the TMDB id
    /// of an IMDb-sourced catalog item).
    #[serde(default, deserialize_with = "null_as_default")]
    pub external_ids: ExternalIds,
    /// Find and download the best release without anyone choosing one.
    /// Left out, the release picker setting decides.
    #[serde(default)]
    pub auto_download: Option<bool>,
    #[serde(skip)]
    pub idempotency_key: String,
    #[serde(skip)]
    pub correlation_id: String,
}

impl CreateRequestCommand {
    pub fn validate(&self) -> AppResult<()> {
        self.media.validate()?;
        self.scope.validate(self.media.media_type)?;
        if self.title.trim().is_empty() {
            return Err(AppError::invalid("title is required"));
        }
        if self.quality_profile.trim().is_empty() {
            return Err(AppError::invalid("quality profile is required"));
        }
        if self.requested_by.trim().is_empty() {
            return Err(AppError::invalid("requestedBy is required"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogResult {
    pub media: MediaRef,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub year: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default)]
    pub in_library: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request_id: String,
}

impl Default for MediaRef {
    fn default() -> Self {
        Self { source: String::new(), media_type: MediaType::Movie, id: String::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSeason {
    pub number: i32,
    pub name: String,
    pub episode_count: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub air_date: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default)]
    pub in_library: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogDetails {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub original_language: String,
    pub media: MediaRef,
    /// External ids the catalog knows for this item (`imdb`, `tmdb`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external_ids: ExternalIds,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub year: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backdrop_url: String,
    #[serde(default)]
    pub in_library: bool,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_date: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub runtime_minutes: i32,
    #[serde(default)]
    pub seasons: Vec<CatalogSeason>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEpisode {
    pub number: i32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub air_date: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub still_url: String,
    #[serde(default)]
    pub in_library: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSeasonDetails {
    pub media: MediaRef,
    pub number: i32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default)]
    pub episodes: Vec<CatalogEpisode>,
}

pub const INDEXER_TYPE_TORZNAB: &str = "torznab";
/// A keyless provider shipped with the application. Its configuration `id`
/// is `builtin-<provider id>`; it can be enabled or disabled, not edited.
pub const INDEXER_TYPE_BUILTIN: &str = "builtin";
pub const BUILTIN_INDEXER_ID_PREFIX: &str = "builtin-";

/// The redacted application representation of one release provider. `api_key`
/// is available to outbound adapters and persistence, but is deliberately
/// excluded from every JSON response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexerConfiguration {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub indexer_type: String,
    pub base_url: String,
    #[serde(skip)]
    pub api_key: String,
    pub has_api_key: bool,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl IndexerConfiguration {
    pub fn is_builtin(&self) -> bool {
        self.indexer_type == INDEXER_TYPE_BUILTIN
    }

    /// The provider id of a built-in indexer (`apibay`, `yts`, …).
    pub fn builtin_id(&self) -> Option<&str> {
        if self.is_builtin() { self.id.strip_prefix(BUILTIN_INDEXER_ID_PREFIX) } else { None }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveIndexerCommand {
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "type")]
    pub indexer_type: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub enabled: bool,
}

impl SaveIndexerCommand {
    pub fn validate(&self) -> AppResult<()> {
        if self.name.trim().is_empty() {
            return Err(AppError::invalid("indexer name is required"));
        }
        if self.indexer_type.trim() != INDEXER_TYPE_TORZNAB {
            return Err(AppError::Invalid(format!("unsupported indexer type {:?}", self.indexer_type)));
        }
        if self.base_url.trim().is_empty() {
            return Err(AppError::invalid("indexer baseUrl is required"));
        }
        Ok(())
    }
}

/// A built-in provider known to the release searcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinIndexer {
    /// Stable provider id, e.g. `apibay`.
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexerHealth {
    pub id: String,
    pub healthy: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ReleaseSearchQuery {
    pub request: MediaRequest,
    pub year: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexerSearchStatus {
    pub indexer_id: String,
    pub indexer_name: String,
    pub result_count: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Policy-free facts parsed from a release name. The JSON keys are the Go
/// struct's exported field names, which is how the Go API serialized it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ParsedRelease {
    pub raw: String,
    pub title: String,
    /// `unknown`, `movie`, `episode` or `season-pack`.
    pub kind: String,
    pub year: i32,
    pub season: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub episodes: Vec<i32>,
    pub absolute_episode: i32,
    pub resolution: String,
    pub source: String,
    pub video_codec: String,
    #[serde(deserialize_with = "null_as_default")]
    pub dynamic_range: Vec<String>,
    pub audio_codec: String,
    pub audio_channels: String,
    #[serde(deserialize_with = "null_as_default")]
    pub languages: Vec<String>,
    pub release_group: String,
    pub proper: bool,
    pub repack: bool,
}

pub const RELEASE_KIND_UNKNOWN: &str = "unknown";
pub const RELEASE_KIND_MOVIE: &str = "movie";
pub const RELEASE_KIND_EPISODE: &str = "episode";
pub const RELEASE_KIND_SEASON_PACK: &str = "season-pack";

pub const REASON_SCORE: &str = "score";
pub const REASON_REJECTION: &str = "rejection";
/// Reason codes of releases that are only taken when none has the requested quality.
pub const REASON_LOWER_RESOLUTION: &str = "lower_resolution";
pub const REASON_UNKNOWN_RESOLUTION: &str = "unknown_resolution";
pub const REASON_INFORMATION: &str = "information";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DecisionReason {
    pub code: String,
    /// `score`, `rejection` or `information`.
    pub kind: String,
    pub field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
    pub points: i32,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseDecision {
    pub accepted: bool,
    pub score: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub reasons: Vec<DecisionReason>,
}

/// A release candidate exposes the decision trace but never the provider's
/// download URL. That URL remains server-side until an explicit candidate is
/// selected by a later download command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub id: String,
    pub search_id: String,
    pub request_id: String,
    pub indexer_id: String,
    pub indexer_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guid: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub info_hash: String,
    pub size: i64,
    pub seeders: i32,
    pub peers: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    pub parsed: ParsedRelease,
    pub decision: ReleaseDecision,
    pub created_at: DateTime<Utc>,

    #[serde(skip)]
    pub link: String,
    #[serde(skip)]
    pub download_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseSearchResult {
    pub id: String,
    pub request_id: String,
    pub items: Vec<ReleaseCandidate>,
    pub indexers: Vec<IndexerSearchStatus>,
    pub created_at: DateTime<Utc>,
}

string_enum!(JobStatus {
    Pending => "pending",
    Running => "running",
    Waiting => "waiting",
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
});

pub const JOB_TYPE_ACQUIRE_RELEASE: &str = "acquire_release";
/// Searches for releases of a request and starts the best one by itself.
pub const JOB_TYPE_AUTO_SELECT: &str = "auto_select_release";

/// A durable unit of background work. Payloads contain identifiers only;
/// provider download URLs remain encrypted in the release candidate store.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    #[serde(rename = "type")]
    pub job_type: String,
    pub aggregate_id: String,
    pub dedup_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Box<RawValue>>,
    pub status: JobStatus,
    pub priority: i32,
    pub attempts: i32,
    pub max_attempts: i32,
    pub available_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lease_owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseSelection {
    pub request: MediaRequest,
    pub candidate: ReleaseCandidate,
    pub job: Job,
}

string_enum!(DownloadState {
    FetchingMetadata => "fetching_metadata",
    Downloading => "downloading",
    PausedVpn => "paused_vpn",
    Completed => "completed",
    SeedStopped => "seed_stopped",
    Failed => "failed",
    Cancelled => "cancelled",
});

impl DownloadState {
    pub const RESUMABLE: &'static [DownloadState] =
        &[Self::FetchingMetadata, Self::Downloading, Self::PausedVpn, Self::Completed];

    pub fn is_resumable(self) -> bool {
        Self::RESUMABLE.contains(&self)
    }
}

/// The durable intent and latest observed state of one torrent. Provider
/// URLs, metainfo, and host filesystem paths are intentionally not serialized
/// into the API representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: String,
    pub request_id: String,
    pub candidate_id: String,
    pub engine: String,
    pub state: DownloadState,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub info_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub total_bytes: i64,
    pub completed_bytes: i64,
    pub progress: f64,
    pub download_rate: i64,
    pub upload_rate: i64,
    pub peers: i32,
    pub seeders: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub files: Vec<DownloadFile>,
    pub added_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,

    /// Absolute host directory of the payload (`<torrent_dir>/<info hash>`).
    #[serde(skip)]
    pub download_path: String,
    #[serde(skip)]
    pub metainfo: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFile {
    pub id: String,
    pub download_id: String,
    pub path: String,
    pub length: i64,
    pub completed_bytes: i64,
    pub selected: bool,
}

string_enum!(ImportState {
    Verifying => "verifying",
    Importing => "importing",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
});

impl ImportState {
    pub fn is_resumable(self) -> bool {
        matches!(self, Self::Verifying | Self::Importing)
    }
}

pub const TRANSFER_MODE_HARDLINK: &str = "hardlink";

/// A durable verification and library-link operation. Absolute host paths
/// stay private; API clients only receive library-relative paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaImport {
    pub id: String,
    pub request_id: String,
    pub download_id: String,
    pub state: ImportState,
    pub mode: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub files: Vec<ImportFile>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,

    #[serde(skip)]
    pub library_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFile {
    pub id: String,
    pub import_id: String,
    pub download_file_id: String,
    pub relative_path: String,
    pub length: i64,
    pub sha256: String,
    pub verified: bool,
    pub linked: bool,
    pub transfer_mode: String,

    #[serde(skip)]
    pub source_path: String,
    #[serde(skip)]
    pub destination_path: String,
}

string_enum!(KodiScanState {
    Pending => "pending",
    Running => "running",
    Reconciling => "reconciling",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KodiScan {
    pub id: String,
    pub request_id: String,
    pub import_id: String,
    pub state: KodiScanState,
    pub attempts: i32,
    pub available_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kodi_item_type: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub kodi_item_id: i64,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,

    #[serde(skip)]
    pub lease_owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KodiScanTask {
    pub scan: KodiScan,
    pub media: MediaRef,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external_ids: ExternalIds,
    pub title: String,
    pub scope: RequestScope,
    pub relative_paths: Vec<String>,
}

/// Who chooses the release for a new request: the automatic picker (the
/// default) or the person, from the list of releases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReleasePicker {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadSettings {
    pub release_picker: ReleasePicker,
}
