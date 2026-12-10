use rusqlite::{Connection, Row, params, params_from_iter};

use super::*;

pub(super) const DOWNLOAD_SELECT: &str = "SELECT id, request_id, candidate_id, engine, state, info_hash, name,
    total_bytes, completed_bytes, download_rate, upload_rate, peers, seeders, error, download_path, metainfo,
    added_at, started_at, completed_at, updated_at FROM downloads";

fn metainfo_purpose(download_id: &str) -> String {
    format!("download:metainfo:{download_id}")
}

pub(super) fn download_from_row(secrets: &SecretBox, row: &Row<'_>) -> AppResult<Download> {
    let id: String = row.get(0)?;
    let metainfo = secrets.open_value(&metainfo_purpose(&id), &row.get::<_, String>(15)?)?;
    let total_bytes: i64 = row.get(7)?;
    let completed_bytes: i64 = row.get(8)?;
    let progress = if total_bytes > 0 { (completed_bytes as f64 / total_bytes as f64).min(1.0) } else { 0.0 };
    Ok(Download {
        id,
        request_id: row.get(1)?,
        candidate_id: row.get(2)?,
        engine: row.get(3)?,
        state: DownloadState::parse(&row.get::<_, String>(4)?)?,
        info_hash: row.get(5)?,
        name: row.get(6)?,
        total_bytes,
        completed_bytes,
        progress,
        download_rate: row.get(9)?,
        upload_rate: row.get(10)?,
        peers: row.get(11)?,
        seeders: row.get(12)?,
        error: row.get(13)?,
        files: Vec::new(),
        download_path: row.get(14)?,
        metainfo,
        added_at: parse_time(&row.get::<_, String>(16)?)?,
        started_at: parse_opt_time(row.get(17)?)?,
        completed_at: parse_opt_time(row.get(18)?)?,
        updated_at: parse_time(&row.get::<_, String>(19)?)?,
    })
}

fn download_files(conn: &Connection, download_id: &str) -> AppResult<Vec<DownloadFile>> {
    query_all(
        conn,
        "SELECT id, download_id, path, length, completed_bytes, selected FROM download_files
         WHERE download_id = ?1 ORDER BY path",
        [download_id],
        |row| {
            Ok(DownloadFile {
                id: row.get(0)?,
                download_id: row.get(1)?,
                path: row.get(2)?,
                length: row.get(3)?,
                completed_bytes: row.get(4)?,
                selected: row.get(5)?,
            })
        },
    )
}

impl Db {
    pub(super) fn downloads_where(
        &self,
        clause: &str,
        values: Vec<rusqlite::types::Value>,
    ) -> AppResult<Vec<Download>> {
        let secrets = &self.secrets;
        let mut downloads = query_all(&self.conn, &format!("{DOWNLOAD_SELECT} {clause}"), params_from_iter(values), |row| {
            download_from_row(secrets, row)
        })?;
        for download in &mut downloads {
            download.files = download_files(&self.conn, &download.id)?;
        }
        Ok(downloads)
    }

    fn one_download(&self, clause: &str, value: String) -> AppResult<Download> {
        self.downloads_where(clause, vec![value.into()])?.into_iter().next().ok_or(AppError::NotFound)
    }

    pub(super) fn create_download(&mut self, download: Download) -> AppResult<Download> {
        let metainfo = self.secrets.seal(&metainfo_purpose(&download.id), &download.metainfo)?;
        self.conn
            .execute(
                "INSERT INTO downloads(
                    id, request_id, candidate_id, engine, state, info_hash, name, total_bytes, completed_bytes,
                    download_rate, upload_rate, peers, seeders, error, download_path, metainfo, added_at,
                    started_at, completed_at, updated_at
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                 ON CONFLICT(request_id) DO NOTHING",
                params![
                    download.id,
                    download.request_id,
                    download.candidate_id,
                    download.engine,
                    download.state.as_str(),
                    download.info_hash,
                    download.name,
                    download.total_bytes,
                    download.completed_bytes,
                    download.download_rate,
                    download.upload_rate,
                    download.peers,
                    download.seeders,
                    download.error,
                    download.download_path,
                    metainfo,
                    fmt_time(download.added_at),
                    fmt_opt_time(download.started_at),
                    fmt_opt_time(download.completed_at),
                    fmt_time(download.updated_at),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("create download: {error}")))?;
        self.get_download_for_request(download.request_id)
    }

    pub(super) fn update_download(&mut self, download: Download, files: Option<Vec<DownloadFile>>) -> AppResult<()> {
        let metainfo = self.secrets.seal(&metainfo_purpose(&download.id), &download.metainfo)?;
        let tx = self.conn.transaction()?;
        // A cancelled or failed download is terminal: a stale progress
        // snapshot must never resurrect it.
        let rows = tx
            .execute(
                "UPDATE downloads SET state = ?1, info_hash = ?2, name = ?3, total_bytes = ?4, completed_bytes = ?5,
                    download_rate = ?6, upload_rate = ?7, peers = ?8, seeders = ?9, error = ?10, download_path = ?11,
                    metainfo = ?12, started_at = ?13, completed_at = ?14, updated_at = ?15
                 WHERE id = ?16 AND (state NOT IN (?17, ?18) OR state = ?1)",
                params![
                    download.state.as_str(),
                    download.info_hash,
                    download.name,
                    download.total_bytes,
                    download.completed_bytes,
                    download.download_rate,
                    download.upload_rate,
                    download.peers,
                    download.seeders,
                    download.error,
                    download.download_path,
                    metainfo,
                    fmt_opt_time(download.started_at),
                    fmt_opt_time(download.completed_at),
                    fmt_time(download.updated_at),
                    download.id,
                    DownloadState::Cancelled.as_str(),
                    DownloadState::Failed.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("update download: {error}")))?;
        if rows != 1 {
            let exists: i64 =
                tx.query_row("SELECT COUNT(*) FROM downloads WHERE id = ?1", [&download.id], |row| row.get(0))?;
            if exists == 0 {
                return Err(AppError::NotFound);
            }
            return Err(AppError::conflict("download is already terminal"));
        }
        if let Some(files) = files {
            for file in files {
                tx.execute(
                    "INSERT INTO download_files(id, download_id, path, length, completed_bytes, selected)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET path = excluded.path, length = excluded.length,
                        completed_bytes = excluded.completed_bytes, selected = excluded.selected",
                    params![file.id, download.id, file.path, file.length, file.completed_bytes, file.selected],
                )
                .map_err(|error| AppError::Invalid(format!("save download file: {error}")))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn get_download(&mut self, id: String) -> AppResult<Download> {
        self.one_download("WHERE id = ?1", id)
    }

    pub(super) fn get_download_for_request(&mut self, request_id: String) -> AppResult<Download> {
        self.one_download("WHERE request_id = ?1", request_id)
    }

    pub(super) fn list_downloads(&mut self, request_id: String, limit: i64) -> AppResult<Vec<Download>> {
        if request_id.is_empty() {
            self.downloads_where("ORDER BY added_at DESC, id DESC LIMIT ?1", vec![limit.into()])
        } else {
            self.downloads_where(
                "WHERE request_id = ?1 ORDER BY added_at DESC, id DESC LIMIT ?2",
                vec![request_id.into(), limit.into()],
            )
        }
    }

    pub(super) fn list_resumable_downloads(&mut self) -> AppResult<Vec<Download>> {
        let states = DownloadState::RESUMABLE;
        self.downloads_where(
            &format!("WHERE state IN ({}) ORDER BY added_at, id", placeholders(states.len())),
            states.iter().map(|state| state.as_str().to_string().into()).collect(),
        )
    }
}
