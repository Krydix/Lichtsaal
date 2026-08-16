package sqlite

import (
	"context"
	"database/sql"
	"errors"
	"fmt"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

const mediaImportSelect = `SELECT id, request_id, download_id, state, mode, error,
	library_root, created_at, COALESCE(completed_at, ''), updated_at FROM media_imports`

func (s *Store) CreateMediaImport(ctx context.Context, mediaImport app.MediaImport) (app.MediaImport, error) {
	_, err := s.db.ExecContext(ctx, `INSERT INTO media_imports(
		id, request_id, download_id, state, mode, error, library_root, created_at, completed_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(download_id) DO NOTHING`, mediaImport.ID, mediaImport.RequestID, mediaImport.DownloadID,
		mediaImport.State, mediaImport.Mode, mediaImport.Error, mediaImport.LibraryRoot,
		formatTime(mediaImport.CreatedAt), nullableTime(mediaImport.CompletedAt), formatTime(mediaImport.UpdatedAt))
	if err != nil {
		return app.MediaImport{}, fmt.Errorf("create media import: %w", err)
	}
	return s.GetMediaImportForDownload(ctx, mediaImport.DownloadID)
}

func (s *Store) UpdateMediaImport(ctx context.Context, mediaImport app.MediaImport, files []app.ImportFile) error {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE media_imports SET state = ?, mode = ?, error = ?,
		library_root = ?, completed_at = ?, updated_at = ?
		WHERE id = ? AND (state IN (?, ?) OR state = ?)`, mediaImport.State, mediaImport.Mode,
		mediaImport.Error, mediaImport.LibraryRoot, nullableTime(mediaImport.CompletedAt),
		formatTime(mediaImport.UpdatedAt), mediaImport.ID, app.ImportStateVerifying,
		app.ImportStateImporting, mediaImport.State)
	if err != nil {
		return fmt.Errorf("update media import: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return err
	}
	if rows != 1 {
		var exists int
		if err := tx.QueryRowContext(ctx, `SELECT COUNT(*) FROM media_imports WHERE id = ?`, mediaImport.ID).Scan(&exists); err != nil {
			return err
		}
		if exists == 0 {
			return app.ErrNotFound
		}
		return fmt.Errorf("%w: media import is already terminal", app.ErrConflict)
	}
	if files != nil {
		if _, err := tx.ExecContext(ctx, `DELETE FROM media_import_files WHERE import_id = ?`, mediaImport.ID); err != nil {
			return fmt.Errorf("replace media import files: %w", err)
		}
		for _, file := range files {
			if _, err := tx.ExecContext(ctx, `INSERT INTO media_import_files(
				id, import_id, download_file_id, relative_path, source_path, destination_path,
				length, sha256, verified, linked, transfer_mode
			) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`, file.ID, mediaImport.ID,
				file.DownloadFileID, file.RelativePath, file.SourcePath, file.DestinationPath,
				file.Length, file.SHA256, file.Verified, file.Linked, file.TransferMode); err != nil {
				return fmt.Errorf("save media import file: %w", err)
			}
		}
	}
	return tx.Commit()
}

func (s *Store) GetMediaImport(ctx context.Context, id string) (app.MediaImport, error) {
	mediaImport, err := scanMediaImport(s.db.QueryRowContext(ctx, mediaImportSelect+` WHERE id = ?`, id))
	if err != nil {
		return app.MediaImport{}, err
	}
	mediaImport.Files, err = s.mediaImportFiles(ctx, mediaImport.ID)
	return mediaImport, err
}

func (s *Store) GetMediaImportForDownload(ctx context.Context, downloadID string) (app.MediaImport, error) {
	mediaImport, err := scanMediaImport(s.db.QueryRowContext(ctx, mediaImportSelect+` WHERE download_id = ?`, downloadID))
	if err != nil {
		return app.MediaImport{}, err
	}
	mediaImport.Files, err = s.mediaImportFiles(ctx, mediaImport.ID)
	return mediaImport, err
}

func (s *Store) ListMediaImports(ctx context.Context, requestID string, limit int) ([]app.MediaImport, error) {
	query := mediaImportSelect
	arguments := make([]any, 0, 2)
	if requestID != "" {
		query += ` WHERE request_id = ?`
		arguments = append(arguments, requestID)
	}
	query += ` ORDER BY created_at DESC, id DESC LIMIT ?`
	arguments = append(arguments, limit)
	rows, err := s.db.QueryContext(ctx, query, arguments...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.MediaImport, 0)
	for rows.Next() {
		mediaImport, err := scanMediaImport(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, mediaImport)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	for index := range result {
		result[index].Files, err = s.mediaImportFiles(ctx, result[index].ID)
		if err != nil {
			return nil, err
		}
	}
	return result, nil
}

func (s *Store) ListImportableDownloads(ctx context.Context) ([]app.Download, error) {
	rows, err := s.db.QueryContext(ctx, downloadSelect+`
		WHERE downloads.state = ?
		AND EXISTS (SELECT 1 FROM media_requests
			WHERE media_requests.id = downloads.request_id AND media_requests.status IN (?, ?))
		AND (NOT EXISTS (SELECT 1 FROM media_imports WHERE media_imports.download_id = downloads.id)
			OR EXISTS (SELECT 1 FROM media_imports WHERE media_imports.download_id = downloads.id
				AND media_imports.state IN (?, ?, ?)))
		ORDER BY downloads.completed_at, downloads.id`, app.DownloadStateCompleted,
		app.RequestStatusVerifying, app.RequestStatusImporting, app.ImportStateVerifying,
		app.ImportStateImporting, app.ImportStateCompleted)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.Download, 0)
	for rows.Next() {
		download, err := s.scanDownload(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, download)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	for index := range result {
		result[index].Files, err = s.downloadFiles(ctx, result[index].ID)
		if err != nil {
			return nil, err
		}
	}
	return result, nil
}

func scanMediaImport(row scanner) (app.MediaImport, error) {
	var mediaImport app.MediaImport
	var createdAt, completedAt, updatedAt string
	err := row.Scan(&mediaImport.ID, &mediaImport.RequestID, &mediaImport.DownloadID,
		&mediaImport.State, &mediaImport.Mode, &mediaImport.Error, &mediaImport.LibraryRoot,
		&createdAt, &completedAt, &updatedAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.MediaImport{}, app.ErrNotFound
	}
	if err != nil {
		return app.MediaImport{}, err
	}
	mediaImport.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.MediaImport{}, err
	}
	mediaImport.UpdatedAt, err = parseTime(updatedAt)
	if err != nil {
		return app.MediaImport{}, err
	}
	if completedAt != "" {
		value, parseErr := parseTime(completedAt)
		if parseErr != nil {
			return app.MediaImport{}, parseErr
		}
		mediaImport.CompletedAt = &value
	}
	return mediaImport, nil
}

func (s *Store) mediaImportFiles(ctx context.Context, importID string) ([]app.ImportFile, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT id, import_id, download_file_id, relative_path,
		source_path, destination_path, length, sha256, verified, linked, transfer_mode
		FROM media_import_files WHERE import_id = ? ORDER BY relative_path`, importID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.ImportFile, 0)
	for rows.Next() {
		var file app.ImportFile
		if err := rows.Scan(&file.ID, &file.ImportID, &file.DownloadFileID, &file.RelativePath,
			&file.SourcePath, &file.DestinationPath, &file.Length, &file.SHA256,
			&file.Verified, &file.Linked, &file.TransferMode); err != nil {
			return nil, err
		}
		result = append(result, file)
	}
	return result, rows.Err()
}
