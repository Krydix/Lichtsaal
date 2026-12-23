use rusqlite::{Row, params};

use super::*;

const SCAN_SELECT: &str = "SELECT id, request_id, import_id, state, attempts, available_at, COALESCE(lease_owner, ''),
    lease_expires_at, last_error, kodi_item_type, kodi_item_id, created_at, scan_started_at, completed_at, updated_at
    FROM kodi_scans";

fn scan_from_row(row: &Row<'_>) -> AppResult<KodiScan> {
    Ok(KodiScan {
        id: row.get(0)?,
        request_id: row.get(1)?,
        import_id: row.get(2)?,
        state: KodiScanState::parse(&row.get::<_, String>(3)?)?,
        attempts: row.get(4)?,
        available_at: parse_time(&row.get::<_, String>(5)?)?,
        lease_owner: row.get(6)?,
        lease_expires_at: parse_opt_time(row.get(7)?)?,
        last_error: row.get(8)?,
        kodi_item_type: row.get(9)?,
        kodi_item_id: row.get(10)?,
        created_at: parse_time(&row.get::<_, String>(11)?)?,
        scan_started_at: parse_opt_time(row.get(12)?)?,
        completed_at: parse_opt_time(row.get(13)?)?,
        updated_at: parse_time(&row.get::<_, String>(14)?)?,
    })
}

impl Db {
    pub(super) fn create_kodi_scan(&mut self, scan: KodiScan, event: Event) -> AppResult<(KodiScan, Option<Event>)> {
        let tx = self.conn.transaction()?;
        let rows = tx
            .execute(
                "INSERT INTO kodi_scans(id, request_id, import_id, state, attempts, available_at, last_error,
                    kodi_item_type, kodi_item_id, created_at, scan_started_at, completed_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT DO NOTHING",
                params![
                    scan.id,
                    scan.request_id,
                    scan.import_id,
                    scan.state.as_str(),
                    scan.attempts,
                    fmt_time(scan.available_at),
                    scan.last_error,
                    scan.kodi_item_type,
                    scan.kodi_item_id,
                    fmt_time(scan.created_at),
                    fmt_opt_time(scan.scan_started_at),
                    fmt_opt_time(scan.completed_at),
                    fmt_time(scan.updated_at),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("create library scan: {error}")))?;
        if rows == 0 {
            let existing = query_one(&tx, &format!("{SCAN_SELECT} WHERE import_id = ?1"), [&scan.import_id], scan_from_row)?;
            return Ok((existing, None));
        }
        let event = insert_event(&tx, event).map_err(|error| error.context("create library scan event"))?;
        tx.commit()?;
        Ok((scan, Some(event)))
    }

    pub(super) fn claim_kodi_scan(
        &mut self,
        worker_id: String,
        now: DateTime<Utc>,
        lease_expires_at: DateTime<Utc>,
    ) -> AppResult<KodiScan> {
        let now = fmt_time(now);
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE kodi_scans SET
                state = CASE WHEN scan_started_at IS NULL THEN ?1 ELSE ?2 END,
                available_at = ?3, lease_owner = NULL, lease_expires_at = NULL,
                last_error = CASE WHEN last_error = '' THEN 'library scan worker lease expired; recovered' ELSE last_error END,
                updated_at = ?3
             WHERE state = ?4 AND lease_expires_at < ?3",
            params![
                KodiScanState::Pending.as_str(),
                KodiScanState::Reconciling.as_str(),
                now,
                KodiScanState::Running.as_str(),
            ],
        )
        .map_err(|error| AppError::Invalid(format!("recover expired library scans: {error}")))?;
        let id: String = query_one(
            &tx,
            "SELECT id FROM kodi_scans WHERE state IN (?1, ?2) AND available_at <= ?3
             ORDER BY available_at, created_at, id LIMIT 1",
            params![KodiScanState::Pending.as_str(), KodiScanState::Reconciling.as_str(), now],
            |row| Ok(row.get(0)?),
        )?;
        let rows = tx
            .execute(
                "UPDATE kodi_scans SET state = ?1, attempts = attempts + 1, lease_owner = ?2, lease_expires_at = ?3,
                    updated_at = ?4
                 WHERE id = ?5 AND state IN (?6, ?7)",
                params![
                    KodiScanState::Running.as_str(),
                    worker_id,
                    fmt_time(lease_expires_at),
                    now,
                    id,
                    KodiScanState::Pending.as_str(),
                    KodiScanState::Reconciling.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("claim library scan: {error}")))?;
        if rows != 1 {
            return Err(AppError::conflict("library scan was claimed concurrently"));
        }
        let scan = query_one(&tx, &format!("{SCAN_SELECT} WHERE id = ?1"), [&id], scan_from_row)?;
        tx.commit()?;
        Ok(scan)
    }

    pub(super) fn update_kodi_scan(&mut self, scan: KodiScan, expected_worker: String, event: Event) -> AppResult<Event> {
        let tx = self.conn.transaction()?;
        let rows = tx
            .execute(
                "UPDATE kodi_scans SET state = ?1, available_at = ?2, lease_owner = NULL, lease_expires_at = NULL,
                    last_error = ?3, kodi_item_type = ?4, kodi_item_id = ?5, scan_started_at = ?6, completed_at = ?7,
                    updated_at = ?8
                 WHERE id = ?9 AND state = ?10 AND lease_owner = ?11",
                params![
                    scan.state.as_str(),
                    fmt_time(scan.available_at),
                    scan.last_error,
                    scan.kodi_item_type,
                    scan.kodi_item_id,
                    fmt_opt_time(scan.scan_started_at),
                    fmt_opt_time(scan.completed_at),
                    fmt_time(scan.updated_at),
                    scan.id,
                    KodiScanState::Running.as_str(),
                    expected_worker,
                ],
            )
            .map_err(|error| AppError::Invalid(format!("update library scan: {error}")))?;
        if rows != 1 {
            return Err(AppError::Conflict(format!("library scan lease is no longer owned by {expected_worker:?}")));
        }
        let event = insert_event(&tx, event)?;
        tx.commit()?;
        Ok(event)
    }

    pub(super) fn get_kodi_scan(&mut self, id: String) -> AppResult<KodiScan> {
        query_one(&self.conn, &format!("{SCAN_SELECT} WHERE id = ?1"), [id], scan_from_row)
    }

    pub(super) fn list_kodi_scans(&mut self, request_id: String, limit: i64) -> AppResult<Vec<KodiScan>> {
        if request_id.is_empty() {
            query_all(&self.conn, &format!("{SCAN_SELECT} {}", newest_active_first("kodi_scans", "request_id", "created_at")), [limit], scan_from_row)
        } else {
            query_all(
                &self.conn,
                &format!("{SCAN_SELECT} WHERE request_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2"),
                params![request_id, limit],
                scan_from_row,
            )
        }
    }

    /// Completed scans whose request was not advanced to `available` yet
    /// (the process stopped between the two writes).
    pub(super) fn list_kodi_scans_for_reconciliation(&mut self) -> AppResult<Vec<KodiScan>> {
        query_all(
            &self.conn,
            &format!(
                "{SCAN_SELECT} WHERE kodi_scans.state = ?1
                   AND EXISTS (SELECT 1 FROM media_requests WHERE media_requests.id = kodi_scans.request_id
                       AND media_requests.status IN (?2, ?3))
                 ORDER BY kodi_scans.completed_at, kodi_scans.id"
            ),
            params![
                KodiScanState::Completed.as_str(),
                RequestStatus::KodiScanning.as_str(),
                RequestStatus::Seeding.as_str(),
            ],
            scan_from_row,
        )
    }
}
