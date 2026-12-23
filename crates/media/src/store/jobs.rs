use rusqlite::{Connection, Row, params};

use super::*;

const JOB_SELECT: &str = "SELECT id, type, aggregate_id, dedup_key, payload, status, priority, attempts, max_attempts,
    available_at, COALESCE(lease_owner, ''), lease_expires_at, last_error, created_at, started_at, finished_at, updated_at
    FROM jobs";

fn job_from_row(row: &Row<'_>) -> AppResult<Job> {
    let payload: String = row.get(4)?;
    Ok(Job {
        id: row.get(0)?,
        job_type: row.get(1)?,
        aggregate_id: row.get(2)?,
        dedup_key: row.get(3)?,
        payload: if payload.is_empty() { None } else { Some(serde_json::value::RawValue::from_string(payload)?) },
        status: JobStatus::parse(&row.get::<_, String>(5)?)?,
        priority: row.get(6)?,
        attempts: row.get(7)?,
        max_attempts: row.get(8)?,
        available_at: parse_time(&row.get::<_, String>(9)?)?,
        lease_owner: row.get(10)?,
        lease_expires_at: parse_opt_time(row.get(11)?)?,
        last_error: row.get(12)?,
        created_at: parse_time(&row.get::<_, String>(13)?)?,
        started_at: parse_opt_time(row.get(14)?)?,
        finished_at: parse_opt_time(row.get(15)?)?,
        updated_at: parse_time(&row.get::<_, String>(16)?)?,
    })
}

fn insert_job(conn: &Connection, job: &Job, insert: &str) -> AppResult<()> {
    conn.execute(
        &format!(
            "{insert} INTO jobs(id, type, aggregate_id, dedup_key, payload, status, priority, attempts, max_attempts,
                available_at, last_error, created_at, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
        ),
        params![
            job.id,
            job.job_type,
            job.aggregate_id,
            job.dedup_key,
            job.payload.as_ref().map(|payload| payload.get()).unwrap_or(""),
            job.status.as_str(),
            job.priority,
            job.attempts,
            job.max_attempts,
            fmt_time(job.available_at),
            job.last_error,
            fmt_time(job.created_at),
            fmt_time(job.updated_at),
        ],
    )
    .map_err(|error| AppError::Invalid(format!("enqueue job: {error}")))?;
    Ok(())
}

