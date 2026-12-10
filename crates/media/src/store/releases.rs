use rusqlite::{Row, params};

use super::*;

const INDEXER_SELECT: &str =
    "SELECT id, name, type, base_url, api_key, enabled, created_at, updated_at FROM indexer_configurations";

const CANDIDATE_SELECT: &str = "SELECT id, search_id, request_id, indexer_id, indexer_name, provider_id, guid, title,
    info_hash, size, seeders, peers, published_at, parsed, decision, link, download_url, created_at
    FROM release_candidates";

const API_KEY_PURPOSE: &str = "indexer:api-key";
const LINK_PURPOSE: &str = "release:link";
const DOWNLOAD_URL_PURPOSE: &str = "release:download-url";

fn indexer_from_row(secrets: &SecretBox, row: &Row<'_>) -> AppResult<IndexerConfiguration> {
    let api_key = secrets.open_str(API_KEY_PURPOSE, &row.get::<_, String>(4)?)?;
    Ok(IndexerConfiguration {
        id: row.get(0)?,
        name: row.get(1)?,
        indexer_type: row.get(2)?,
        base_url: row.get(3)?,
        has_api_key: !api_key.is_empty(),
        api_key,
        enabled: row.get(5)?,
        created_at: parse_time(&row.get::<_, String>(6)?)?,
        updated_at: parse_time(&row.get::<_, String>(7)?)?,
    })
}

fn candidate_from_row(secrets: &SecretBox, row: &Row<'_>) -> AppResult<ReleaseCandidate> {
    Ok(ReleaseCandidate {
        id: row.get(0)?,
        search_id: row.get(1)?,
        request_id: row.get(2)?,
        indexer_id: row.get(3)?,
        indexer_name: row.get(4)?,
        provider_id: row.get(5)?,
        guid: row.get(6)?,
        title: row.get(7)?,
        info_hash: row.get(8)?,
        size: row.get(9)?,
        seeders: row.get(10)?,
        peers: row.get(11)?,
        published_at: parse_opt_time(row.get(12)?)?,
        parsed: serde_json::from_str(&row.get::<_, String>(13)?)?,
        decision: serde_json::from_str(&row.get::<_, String>(14)?)?,
        link: secrets.open_str(LINK_PURPOSE, &row.get::<_, String>(15)?)?,
        download_url: secrets.open_str(DOWNLOAD_URL_PURPOSE, &row.get::<_, String>(16)?)?,
        created_at: parse_time(&row.get::<_, String>(17)?)?,
    })
}

fn name_conflict(name: &str) -> AppError {
    AppError::Conflict(format!("an indexer named {name:?} already exists"))
}

