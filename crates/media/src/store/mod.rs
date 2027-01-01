//! SQLite persistence: requests, the event outbox, indexers, release
//! decisions, leased jobs, downloads, imports, library scans and settings.
//!
//! One connection lives behind a mutex and is only touched from blocking
//! threads (`tokio::task::spawn_blocking`). Every public method is async.

mod downloads;
mod imports;
mod jobs;
mod monitors;
mod releases;
mod requests;
mod scans;
mod secrets;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use rusqlite::{Connection, Params, Row};

use crate::{
    app::*,
    error::{AppError, AppResult},
    events::Event,
};
use secrets::SecretBox;

/// Ordered schema migrations. A fresh database applies all of them; an
/// existing one applies only versions missing from `schema_migrations`.
const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("schema_v1.sql")), (2, include_str!("schema_v2.sql"))];

#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    db: Mutex<Db>,
    path: PathBuf,
}

pub(crate) struct Db {
    pub(crate) conn: Connection,
    pub(crate) secrets: SecretBox,
}

impl Store {
    /// Opens (and migrates) the database at `path`. The secret key file is
    /// `<path>.key`, created with mode 0600 next to the database.
    pub async fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref().to_path_buf();
        if path.as_os_str().is_empty() {
            return Err(AppError::invalid("SQLite data source is required"));
        }
        let opened = path.clone();
        let db = tokio::task::spawn_blocking(move || Db::open(&opened))
            .await
            .map_err(|error| AppError::Invalid(format!("open SQLite: {error}")))??;
        Ok(Self { inner: Arc::new(Inner { db: Mutex::new(db), path }) })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Flushes the write-ahead log. The connection itself closes when the
    /// last clone of the store is dropped.
    pub async fn close(&self) {
        let _ = self
            .call(|db| {
                db.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
                Ok(())
            })
            .await;
    }

    pub(crate) async fn call<T, F>(&self, operation: F) -> AppResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Db) -> AppResult<T> + Send + 'static,
    {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = inner.db.lock();
            operation(&mut db)
        })
        .await
        .map_err(|error| if error.is_cancelled() { AppError::Cancelled } else { AppError::Invalid(format!("storage task failed: {error}")) })?
    }
}

