use rusqlite::{Connection, Row, params, params_from_iter};

use super::*;

const REQUEST_SELECT: &str = "SELECT id, media_source, media_type, media_id, external_ids, title, scope_kind,
    season, episode, quality_profile, status, requested_by, COALESCE(idempotency_key, ''),
    COALESCE(correlation_id, ''), COALESCE(selected_release_id, ''), error, created_at, updated_at FROM media_requests";

fn request_from_row(row: &Row<'_>) -> AppResult<MediaRequest> {
    let external_ids: String = row.get(4)?;
    Ok(MediaRequest {
        id: row.get(0)?,
        media: MediaRef {
            source: row.get(1)?,
            media_type: MediaType::parse(&row.get::<_, String>(2)?)?,
            id: row.get(3)?,
        },
        external_ids: serde_json::from_str(&external_ids).unwrap_or_default(),
        title: row.get(5)?,
        scope: RequestScope { kind: ScopeKind::parse(&row.get::<_, String>(6)?)?, season: row.get(7)?, episode: row.get(8)? },
        quality_profile: row.get(9)?,
        status: RequestStatus::parse(&row.get::<_, String>(10)?)?,
        requested_by: row.get(11)?,
        idempotency_key: row.get(12)?,
        correlation_id: row.get(13)?,
        selected_release_id: row.get(14)?,
        error: row.get(15)?,
        created_at: parse_time(&row.get::<_, String>(16)?)?,
        updated_at: parse_time(&row.get::<_, String>(17)?)?,
    })
}

fn active_statuses() -> Vec<&'static str> {
    RequestStatus::ACTIVE.iter().map(|status| status.as_str()).collect()
}

fn request_by_idempotency_key(conn: &Connection, key: &str) -> AppResult<MediaRequest> {
    query_one(conn, &format!("{REQUEST_SELECT} WHERE idempotency_key = ?1"), [key], request_from_row)
}

fn find_active_request(conn: &Connection, media: &MediaRef, scope: &RequestScope) -> AppResult<MediaRequest> {
    let active = active_statuses();
    let sql = format!(
        "{REQUEST_SELECT} WHERE media_source = ? AND media_type = ? AND media_id = ? AND scope_kind = ?
         AND COALESCE(season, -1) = ? AND COALESCE(episode, -1) = ? AND status IN ({})
         ORDER BY created_at DESC LIMIT 1",
        placeholders(active.len())
    );
    let mut values: Vec<rusqlite::types::Value> = vec![
        media.source.clone().into(),
        media.media_type.as_str().to_string().into(),
        media.id.clone().into(),
        scope.kind.as_str().to_string().into(),
        i64::from(scope.season.unwrap_or(-1)).into(),
        i64::from(scope.episode.unwrap_or(-1)).into(),
    ];
    values.extend(active.into_iter().map(|status| status.to_string().into()));
    query_one(conn, &sql, params_from_iter(values), request_from_row)
}