impl Db {
    pub(super) fn create_indexer(&mut self, mut configuration: IndexerConfiguration) -> AppResult<IndexerConfiguration> {
        let api_key = self.secrets.seal_str(API_KEY_PURPOSE, &configuration.api_key)?;
        self.conn
            .execute(
                "INSERT INTO indexer_configurations(id, name, type, base_url, api_key, enabled, created_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    configuration.id,
                    configuration.name,
                    configuration.indexer_type,
                    configuration.base_url,
                    api_key,
                    configuration.enabled,
                    fmt_time(configuration.created_at),
                    fmt_time(configuration.updated_at),
                ],
            )
            .map_err(|error| {
                if is_unique_violation(&error) {
                    name_conflict(&configuration.name)
                } else {
                    AppError::Invalid(format!("create indexer: {error}"))
                }
            })?;
        configuration.has_api_key = !configuration.api_key.is_empty();
        Ok(configuration)
    }

    pub(super) fn update_indexer(&mut self, mut configuration: IndexerConfiguration) -> AppResult<IndexerConfiguration> {
        let api_key = self.secrets.seal_str(API_KEY_PURPOSE, &configuration.api_key)?;
        let rows = self
            .conn
            .execute(
                "UPDATE indexer_configurations SET name = ?1, type = ?2, base_url = ?3, api_key = ?4, enabled = ?5,
                    updated_at = ?6 WHERE id = ?7",
                params![
                    configuration.name,
                    configuration.indexer_type,
                    configuration.base_url,
                    api_key,
                    configuration.enabled,
                    fmt_time(configuration.updated_at),
                    configuration.id,
                ],
            )
            .map_err(|error| {
                if is_unique_violation(&error) {
                    name_conflict(&configuration.name)
                } else {
                    AppError::Invalid(format!("update indexer: {error}"))
                }
            })?;
        if rows == 0 {
            return Err(AppError::NotFound);
        }
        configuration.has_api_key = !configuration.api_key.is_empty();
        Ok(configuration)
    }

    pub(super) fn seed_builtin_indexer(&mut self, configuration: IndexerConfiguration) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM indexer_configurations WHERE id = ?1",
            [&configuration.id],
            |row| row.get(0),
        )?;
        // A user-defined indexer may already own the display name; keep the
        // built-in addressable by falling back to a qualified name.
        let mut name = configuration.name.clone();
        let taken: i64 = tx.query_row(
            "SELECT COUNT(*) FROM indexer_configurations WHERE name = ?1 AND id <> ?2",
            params![name, configuration.id],
            |row| row.get(0),
        )?;
        if taken > 0 {
            name = format!("{name} (built-in)");
        }
        if exists == 0 {
            tx.execute(
                "INSERT INTO indexer_configurations(id, name, type, base_url, api_key, enabled, created_at, updated_at)
                 VALUES(?1, ?2, ?3, '', '', ?4, ?5, ?6)",
                params![
                    configuration.id,
                    name,
                    configuration.indexer_type,
                    configuration.enabled,
                    fmt_time(configuration.created_at),
                    fmt_time(configuration.updated_at),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("seed built-in indexer: {error}")))?;
        } else {
            tx.execute(
                "UPDATE indexer_configurations SET name = ?1, type = ?2 WHERE id = ?3",
                params![name, configuration.indexer_type, configuration.id],
            )
            .map_err(|error| AppError::Invalid(format!("refresh built-in indexer: {error}")))?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn get_indexer(&mut self, id: String) -> AppResult<IndexerConfiguration> {
        let secrets = &self.secrets;
        query_one(&self.conn, &format!("{INDEXER_SELECT} WHERE id = ?1"), [id], |row| indexer_from_row(secrets, row))
    }

    pub(super) fn list_indexers(&mut self) -> AppResult<Vec<IndexerConfiguration>> {
        let secrets = &self.secrets;
        query_all(&self.conn, &format!("{INDEXER_SELECT} ORDER BY name COLLATE NOCASE, id"), [], |row| {
            indexer_from_row(secrets, row)
        })
    }

    pub(super) fn delete_indexer(&mut self, id: String) -> AppResult<()> {
        let rows = self
            .conn
            .execute("DELETE FROM indexer_configurations WHERE id = ?1", [id])
            .map_err(|error| AppError::Invalid(format!("delete indexer: {error}")))?;
        if rows == 0 { Err(AppError::NotFound) } else { Ok(()) }
    }

    pub(super) fn save_release_search(&mut self, search: ReleaseSearchResult, event: Event) -> AppResult<Event> {
        let statuses = serde_json::to_string(&search.indexers)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO release_searches(id, request_id, indexer_statuses, created_at) VALUES(?1, ?2, ?3, ?4)",
            params![search.id, search.request_id, statuses, fmt_time(search.created_at)],
        )
        .map_err(|error| AppError::Invalid(format!("save release search: {error}")))?;
        for (position, candidate) in search.items.iter().enumerate() {
            tx.execute(
                "INSERT INTO release_candidates(
                    id, search_id, request_id, position, indexer_id, indexer_name, provider_id, guid, title,
                    info_hash, size, seeders, peers, published_at, parsed, decision, link, download_url, created_at
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    candidate.id,
                    search.id,
                    search.request_id,
                    position as i64,
                    candidate.indexer_id,
                    candidate.indexer_name,
                    candidate.provider_id,
                    candidate.guid,
                    candidate.title,
                    candidate.info_hash,
                    candidate.size,
                    candidate.seeders,
                    candidate.peers,
                    fmt_opt_time(candidate.published_at),
                    serde_json::to_string(&candidate.parsed)?,
                    serde_json::to_string(&candidate.decision)?,
                    self.secrets.seal_str(LINK_PURPOSE, &candidate.link)?,
                    self.secrets.seal_str(DOWNLOAD_URL_PURPOSE, &candidate.download_url)?,
                    fmt_time(candidate.created_at),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("save release candidate: {error}")))?;
        }
        let event = insert_event(&tx, event).map_err(|error| error.context("save release search event"))?;
        tx.commit()?;
        Ok(event)
    }

    pub(super) fn latest_release_search(&mut self, request_id: String) -> AppResult<ReleaseSearchResult> {
        let mut result = query_one(
            &self.conn,
            "SELECT id, request_id, indexer_statuses, created_at FROM release_searches
             WHERE request_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
            [request_id],
            |row| {
                Ok(ReleaseSearchResult {
                    id: row.get(0)?,
                    request_id: row.get(1)?,
                    indexers: serde_json::from_str(&row.get::<_, String>(2)?)?,
                    created_at: parse_time(&row.get::<_, String>(3)?)?,
                    items: Vec::new(),
                })
            },
        )?;
        let secrets = &self.secrets;
        result.items =
            query_all(&self.conn, &format!("{CANDIDATE_SELECT} WHERE search_id = ?1 ORDER BY position"), [&result.id], |row| {
                candidate_from_row(secrets, row)
            })?;
        Ok(result)
    }

    pub(super) fn get_release_candidate(&mut self, id: String) -> AppResult<ReleaseCandidate> {
        let secrets = &self.secrets;
        query_one(&self.conn, &format!("{CANDIDATE_SELECT} WHERE id = ?1"), [id], |row| candidate_from_row(secrets, row))
    }
}
