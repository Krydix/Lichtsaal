package sqlite

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

const kodiScanSelect = `SELECT id, request_id, import_id, state, attempts, available_at,
	COALESCE(lease_owner, ''), COALESCE(lease_expires_at, ''), last_error, kodi_item_type,
	kodi_item_id, created_at, COALESCE(scan_started_at, ''), COALESCE(completed_at, ''), updated_at
	FROM kodi_scans`

func (s *Store) CreateKodiScan(ctx context.Context, scan app.KodiScan, event events.Event) (app.KodiScan, events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return app.KodiScan{}, events.Event{}, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `INSERT INTO kodi_scans(
		id, request_id, import_id, state, attempts, available_at, last_error, kodi_item_type,
		kodi_item_id, created_at, scan_started_at, completed_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(import_id) DO NOTHING`, scan.ID, scan.RequestID, scan.ImportID, scan.State,
		scan.Attempts, formatTime(scan.AvailableAt), scan.LastError, scan.KodiItemType,
		scan.KodiItemID, formatTime(scan.CreatedAt), nullableTime(scan.ScanStartedAt),
		nullableTime(scan.CompletedAt), formatTime(scan.UpdatedAt))
	if err != nil {
		return app.KodiScan{}, events.Event{}, fmt.Errorf("create Kodi scan: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return app.KodiScan{}, events.Event{}, err
	}
	if rows == 0 {
		existing, getErr := scanKodiScan(tx.QueryRowContext(ctx, kodiScanSelect+` WHERE import_id = ?`, scan.ImportID))
		return existing, events.Event{}, getErr
	}
	storedEvent, err := insertOutboxEvent(ctx, tx, event)
	if err != nil {
		return app.KodiScan{}, events.Event{}, fmt.Errorf("create Kodi scan event: %w", err)
	}
	if err := tx.Commit(); err != nil {
		return app.KodiScan{}, events.Event{}, err
	}
	return scan, storedEvent, nil
}

func (s *Store) ClaimKodiScan(ctx context.Context, workerID string, now, leaseExpiresAt time.Time) (app.KodiScan, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return app.KodiScan{}, err
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, `UPDATE kodi_scans SET
		state = CASE WHEN scan_started_at IS NULL THEN ? ELSE ? END,
		available_at = ?, lease_owner = NULL, lease_expires_at = NULL,
		last_error = CASE WHEN last_error = '' THEN 'Kodi worker lease expired; recovered' ELSE last_error END,
		updated_at = ? WHERE state = ? AND lease_expires_at < ?`, app.KodiScanStatePending,
		app.KodiScanStateReconciling, formatTime(now), formatTime(now), app.KodiScanStateRunning,
		formatTime(now)); err != nil {
		return app.KodiScan{}, fmt.Errorf("recover expired Kodi scans: %w", err)
	}
	var id string
	err = tx.QueryRowContext(ctx, `SELECT id FROM kodi_scans
		WHERE state IN (?, ?) AND available_at <= ? ORDER BY available_at, created_at, id LIMIT 1`,
		app.KodiScanStatePending, app.KodiScanStateReconciling, formatTime(now)).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return app.KodiScan{}, app.ErrNotFound
	}
	if err != nil {
		return app.KodiScan{}, err
	}
	result, err := tx.ExecContext(ctx, `UPDATE kodi_scans SET state = ?, attempts = attempts + 1,
		lease_owner = ?, lease_expires_at = ?, updated_at = ?
		WHERE id = ? AND state IN (?, ?)`, app.KodiScanStateRunning, workerID,
		formatTime(leaseExpiresAt), formatTime(now), id, app.KodiScanStatePending,
		app.KodiScanStateReconciling)
	if err != nil {
		return app.KodiScan{}, fmt.Errorf("claim Kodi scan: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil || rows != 1 {
		if err != nil {
			return app.KodiScan{}, err
		}
		return app.KodiScan{}, app.ErrConflict
	}
	scan, err := scanKodiScan(tx.QueryRowContext(ctx, kodiScanSelect+` WHERE id = ?`, id))
	if err != nil {
		return app.KodiScan{}, err
	}
	if err := tx.Commit(); err != nil {
		return app.KodiScan{}, err
	}
	return scan, nil
}