impl Db {
    pub(super) fn create_request(&mut self, request: MediaRequest, event: Event) -> AppResult<(MediaRequest, Option<Event>)> {
        let tx = self.conn.transaction()?;
        if !request.idempotency_key.is_empty() {
            match request_by_idempotency_key(&tx, &request.idempotency_key) {
                Ok(existing) => return Ok((existing, None)),
                Err(AppError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        match find_active_request(&tx, &request.media, &request.scope) {
            Ok(existing) => return Ok((existing, None)),
            Err(AppError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let inserted = tx.execute(
            "INSERT INTO media_requests(
                id, media_source, media_type, media_id, external_ids, title, scope_kind, season, episode,
                quality_profile, status, requested_by, idempotency_key, correlation_id, selected_release_id,
                error, created_at, updated_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULLIF(?13, ''), NULLIF(?14, ''),
                NULLIF(?15, ''), ?16, ?17, ?18)",
            params![
                request.id,
                request.media.source,
                request.media.media_type.as_str(),
                request.media.id,
                serde_json::to_string(&request.external_ids)?,
                request.title,
                request.scope.kind.as_str(),
                request.scope.season,
                request.scope.episode,
                request.quality_profile,
                request.status.as_str(),
                request.requested_by,
                request.idempotency_key,
                request.correlation_id,
                request.selected_release_id,
                request.error,
                fmt_time(request.created_at),
                fmt_time(request.updated_at),
            ],
        );
        if let Err(error) = inserted {
            if !request.idempotency_key.is_empty() && is_unique_violation(&error) {
                return Ok((request_by_idempotency_key(&tx, &request.idempotency_key)?, None));
            }
            return Err(AppError::Invalid(format!("insert request: {error}")));
        }
        let event = insert_event(&tx, event).map_err(|error| error.context("insert request event"))?;
        tx.commit()?;
        Ok((request, Some(event)))
    }

    pub(super) fn get_request(&mut self, id: String) -> AppResult<MediaRequest> {
        query_one(&self.conn, &format!("{REQUEST_SELECT} WHERE id = ?1"), [id], request_from_row)
    }

    pub(super) fn list_active_requests(&mut self) -> AppResult<Vec<MediaRequest>> {
        let active = active_statuses();
        let sql = format!("{REQUEST_SELECT} WHERE status IN ({}) ORDER BY created_at DESC", placeholders(active.len()));
        query_all(&self.conn, &sql, params_from_iter(active), request_from_row)
    }

    /// A failed request is left out once the same title was requested again:
    /// the newer request stands for both.
    pub(super) fn list_requests(&mut self, limit: i64) -> AppResult<Vec<MediaRequest>> {
        let visible = format!(
            "(SELECT * FROM media_requests old WHERE old.status <> '{}' OR NOT EXISTS (
                SELECT 1 FROM media_requests new
                WHERE new.media_source = old.media_source AND new.media_type = old.media_type AND new.media_id = old.media_id
                  AND new.scope_kind = old.scope_kind AND new.season IS old.season AND new.episode IS old.episode
                  AND (new.created_at, new.id) > (old.created_at, old.id)))",
            RequestStatus::Failed.as_str()
        );
        query_all(&self.conn, &format!("{REQUEST_SELECT} {}", newest_active_first(&visible, "id", "created_at")), [limit], request_from_row)
    }

    pub(super) fn merge_request_external_ids(&mut self, id: String, ids: ExternalIds) -> AppResult<MediaRequest> {
        let tx = self.conn.transaction()?;
        let mut request = query_one(&tx, &format!("{REQUEST_SELECT} WHERE id = ?1"), [&id], request_from_row)?;
        let mut changed = false;
        for (namespace, value) in ids {
            let namespace = namespace.trim().to_lowercase();
            let value = value.trim().to_string();
            if namespace.is_empty() || value.is_empty() || request.external_ids.contains_key(&namespace) {
                continue;
            }
            request.external_ids.insert(namespace, value);
            changed = true;
        }
        if changed {
            tx.execute(
                "UPDATE media_requests SET external_ids = ?1 WHERE id = ?2",
                params![serde_json::to_string(&request.external_ids)?, id],
            )?;
        }
        tx.commit()?;
        Ok(request)
    }

    pub(super) fn update_request(&mut self, request: MediaRequest, expected: RequestStatus, event: Event) -> AppResult<Event> {
        let tx = self.conn.transaction()?;
        let updated_at = fmt_time(request.updated_at);
        let rows = tx
            .execute(
                "UPDATE media_requests
                 SET status = ?1, selected_release_id = NULLIF(?2, ''), error = ?3, updated_at = ?4,
                     correlation_id = COALESCE(NULLIF(?5, ''), correlation_id)
                 WHERE id = ?6 AND status = ?7",
                params![
                    request.status.as_str(),
                    request.selected_release_id,
                    request.error,
                    updated_at,
                    request.correlation_id,
                    request.id,
                    expected.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("update request: {error}")))?;
        if rows == 0 {
            return Err(AppError::conflict("request state changed concurrently"));
        }
        if request.status == RequestStatus::Cancelled {
            tx.execute(
                "UPDATE jobs SET status = ?1, lease_owner = NULL, lease_expires_at = NULL, finished_at = ?2, updated_at = ?2
                 WHERE aggregate_id = ?3 AND status IN (?4, ?5, ?6)",
                params![
                    JobStatus::Cancelled.as_str(),
                    updated_at,
                    request.id,
                    JobStatus::Pending.as_str(),
                    JobStatus::Running.as_str(),
                    JobStatus::Waiting.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("cancel request jobs: {error}")))?;
            tx.execute(
                "UPDATE downloads SET state = ?1, error = '', download_rate = 0, upload_rate = 0, updated_at = ?2
                 WHERE request_id = ?3 AND state NOT IN (?1, ?4)",
                params![DownloadState::Cancelled.as_str(), updated_at, request.id, DownloadState::Failed.as_str()],
            )
            .map_err(|error| AppError::Invalid(format!("cancel request downloads: {error}")))?;
            tx.execute(
                "UPDATE media_imports SET state = ?1, error = '', updated_at = ?2
                 WHERE request_id = ?3 AND state IN (?4, ?5)",
                params![
                    ImportState::Cancelled.as_str(),
                    updated_at,
                    request.id,
                    ImportState::Verifying.as_str(),
                    ImportState::Importing.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("cancel request imports: {error}")))?;
            tx.execute(
                "UPDATE kodi_scans SET state = ?1, lease_owner = NULL, lease_expires_at = NULL, last_error = '', updated_at = ?2
                 WHERE request_id = ?3 AND state IN (?4, ?5, ?6)",
                params![
                    KodiScanState::Cancelled.as_str(),
                    updated_at,
                    request.id,
                    KodiScanState::Pending.as_str(),
                    KodiScanState::Running.as_str(),
                    KodiScanState::Reconciling.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("cancel request library scans: {error}")))?;
        }
        let event = insert_event(&tx, event).map_err(|error| error.context("insert request event"))?;
        tx.commit()?;
        Ok(event)
    }

    pub(super) fn retry_request(&mut self, request: MediaRequest, resume: RetryFrom, event: Event) -> AppResult<Event> {
        let tx = self.conn.transaction()?;
        let now = fmt_time(request.updated_at);
        let rows = tx.execute(
            "UPDATE media_requests SET status = ?1, selected_release_id = NULLIF(?2, ''), error = '', updated_at = ?3
             WHERE id = ?4 AND status = ?5",
            params![request.status.as_str(), request.selected_release_id, now, request.id, RequestStatus::Failed.as_str()],
        )?;
        if rows != 1 {
            return Err(AppError::conflict("only a failed request can be tried again"));
        }
        match resume {
            RetryFrom::Search => {
                tx.execute("DELETE FROM media_imports WHERE request_id = ?1", [&request.id])?;
                tx.execute("DELETE FROM downloads WHERE request_id = ?1", [&request.id])?;
                tx.execute("DELETE FROM jobs WHERE aggregate_id = ?1", [&request.id])?;
            }
            RetryFrom::Import => {
                tx.execute(
                    "UPDATE media_imports SET state = ?1, error = '', updated_at = ?2 WHERE request_id = ?3",
                    params![ImportState::Verifying.as_str(), now, request.id],
                )?;
            }
            RetryFrom::LibraryScan => {
                tx.execute(
                    "UPDATE kodi_scans SET state = ?1, attempts = 0, available_at = ?2, last_error = '', scan_started_at = NULL, updated_at = ?2
                     WHERE request_id = ?3",
                    params![KodiScanState::Pending.as_str(), now, request.id],
                )?;
            }
        }
        let event = insert_event(&tx, event)?;
        tx.commit()?;
        Ok(event)
    }

    /// Keeps everything about requests that are still being worked on.
    pub(super) fn prune_history(&mut self, before: DateTime<Utc>) -> AppResult<usize> {
        let before = fmt_time(before);
        let tx = self.conn.transaction()?;
        let events = tx.execute("DELETE FROM outbox_events WHERE occurred_at < ?1", [&before])?;
        let finished = "request_id IN (SELECT id FROM media_requests WHERE status IN (?1, ?2, ?3) AND updated_at < ?4)";
        let done = params![RequestStatus::Available.as_str(), RequestStatus::Failed.as_str(), RequestStatus::Cancelled.as_str(), before];
        // The release that was taken stays: a download refers to it.
        let candidates = tx.execute(
            &format!("DELETE FROM release_candidates WHERE {finished} AND id NOT IN (SELECT candidate_id FROM downloads)"),
            done,
        )?;
        tx.execute(
            &format!("DELETE FROM release_searches WHERE {finished} AND id NOT IN (SELECT search_id FROM release_candidates)"),
            done,
        )?;
        tx.commit()?;
        Ok(events + candidates)
    }

    pub(super) fn list_events(&mut self, after: i64, limit: i64) -> AppResult<Vec<Event>> {
        query_all(
            &self.conn,
            "SELECT sequence, id, type, aggregate_id, COALESCE(correlation_id, ''), COALESCE(actor_id, ''),
                    occurred_at, payload
             FROM outbox_events WHERE sequence > ?1 ORDER BY sequence LIMIT ?2",
            [after, limit],
            |row| {
                let payload: String = row.get(7)?;
                Ok(Event {
                    sequence: row.get(0)?,
                    id: row.get(1)?,
                    event_type: row.get(2)?,
                    aggregate_id: row.get(3)?,
                    correlation_id: row.get(4)?,
                    actor_id: row.get(5)?,
                    occurred_at: parse_time(&row.get::<_, String>(6)?)?,
                    payload: serde_json::value::RawValue::from_string(payload)?,
                })
            },
        )
    }
}

// A cancelled monitor request stays dismissed for the life of that follow.
// A manual request that failed before the monitor started may be tried again.
impl Store {
    pub(crate) async fn monitor_coverage(
        &self,
        media: MediaRef,
        ids: ExternalIds,
        monitor: String,
    ) -> AppResult<std::collections::HashSet<RequestScope>> {
        self.call(move |db| {
            let rows = query_all(
                &db.conn,
                &format!("{REQUEST_SELECT} WHERE media_type=? AND (status NOT IN ('cancelled','failed') OR correlation_id=?)"),
                params![media.media_type.as_str(), monitor],
                request_from_row,
            )?;
            Ok(rows
                .into_iter()
                .filter(|r| {
                    r.media == media
                        || r.external_ids.get(&media.source) == Some(&media.id)
                        || ids.iter().any(|(source, id)| !id.is_empty() && r.external_ids.get(source) == Some(id))
                })
                .map(|r| r.scope)
                .collect())
        })
        .await
    }
}
