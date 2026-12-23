use rusqlite::{Connection, Row, params, params_from_iter};

use super::*;

pub(super) const IMPORT_SELECT: &str = "SELECT id, request_id, download_id, state, mode, error, library_root,
    created_at, completed_at, updated_at FROM media_imports";

pub(super) fn import_from_row(row: &Row<'_>) -> AppResult<MediaImport> {
    Ok(MediaImport {
        id: row.get(0)?,
        request_id: row.get(1)?,
        download_id: row.get(2)?,
        state: ImportState::parse(&row.get::<_, String>(3)?)?,
        mode: row.get(4)?,
        error: row.get(5)?,
        files: Vec::new(),
        library_root: row.get(6)?,
        created_at: parse_time(&row.get::<_, String>(7)?)?,
        completed_at: parse_opt_time(row.get(8)?)?,
        updated_at: parse_time(&row.get::<_, String>(9)?)?,
    })
}

fn import_files(conn: &Connection, import_id: &str) -> AppResult<Vec<ImportFile>> {
    query_all(
        conn,
        "SELECT id, import_id, download_file_id, relative_path, source_path, destination_path, length, sha256,
                verified, linked, transfer_mode
         FROM media_import_files WHERE import_id = ?1 ORDER BY relative_path",
        [import_id],
        |row| {
            Ok(ImportFile {
                id: row.get(0)?,
                import_id: row.get(1)?,
                download_file_id: row.get(2)?,
                relative_path: row.get(3)?,
                source_path: row.get(4)?,
                destination_path: row.get(5)?,
                length: row.get(6)?,
                sha256: row.get(7)?,
                verified: row.get(8)?,
                linked: row.get(9)?,
                transfer_mode: row.get(10)?,
            })
        },
    )
}

impl Db {
    fn imports_where(&self, clause: &str, values: Vec<rusqlite::types::Value>, with_files: bool) -> AppResult<Vec<MediaImport>> {
        let mut imports =
            query_all(&self.conn, &format!("{IMPORT_SELECT} {clause}"), params_from_iter(values), import_from_row)?;
        if with_files {
            for media_import in &mut imports {
                media_import.files = import_files(&self.conn, &media_import.id)?;
            }
        }
        Ok(imports)
    }

    pub(super) fn create_media_import(&mut self, media_import: MediaImport) -> AppResult<MediaImport> {
        self.conn
            .execute(
                "INSERT INTO media_imports(id, request_id, download_id, state, mode, error, library_root, created_at,
                    completed_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(download_id) DO NOTHING",
                params![
                    media_import.id,
                    media_import.request_id,
                    media_import.download_id,
                    media_import.state.as_str(),
                    media_import.mode,
                    media_import.error,
                    media_import.library_root,
                    fmt_time(media_import.created_at),
                    fmt_opt_time(media_import.completed_at),
                    fmt_time(media_import.updated_at),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("create media import: {error}")))?;
        self.get_media_import_for_download(media_import.download_id)
    }