impl Db {
    pub(super) fn select_release_and_enqueue(
        &mut self,
        request: MediaRequest,
        job: Job,
        event: Event,
    ) -> AppResult<(Job, Option<Event>)> {
        let tx = self.conn.transaction()?;
        let (current_status, selected_release_id) = query_one(
            &tx,
            "SELECT status, COALESCE(selected_release_id, '') FROM media_requests WHERE id = ?1",
            [&request.id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        if selected_release_id == request.selected_release_id {
            let existing = query_one(&tx, &format!("{JOB_SELECT} WHERE dedup_key = ?1"), [&job.dedup_key], job_from_row)?;
            return Ok((existing, None));
        }
        if current_status != RequestStatus::Searching.as_str() {
            return Err(AppError::Conflict(format!("request in {current_status:?} state cannot select a release")));
        }
        let rows = tx
            .execute(
                "UPDATE media_requests SET status = ?1, selected_release_id = ?2, error = '', updated_at = ?3,
                    correlation_id = COALESCE(NULLIF(?4, ''), correlation_id)
                 WHERE id = ?5 AND status = ?6 AND selected_release_id IS NULL",
                params![
                    request.status.as_str(),
                    request.selected_release_id,
                    fmt_time(request.updated_at),
                    request.correlation_id,
                    request.id,
                    RequestStatus::Searching.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("select release: {error}")))?;
        if rows != 1 {
            return Err(AppError::conflict("request release selection changed concurrently"));
        }
        insert_job(&tx, &job, "INSERT")?;
        let event = insert_event(&tx, event).map_err(|error| error.context("save release selection event"))?;
        tx.commit()?;
        Ok((job, Some(event)))
    }

    pub(super) fn replace_release(&mut self, request: MediaRequest, expected: RequestStatus, job: Job, event: Event) -> AppResult<Event> {
        let tx = self.conn.transaction()?;
        let rows = tx.execute(
            "UPDATE media_requests SET status = ?1, selected_release_id = ?2, error = '', updated_at = ?3 WHERE id = ?4 AND status = ?5",
            params![request.status.as_str(), request.selected_release_id, fmt_time(request.updated_at), request.id, expected.as_str()],
        )?;
        if rows != 1 {
            return Err(AppError::conflict("request state changed concurrently"));
        }
        tx.execute("DELETE FROM media_imports WHERE request_id = ?1", [&request.id])?;
        tx.execute("DELETE FROM downloads WHERE request_id = ?1", [&request.id])?;
        insert_job(&tx, &job, "INSERT")?;
        let event = insert_event(&tx, event)?;
        tx.commit()?;
        Ok(event)
    }

    /// Adds a job unless one with its dedup key exists; returns the stored one.
    pub(super) fn enqueue_job(&mut self, job: Job) -> AppResult<Job> {
        insert_job(&self.conn, &job, "INSERT OR IGNORE")?;
        query_one(&self.conn, &format!("{JOB_SELECT} WHERE dedup_key = ?1"), [&job.dedup_key], job_from_row)
    }

    pub(super) fn get_job(&mut self, id: String) -> AppResult<Job> {
        query_one(&self.conn, &format!("{JOB_SELECT} WHERE id = ?1"), [id], job_from_row)
    }

    pub(super) fn list_jobs(&mut self, aggregate_id: String, limit: i64) -> AppResult<Vec<Job>> {
        if aggregate_id.is_empty() {
            query_all(&self.conn, &format!("{JOB_SELECT} {}", newest_active_first("jobs", "aggregate_id", "created_at")), [limit], job_from_row)
        } else {
            query_all(
                &self.conn,
                &format!("{JOB_SELECT} WHERE aggregate_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2"),
                params![aggregate_id, limit],
                job_from_row,
            )
        }
    }

    pub(super) fn claim_job(
        &mut self,
        worker_id: String,
        now: DateTime<Utc>,
        lease_expires_at: DateTime<Utc>,
    ) -> AppResult<Job> {
        let now = fmt_time(now);
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE jobs SET
                status = CASE WHEN attempts >= max_attempts THEN ?1 ELSE ?2 END,
                available_at = ?3, lease_owner = NULL, lease_expires_at = NULL,
                last_error = CASE WHEN last_error = '' THEN 'worker lease expired; recovered' ELSE last_error END,
                finished_at = CASE WHEN attempts >= max_attempts THEN ?3 ELSE finished_at END, updated_at = ?3
             WHERE status = ?4 AND lease_expires_at < ?3",
            params![JobStatus::Failed.as_str(), JobStatus::Pending.as_str(), now, JobStatus::Running.as_str()],
        )
        .map_err(|error| AppError::Invalid(format!("recover expired jobs: {error}")))?;
        let id: String = query_one(
            &tx,
            "SELECT id FROM jobs WHERE status IN (?1, ?2) AND available_at <= ?3
                AND (status = ?2 OR attempts < max_attempts)
             ORDER BY priority DESC, created_at, id LIMIT 1",
            params![JobStatus::Pending.as_str(), JobStatus::Waiting.as_str(), now],
            |row| Ok(row.get(0)?),
        )?;
        let rows = tx
            .execute(
                "UPDATE jobs SET status = ?1, attempts = attempts + CASE WHEN status = ?2 THEN 1 ELSE 0 END,
                    lease_owner = ?3, lease_expires_at = ?4, started_at = COALESCE(started_at, ?5), updated_at = ?5
                 WHERE id = ?6 AND status IN (?2, ?7)",
                params![
                    JobStatus::Running.as_str(),
                    JobStatus::Pending.as_str(),
                    worker_id,
                    fmt_time(lease_expires_at),
                    now,
                    id,
                    JobStatus::Waiting.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("claim job: {error}")))?;
        if rows != 1 {
            return Err(AppError::conflict("job was claimed concurrently"));
        }
        let job = query_one(&tx, &format!("{JOB_SELECT} WHERE id = ?1"), [&id], job_from_row)?;
        tx.commit()?;
        Ok(job)
    }

    pub(super) fn update_job(&mut self, job: Job, expected_lease_owner: String, event: Event) -> AppResult<Event> {
        let tx = self.conn.transaction()?;
        let rows = tx
            .execute(
                "UPDATE jobs SET status = ?1, available_at = ?2, lease_owner = NULL, lease_expires_at = NULL,
                    last_error = ?3, finished_at = ?4, updated_at = ?5
                 WHERE id = ?6 AND status = ?7 AND lease_owner = ?8",
                params![
                    job.status.as_str(),
                    fmt_time(job.available_at),
                    job.last_error,
                    fmt_opt_time(job.finished_at),
                    fmt_time(job.updated_at),
                    job.id,
                    JobStatus::Running.as_str(),
                    expected_lease_owner,
                ],
            )
            .map_err(|error| AppError::Invalid(format!("update job: {error}")))?;
        if rows != 1 {
            return Err(AppError::Conflict(format!("job lease is no longer owned by {expected_lease_owner:?}")));
        }
        let event = insert_event(&tx, event)?;
        tx.commit()?;
        Ok(event)
    }

    pub(super) fn wake_jobs(&mut self, job_type: String, now: DateTime<Utc>) -> AppResult<()> {
        self.conn
            .execute(
                "UPDATE jobs SET available_at = ?1, updated_at = ?1 WHERE type = ?2 AND status = ?3",
                params![fmt_time(now), job_type, JobStatus::Waiting.as_str()],
            )
            .map_err(|error| AppError::Invalid(format!("wake waiting jobs: {error}")))?;
        Ok(())
    }
}