func (s *Store) UpdateKodiScan(ctx context.Context, scan app.KodiScan, expectedWorker string, event events.Event) (events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return events.Event{}, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE kodi_scans SET state = ?, available_at = ?,
		lease_owner = NULL, lease_expires_at = NULL, last_error = ?, kodi_item_type = ?,
		kodi_item_id = ?, scan_started_at = ?, completed_at = ?, updated_at = ?
		WHERE id = ? AND state = ? AND lease_owner = ?`, scan.State, formatTime(scan.AvailableAt),
		scan.LastError, scan.KodiItemType, scan.KodiItemID, nullableTime(scan.ScanStartedAt),
		nullableTime(scan.CompletedAt), formatTime(scan.UpdatedAt), scan.ID,
		app.KodiScanStateRunning, expectedWorker)
	if err != nil {
		return events.Event{}, fmt.Errorf("update Kodi scan: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return events.Event{}, err
	}
	if rows != 1 {
		return events.Event{}, fmt.Errorf("%w: Kodi scan lease is no longer owned by %q", app.ErrConflict, expectedWorker)
	}
	storedEvent, err := insertOutboxEvent(ctx, tx, event)
	if err != nil {
		return events.Event{}, err
	}
	if err := tx.Commit(); err != nil {
		return events.Event{}, err
	}
	return storedEvent, nil
}

func (s *Store) GetKodiScan(ctx context.Context, id string) (app.KodiScan, error) {
	return scanKodiScan(s.db.QueryRowContext(ctx, kodiScanSelect+` WHERE id = ?`, id))
}

func (s *Store) ListKodiScans(ctx context.Context, requestID string, limit int) ([]app.KodiScan, error) {
	query := kodiScanSelect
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
	result := make([]app.KodiScan, 0)
	for rows.Next() {
		scan, err := scanKodiScan(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, scan)
	}
	return result, rows.Err()
}

func (s *Store) ListKodiScanCandidates(ctx context.Context) ([]app.MediaImport, error) {
	rows, err := s.db.QueryContext(ctx, mediaImportSelect+`
		WHERE media_imports.state = ?
		AND EXISTS (SELECT 1 FROM media_requests WHERE media_requests.id = media_imports.request_id
			AND media_requests.status IN (?, ?))
		AND NOT EXISTS (SELECT 1 FROM kodi_scans WHERE kodi_scans.import_id = media_imports.id)
		ORDER BY media_imports.completed_at, media_imports.id`, app.ImportStateCompleted,
		app.RequestStatusKodiScanning, app.RequestStatusSeeding)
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
	return result, rows.Err()
}

func (s *Store) ListKodiScansForReconciliation(ctx context.Context) ([]app.KodiScan, error) {
	rows, err := s.db.QueryContext(ctx, kodiScanSelect+`
		WHERE kodi_scans.state = ?
		AND EXISTS (SELECT 1 FROM media_requests WHERE media_requests.id = kodi_scans.request_id
			AND media_requests.status IN (?, ?))
		ORDER BY kodi_scans.completed_at, kodi_scans.id`, app.KodiScanStateCompleted,
		app.RequestStatusKodiScanning, app.RequestStatusSeeding)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.KodiScan, 0)
	for rows.Next() {
		scan, err := scanKodiScan(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, scan)
	}
	return result, rows.Err()
}

func scanKodiScan(row scanner) (app.KodiScan, error) {
	var scan app.KodiScan
	var availableAt, leaseExpiresAt, createdAt, scanStartedAt, completedAt, updatedAt string
	err := row.Scan(&scan.ID, &scan.RequestID, &scan.ImportID, &scan.State, &scan.Attempts,
		&availableAt, &scan.LeaseOwner, &leaseExpiresAt, &scan.LastError, &scan.KodiItemType,
		&scan.KodiItemID, &createdAt, &scanStartedAt, &completedAt, &updatedAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.KodiScan{}, app.ErrNotFound
	}
	if err != nil {
		return app.KodiScan{}, err
	}
	scan.AvailableAt, err = parseTime(availableAt)
	if err != nil {
		return app.KodiScan{}, err
	}
	scan.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.KodiScan{}, err
	}
	scan.UpdatedAt, err = parseTime(updatedAt)
	if err != nil {
		return app.KodiScan{}, err
	}
	if leaseExpiresAt != "" {
		value, parseErr := parseTime(leaseExpiresAt)
		if parseErr != nil {
			return app.KodiScan{}, parseErr
		}
		scan.LeaseExpiresAt = &value
	}
	if scanStartedAt != "" {
		value, parseErr := parseTime(scanStartedAt)
		if parseErr != nil {
			return app.KodiScan{}, parseErr
		}
		scan.ScanStartedAt = &value
	}
	if completedAt != "" {
		value, parseErr := parseTime(completedAt)
		if parseErr != nil {
			return app.KodiScan{}, parseErr
		}
		scan.CompletedAt = &value
	}
	return scan, nil
}