    pub(super) fn update_media_import(&mut self, media_import: MediaImport, files: Option<Vec<ImportFile>>) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        // Only an in-flight import may change state; re-asserting the current
        // terminal state is an idempotent no-op update.
        let rows = tx
            .execute(
                "UPDATE media_imports SET state = ?1, mode = ?2, error = ?3, library_root = ?4, completed_at = ?5,
                    updated_at = ?6
                 WHERE id = ?7 AND (state IN (?8, ?9) OR state = ?1)",
                params![
                    media_import.state.as_str(),
                    media_import.mode,
                    media_import.error,
                    media_import.library_root,
                    fmt_opt_time(media_import.completed_at),
                    fmt_time(media_import.updated_at),
                    media_import.id,
                    ImportState::Verifying.as_str(),
                    ImportState::Importing.as_str(),
                ],
            )
            .map_err(|error| AppError::Invalid(format!("update media import: {error}")))?;
        if rows != 1 {
            let exists: i64 =
                tx.query_row("SELECT COUNT(*) FROM media_imports WHERE id = ?1", [&media_import.id], |row| row.get(0))?;
            if exists == 0 {
                return Err(AppError::NotFound);
            }
            return Err(AppError::conflict("media import is already terminal"));
        }
        if let Some(files) = files {
            tx.execute("DELETE FROM media_import_files WHERE import_id = ?1", [&media_import.id])
                .map_err(|error| AppError::Invalid(format!("replace media import files: {error}")))?;
            for file in files {
                tx.execute(
                    "INSERT INTO media_import_files(id, import_id, download_file_id, relative_path, source_path,
                        destination_path, length, sha256, verified, linked, transfer_mode)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        file.id,
                        media_import.id,
                        file.download_file_id,
                        file.relative_path,
                        file.source_path,
                        file.destination_path,
                        file.length,
                        file.sha256,
                        file.verified,
                        file.linked,
                        file.transfer_mode,
                    ],
                )
                .map_err(|error| AppError::Invalid(format!("save media import file: {error}")))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn get_media_import(&mut self, id: String) -> AppResult<MediaImport> {
        self.imports_where("WHERE id = ?1", vec![id.into()], true)?.into_iter().next().ok_or(AppError::NotFound)
    }

    pub(super) fn get_media_import_for_download(&mut self, download_id: String) -> AppResult<MediaImport> {
        self.imports_where("WHERE download_id = ?1", vec![download_id.into()], true)?
            .into_iter()
            .next()
            .ok_or(AppError::NotFound)
    }

    pub(super) fn list_media_imports(&mut self, request_id: String, limit: i64) -> AppResult<Vec<MediaImport>> {
        if request_id.is_empty() {
            self.imports_where(&newest_active_first("media_imports", "request_id", "created_at"), vec![limit.into()], true)
        } else {
            self.imports_where(
                "WHERE request_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
                vec![request_id.into(), limit.into()],
                true,
            )
        }
    }

    /// Completed downloads whose request still waits for verification or
    /// import, including imports interrupted by a restart.
    pub(super) fn list_importable_downloads(&mut self) -> AppResult<Vec<Download>> {
        self.downloads_where(
            "WHERE downloads.state = ?1
               AND EXISTS (SELECT 1 FROM media_requests
                   WHERE media_requests.id = downloads.request_id AND media_requests.status IN (?2, ?3))
               AND (NOT EXISTS (SELECT 1 FROM media_imports WHERE media_imports.download_id = downloads.id)
                   OR EXISTS (SELECT 1 FROM media_imports WHERE media_imports.download_id = downloads.id
                       AND media_imports.state IN (?4, ?5, ?6)))
             ORDER BY downloads.completed_at, downloads.id",
            vec![
                DownloadState::Completed.as_str().to_string().into(),
                RequestStatus::Verifying.as_str().to_string().into(),
                RequestStatus::Importing.as_str().to_string().into(),
                ImportState::Verifying.as_str().to_string().into(),
                ImportState::Importing.as_str().to_string().into(),
                ImportState::Completed.as_str().to_string().into(),
            ],
        )
    }

    /// Completed imports that have no library scan record yet.
    pub(super) fn list_kodi_scan_candidates(&mut self) -> AppResult<Vec<MediaImport>> {
        self.imports_where(
            "WHERE media_imports.state = ?1
               AND EXISTS (SELECT 1 FROM media_requests WHERE media_requests.id = media_imports.request_id
                   AND media_requests.status IN (?2, ?3))
               AND NOT EXISTS (SELECT 1 FROM kodi_scans WHERE kodi_scans.import_id = media_imports.id)
             ORDER BY media_imports.completed_at, media_imports.id",
            vec![
                ImportState::Completed.as_str().to_string().into(),
                RequestStatus::KodiScanning.as_str().to_string().into(),
                RequestStatus::Seeding.as_str().to_string().into(),
            ],
            false,
        )
    }
}
