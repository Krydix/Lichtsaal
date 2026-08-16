package sqlite

import (
	"context"
	"database/sql"
	"errors"
	"fmt"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

const downloadSelect = `SELECT id, request_id, candidate_id, engine, state, info_hash, name,
	total_bytes, completed_bytes, download_rate, upload_rate, peers, seeders, error,
	download_path, metainfo, added_at, COALESCE(started_at, ''), COALESCE(completed_at, ''), updated_at
	FROM downloads`

func (s *Store) CreateDownload(ctx context.Context, download app.Download) (app.Download, error) {
	metainfo, err := s.secrets.seal("download:metainfo:"+download.ID, string(download.Metainfo))
	if err != nil {
		return app.Download{}, err
	}
	_, err = s.db.ExecContext(ctx, `INSERT INTO downloads(
		id, request_id, candidate_id, engine, state, info_hash, name, total_bytes,
		completed_bytes, download_rate, upload_rate, peers, seeders, error, download_path,
		metainfo, added_at, started_at, completed_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(request_id) DO NOTHING`, download.ID, download.RequestID, download.CandidateID,
		download.Engine, download.State, download.InfoHash, download.Name, download.TotalBytes,
		download.CompletedBytes, download.DownloadRate, download.UploadRate, download.Peers,
		download.Seeders, download.Error, download.DownloadPath, metainfo, formatTime(download.AddedAt),
		nullableTime(download.StartedAt), nullableTime(download.CompletedAt), formatTime(download.UpdatedAt))
	if err != nil {
		return app.Download{}, fmt.Errorf("create download: %w", err)
	}
	return s.GetDownloadForRequest(ctx, download.RequestID)
}

func (s *Store) UpdateDownload(ctx context.Context, download app.Download, files []app.DownloadFile) error {
	metainfo, err := s.secrets.seal("download:metainfo:"+download.ID, string(download.Metainfo))
	if err != nil {
		return err
	}
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE downloads SET state = ?, info_hash = ?, name = ?,
		total_bytes = ?, completed_bytes = ?, download_rate = ?, upload_rate = ?, peers = ?,
		seeders = ?, error = ?, download_path = ?, metainfo = ?, started_at = ?, completed_at = ?,
		updated_at = ? WHERE id = ? AND (state NOT IN (?, ?) OR state = ?)`, download.State, download.InfoHash, download.Name,
		download.TotalBytes, download.CompletedBytes, download.DownloadRate, download.UploadRate,
		download.Peers, download.Seeders, download.Error, download.DownloadPath, metainfo,
		nullableTime(download.StartedAt), nullableTime(download.CompletedAt), formatTime(download.UpdatedAt),
		download.ID, app.DownloadStateCancelled, app.DownloadStateFailed, download.State)
	if err != nil {
		return fmt.Errorf("update download: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return err
	}
	if rows != 1 {
		var exists int
		if err := tx.QueryRowContext(ctx, `SELECT COUNT(*) FROM downloads WHERE id = ?`, download.ID).Scan(&exists); err != nil {
			return err
		}
		if exists == 0 {
			return app.ErrNotFound
		}
		return fmt.Errorf("%w: download is already terminal", app.ErrConflict)
	}
	if files != nil {
		for _, file := range files {
			if _, err := tx.ExecContext(ctx, `INSERT INTO download_files(
				id, download_id, path, length, completed_bytes, selected
			) VALUES(?, ?, ?, ?, ?, ?)
			ON CONFLICT(id) DO UPDATE SET path = excluded.path, length = excluded.length,
				completed_bytes = excluded.completed_bytes, selected = excluded.selected`,
				file.ID, download.ID, file.Path, file.Length,
				file.CompletedBytes, file.Selected); err != nil {
				return fmt.Errorf("save download file: %w", err)
			}
		}
	}
	return tx.Commit()
}

func (s *Store) GetDownload(ctx context.Context, id string) (app.Download, error) {
	download, err := s.scanDownload(s.db.QueryRowContext(ctx, downloadSelect+` WHERE id = ?`, id))
	if err != nil {
		return app.Download{}, err
	}
	download.Files, err = s.downloadFiles(ctx, download.ID)
	return download, err
}

func (s *Store) GetDownloadForRequest(ctx context.Context, requestID string) (app.Download, error) {
	download, err := s.scanDownload(s.db.QueryRowContext(ctx, downloadSelect+` WHERE request_id = ?`, requestID))
	if err != nil {
		return app.Download{}, err
	}
	download.Files, err = s.downloadFiles(ctx, download.ID)
	return download, err
}

func (s *Store) ListDownloads(ctx context.Context, requestID string, limit int) ([]app.Download, error) {
	query := downloadSelect
	arguments := make([]any, 0, 2)
	if requestID != "" {
		query += ` WHERE request_id = ?`
		arguments = append(arguments, requestID)
	}
	query += ` ORDER BY added_at DESC, id DESC LIMIT ?`
	arguments = append(arguments, limit)
	rows, err := s.db.QueryContext(ctx, query, arguments...)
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

func (s *Store) ListResumableDownloads(ctx context.Context) ([]app.Download, error) {
	rows, err := s.db.QueryContext(ctx, downloadSelect+` WHERE state IN (?, ?, ?, ?)
		ORDER BY added_at, id`, app.DownloadStateFetchingMetadata, app.DownloadStateDownloading,
		app.DownloadStatePausedVPN, app.DownloadStateCompleted)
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

func (s *Store) scanDownload(row scanner) (app.Download, error) {
	var download app.Download
	var metainfo, addedAt, startedAt, completedAt, updatedAt string
	err := row.Scan(&download.ID, &download.RequestID, &download.CandidateID, &download.Engine,
		&download.State, &download.InfoHash, &download.Name, &download.TotalBytes,
		&download.CompletedBytes, &download.DownloadRate, &download.UploadRate, &download.Peers,
		&download.Seeders, &download.Error, &download.DownloadPath, &metainfo, &addedAt,
		&startedAt, &completedAt, &updatedAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.Download{}, app.ErrNotFound
	}
	if err != nil {
		return app.Download{}, err
	}
	plain, err := s.secrets.open("download:metainfo:"+download.ID, metainfo)
	if err != nil {
		return app.Download{}, err
	}
	download.Metainfo = []byte(plain)
	download.AddedAt, err = parseTime(addedAt)
	if err != nil {
		return app.Download{}, err
	}
	download.UpdatedAt, err = parseTime(updatedAt)
	if err != nil {
		return app.Download{}, err
	}
	if startedAt != "" {
		value, parseErr := parseTime(startedAt)
		if parseErr != nil {
			return app.Download{}, parseErr
		}
		download.StartedAt = &value
	}
	if completedAt != "" {
		value, parseErr := parseTime(completedAt)
		if parseErr != nil {
			return app.Download{}, parseErr
		}
		download.CompletedAt = &value
	}
	if download.TotalBytes > 0 {
		download.Progress = float64(download.CompletedBytes) / float64(download.TotalBytes)
		if download.Progress > 1 {
			download.Progress = 1
		}
	}
	return download, nil
}

func (s *Store) downloadFiles(ctx context.Context, downloadID string) ([]app.DownloadFile, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT id, download_id, path, length, completed_bytes, selected
		FROM download_files WHERE download_id = ? ORDER BY path`, downloadID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.DownloadFile, 0)
	for rows.Next() {
		var file app.DownloadFile
		if err := rows.Scan(&file.ID, &file.DownloadID, &file.Path, &file.Length,
			&file.CompletedBytes, &file.Selected); err != nil {
			return nil, err
		}
		result = append(result, file)
	}
	return result, rows.Err()
}