/// Generates the async facade: each method runs the synchronous
/// implementation of the same name on the blocking pool.
macro_rules! store_methods {
    ($( $(#[$meta:meta])* fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty; )+) => {
        impl Store {
            $(
                $(#[$meta])*
                pub async fn $name(&self, $($arg: $ty),*) -> AppResult<$ret> {
                    self.call(move |db| db.$name($($arg),*)).await
                }
            )+
        }
    };
}

store_methods! {
    /// Reads a decrypted setting; an unset key reads as the empty string.
    fn setting(key: String) -> String;
    /// Stores an encrypted setting; an empty value removes the key.
    fn set_setting(key: String, value: String) -> ();

    /// Persists a request and its creation event atomically. Returns the
    /// existing request and no event when the idempotency key or an active
    /// request for the same media and scope already exists.
    fn create_request(request: MediaRequest, event: Event) -> (MediaRequest, Option<Event>);
    /// Applies a status transition guarded by the expected previous status.
    /// Cancelling also cancels the request's jobs, downloads, imports and scans.
    fn update_request(request: MediaRequest, expected: RequestStatus, event: Event) -> Event;
    /// Merges newly learned external ids into the request (existing keys win).
    fn merge_request_external_ids(id: String, ids: ExternalIds) -> MediaRequest;
    fn get_request(id: String) -> MediaRequest;
    fn list_active_requests() -> Vec<MediaRequest>;
    fn list_requests(limit: i64) -> Vec<MediaRequest>;
    fn list_events(after: i64, limit: i64) -> Vec<Event>;

    fn create_indexer(configuration: IndexerConfiguration) -> IndexerConfiguration;
    fn update_indexer(configuration: IndexerConfiguration) -> IndexerConfiguration;
    /// Inserts a built-in provider if it is not stored yet (keeping a user's
    /// enabled/disabled choice) and refreshes its display name.
    fn seed_builtin_indexer(configuration: IndexerConfiguration) -> ();
    fn get_indexer(id: String) -> IndexerConfiguration;
    fn list_indexers() -> Vec<IndexerConfiguration>;
    fn delete_indexer(id: String) -> ();
    fn save_release_search(search: ReleaseSearchResult, event: Event) -> Event;
    fn latest_release_search(request_id: String) -> ReleaseSearchResult;
    fn get_release_candidate(id: String) -> ReleaseCandidate;

    /// Drops the current release and its download and starts another one.
    fn replace_release(request: MediaRequest, expected: RequestStatus, job: Job, event: Event) -> Event;
    /// Puts a failed request back to work: at its import when the payload is
    /// complete, otherwise at the search for a release.
    fn retry_request(request: MediaRequest, resume: RetryFrom, event: Event) -> Event;
    /// Removes events, searches and candidates nobody will look at again.
    fn prune_history(before: DateTime<Utc>) -> usize;
    fn select_release_and_enqueue(request: MediaRequest, job: Job, event: Event) -> (Job, Option<Event>);
    fn enqueue_job(job: Job) -> Job;
    fn get_job(id: String) -> Job;
    fn list_jobs(aggregate_id: String, limit: i64) -> Vec<Job>;
    /// Leases the next runnable job, first recovering expired leases.
    fn claim_job(worker_id: String, now: DateTime<Utc>, lease_expires_at: DateTime<Utc>) -> Job;
    fn update_job(job: Job, expected_lease_owner: String, event: Event) -> Event;
    fn wake_jobs(job_type: String, now: DateTime<Utc>) -> ();

    fn create_download(download: Download) -> Download;
    /// Saves a download snapshot; `files: None` leaves the file rows alone.
    fn update_download(download: Download, files: Option<Vec<DownloadFile>>) -> ();
    /// Everything about a download except its metainfo.
    fn get_download(id: String) -> Download;
    /// The `.torrent` document of a download; empty until it is known.
    fn download_metainfo(id: String) -> Vec<u8>;
    fn list_unused_payloads(failed_before: DateTime<Utc>) -> Vec<String>;
    fn payload_in_use(info_hash: String) -> bool;
    fn get_download_for_request(request_id: String) -> Download;
    fn list_downloads(request_id: String, limit: i64) -> Vec<Download>;
    fn list_resumable_downloads() -> Vec<Download>;

    fn create_media_import(media_import: MediaImport) -> MediaImport;
    /// Saves an import; `files: None` leaves the planned file rows alone.
    fn update_media_import(media_import: MediaImport, files: Option<Vec<ImportFile>>) -> ();
    fn get_media_import(id: String) -> MediaImport;
    fn get_media_import_for_download(download_id: String) -> MediaImport;
    fn list_media_imports(request_id: String, limit: i64) -> Vec<MediaImport>;
    fn list_importable_downloads() -> Vec<Download>;

    fn create_kodi_scan(scan: KodiScan, event: Event) -> (KodiScan, Option<Event>);
    fn claim_kodi_scan(worker_id: String, now: DateTime<Utc>, lease_expires_at: DateTime<Utc>) -> KodiScan;
    fn update_kodi_scan(scan: KodiScan, expected_worker: String, event: Event) -> Event;
    fn get_kodi_scan(id: String) -> KodiScan;
    fn list_kodi_scans(request_id: String, limit: i64) -> Vec<KodiScan>;
    fn list_kodi_scan_candidates() -> Vec<MediaImport>;
    fn list_kodi_scans_for_reconciliation() -> Vec<KodiScan>;
}

impl Db {
    fn open(path: &Path) -> AppResult<Self> {
        let mut key_path = path.as_os_str().to_owned();
        key_path.push(".key");
        let secrets = SecretBox::open(Path::new(&key_path))?;
        let conn = Connection::open(path).map_err(|error| AppError::Invalid(format!("open SQLite: {error}")))?;
        let mut db = Self { conn, secrets };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> AppResult<()> {
        self.conn
            .execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
            .map_err(|error| AppError::Invalid(format!("configure SQLite: {error}")))?;
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|error| AppError::Invalid(format!("configure SQLite: {error}")))?;
        if !mode.eq_ignore_ascii_case("wal") {
            tracing::warn!(mode, "SQLite did not enter WAL mode");
        }
        // With a write-ahead log this still survives a crash of the app or the
        // system without damage, and does not wait for the disk on every commit.
        self.conn.execute_batch("PRAGMA synchronous = NORMAL").map_err(|error| AppError::Invalid(format!("configure SQLite: {error}")))?;
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)",
        )?;
        for (version, sql) in MIGRATIONS {
            let tx = self.conn.transaction()?;
            let applied: i64 =
                tx.query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = ?1", [version], |row| row.get(0))?;
            if applied == 0 {
                tx.execute_batch(sql).map_err(|error| AppError::Invalid(format!("migrate SQLite to v{version}: {error}")))?;
                tx.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES(?1, ?2)",
                    rusqlite::params![version, fmt_time(Utc::now())],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    fn setting(&mut self, key: String) -> AppResult<String> {
        let stored: Option<String> = self
            .conn
            .query_row("SELECT value FROM app_settings WHERE key = ?1", [&key], |row| row.get(0))
            .map(Some)
            .or_else(|error| if matches!(error, rusqlite::Error::QueryReturnedNoRows) { Ok(None) } else { Err(error) })
            .map_err(|error| AppError::Invalid(format!("read setting {key:?}: {error}")))?;
        match stored {
            None => Ok(String::new()),
            Some(value) => self
                .secrets
                .open_str(&format!("setting:{key}"), &value)
                .map_err(|error| AppError::Invalid(format!("decrypt setting {key:?}: {error}"))),
        }
    }

    fn set_setting(&mut self, key: String, value: String) -> AppResult<()> {
        if key.trim().is_empty() {
            return Err(AppError::invalid("setting key is required"));
        }
        if value.is_empty() {
            self.conn.execute("DELETE FROM app_settings WHERE key = ?1", [&key])?;
            return Ok(());
        }
        let sealed = self.secrets.seal_str(&format!("setting:{key}"), &value)?;
        self.conn
            .execute(
                "INSERT INTO app_settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                rusqlite::params![key, sealed, fmt_time(Utc::now())],
            )
            .map_err(|error| AppError::Invalid(format!("write setting {key:?}: {error}")))?;
        Ok(())
    }
}

/// Fixed-width UTC timestamps, so SQL string comparison orders correctly.
pub(crate) fn fmt_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

pub(crate) fn fmt_opt_time(value: Option<DateTime<Utc>>) -> Option<String> {
    value.map(fmt_time)
}

pub(crate) fn parse_time(value: &str) -> AppResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|error| AppError::Invalid(format!("stored timestamp {value:?} is invalid: {error}")))
}

pub(crate) fn parse_opt_time(value: Option<String>) -> AppResult<Option<DateTime<Utc>>> {
    match value.as_deref() {
        None | Some("") => Ok(None),
        Some(text) => parse_time(text).map(Some),
    }
}

pub(crate) fn is_unique_violation(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(failure, _) if failure.code == rusqlite::ErrorCode::ConstraintViolation)
        && error.to_string().to_lowercase().contains("unique")
}

/// The newest `?1` rows of `table`, with rows of requests that are still being
/// worked on taking precedence over newer finished ones, newest first.
pub(crate) fn newest_active_first(table: &str, request_column: &str, time_column: &str) -> String {
    let done = [RequestStatus::Available, RequestStatus::Failed, RequestStatus::Cancelled].map(|status| format!("'{}'", status.as_str())).join(", ");
    format!(
        "WHERE id IN (SELECT listed.id FROM {table} listed JOIN media_requests owner ON owner.id = listed.{request_column}
            ORDER BY owner.status IN ({done}), listed.{time_column} DESC, listed.id DESC LIMIT ?1)
         ORDER BY {time_column} DESC, id DESC"
    )
}

pub(crate) fn query_one<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    mut map: impl FnMut(&Row<'_>) -> AppResult<T>,
) -> AppResult<T> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    match rows.next()? {
        Some(row) => map(row),
        None => Err(AppError::NotFound),
    }
}

pub(crate) fn query_all<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    mut map: impl FnMut(&Row<'_>) -> AppResult<T>,
) -> AppResult<Vec<T>> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(map(row)?);
    }
    Ok(result)
}

/// Appends an event to the durable outbox and assigns its sequence.
pub(crate) fn insert_event(conn: &Connection, mut event: Event) -> AppResult<Event> {
    conn.execute(
        "INSERT INTO outbox_events(id, type, aggregate_id, correlation_id, actor_id, occurred_at, payload)
         VALUES(?1, ?2, ?3, NULLIF(?4, ''), NULLIF(?5, ''), ?6, ?7)",
        rusqlite::params![
            event.id,
            event.event_type,
            event.aggregate_id,
            event.correlation_id,
            event.actor_id,
            fmt_time(event.occurred_at),
            event.payload.get(),
        ],
    )?;
    event.sequence = conn.last_insert_rowid();
    Ok(event)
}

/// SQL placeholder list `?,?,?` for `count` values.
pub(crate) fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}
