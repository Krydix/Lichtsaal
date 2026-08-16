package sqlite

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	_ "modernc.org/sqlite"
)

type Store struct {
	db      *sql.DB
	secrets *secretBox
}

func Open(ctx context.Context, dataSource string) (*Store, error) {
	if strings.TrimSpace(dataSource) == "" {
		return nil, errors.New("SQLite data source is required")
	}
	secrets, err := openSecretBox(dataSource)
	if err != nil {
		return nil, err
	}
	db, err := sql.Open("sqlite", dataSource)
	if err != nil {
		return nil, fmt.Errorf("open SQLite: %w", err)
	}
	db.SetMaxOpenConns(1)
	store := &Store{db: db, secrets: secrets}
	if err := store.migrate(ctx); err != nil {
		db.Close()
		return nil, err
	}
	return store, nil
}

func (s *Store) Close() error { return s.db.Close() }

func (s *Store) migrate(ctx context.Context) error {
	for _, pragma := range []string{
		`PRAGMA foreign_keys = ON`,
		`PRAGMA journal_mode = WAL`,
		`PRAGMA busy_timeout = 5000`,
	} {
		if _, err := s.db.ExecContext(ctx, pragma); err != nil {
			return fmt.Errorf("configure SQLite: %w", err)
		}
	}

	statements := []string{
		`CREATE TABLE IF NOT EXISTS schema_migrations (
			version INTEGER PRIMARY KEY,
			applied_at TEXT NOT NULL
		)`,
		`CREATE TABLE IF NOT EXISTS media_requests (
			id TEXT PRIMARY KEY,
			media_source TEXT NOT NULL,
			media_type TEXT NOT NULL,
			media_id TEXT NOT NULL,
			title TEXT NOT NULL,
			scope_kind TEXT NOT NULL,
			season INTEGER,
			episode INTEGER,
			quality_profile TEXT NOT NULL,
			status TEXT NOT NULL,
			requested_by TEXT NOT NULL,
			idempotency_key TEXT,
			correlation_id TEXT,
			selected_release_id TEXT,
			error TEXT NOT NULL DEFAULT '',
			created_at TEXT NOT NULL,
			updated_at TEXT NOT NULL
		)`,
		`CREATE UNIQUE INDEX IF NOT EXISTS media_requests_idempotency_key
			ON media_requests(idempotency_key) WHERE idempotency_key IS NOT NULL AND idempotency_key <> ''`,
		`CREATE INDEX IF NOT EXISTS media_requests_status_updated
			ON media_requests(status, updated_at DESC)`,
		`CREATE TABLE IF NOT EXISTS outbox_events (
			sequence INTEGER PRIMARY KEY AUTOINCREMENT,
			id TEXT NOT NULL UNIQUE,
			type TEXT NOT NULL,
			aggregate_id TEXT NOT NULL,
			correlation_id TEXT,
			actor_id TEXT,
			occurred_at TEXT NOT NULL,
			payload BLOB NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS outbox_events_aggregate
			ON outbox_events(aggregate_id, sequence)`,
		`CREATE TABLE IF NOT EXISTS app_settings (
			key TEXT PRIMARY KEY,
			value TEXT NOT NULL,
			updated_at TEXT NOT NULL
		)`,
		`CREATE TABLE IF NOT EXISTS indexer_configurations (
			id TEXT PRIMARY KEY,
			name TEXT NOT NULL COLLATE NOCASE UNIQUE,
			type TEXT NOT NULL,
			base_url TEXT NOT NULL,
			api_key TEXT NOT NULL DEFAULT '',
			enabled INTEGER NOT NULL DEFAULT 1,
			created_at TEXT NOT NULL,
			updated_at TEXT NOT NULL
		)`,
		`CREATE TABLE IF NOT EXISTS release_searches (
			id TEXT PRIMARY KEY,
			request_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
			indexer_statuses BLOB NOT NULL,
			created_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS release_searches_request_created
			ON release_searches(request_id, created_at DESC)`,
		`CREATE TABLE IF NOT EXISTS release_candidates (
			id TEXT PRIMARY KEY,
			search_id TEXT NOT NULL REFERENCES release_searches(id) ON DELETE CASCADE,
			request_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
			position INTEGER NOT NULL,
			indexer_id TEXT NOT NULL,
			indexer_name TEXT NOT NULL,
			provider_id TEXT NOT NULL DEFAULT '',
			guid TEXT NOT NULL DEFAULT '',
			title TEXT NOT NULL,
			info_hash TEXT NOT NULL DEFAULT '',
			size INTEGER NOT NULL DEFAULT 0,
			seeders INTEGER NOT NULL DEFAULT 0,
			peers INTEGER NOT NULL DEFAULT 0,
			published_at TEXT,
			parsed BLOB NOT NULL,
			decision BLOB NOT NULL,
			link TEXT NOT NULL DEFAULT '',
			download_url TEXT NOT NULL DEFAULT '',
			created_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS release_candidates_search_position
			ON release_candidates(search_id, position)`,
		`CREATE TABLE IF NOT EXISTS jobs (
			id TEXT PRIMARY KEY,
			type TEXT NOT NULL,
			aggregate_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
			dedup_key TEXT NOT NULL UNIQUE,
			payload BLOB NOT NULL,
			status TEXT NOT NULL,
			priority INTEGER NOT NULL DEFAULT 0,
			attempts INTEGER NOT NULL DEFAULT 0,
			max_attempts INTEGER NOT NULL DEFAULT 5,
			available_at TEXT NOT NULL,
			lease_owner TEXT,
			lease_expires_at TEXT,
			last_error TEXT NOT NULL DEFAULT '',
			created_at TEXT NOT NULL,
			started_at TEXT,
			finished_at TEXT,
			updated_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS jobs_claimable
			ON jobs(status, available_at, priority DESC, created_at)`,
		`CREATE INDEX IF NOT EXISTS jobs_aggregate_created
			ON jobs(aggregate_id, created_at DESC)`,
		`CREATE TABLE IF NOT EXISTS downloads (
			id TEXT PRIMARY KEY,
			request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
			candidate_id TEXT NOT NULL REFERENCES release_candidates(id) ON DELETE RESTRICT,
			engine TEXT NOT NULL,
			state TEXT NOT NULL,
			info_hash TEXT NOT NULL DEFAULT '',
			name TEXT NOT NULL DEFAULT '',
			total_bytes INTEGER NOT NULL DEFAULT 0,
			completed_bytes INTEGER NOT NULL DEFAULT 0,
			download_rate INTEGER NOT NULL DEFAULT 0,
			upload_rate INTEGER NOT NULL DEFAULT 0,
			peers INTEGER NOT NULL DEFAULT 0,
			seeders INTEGER NOT NULL DEFAULT 0,
			error TEXT NOT NULL DEFAULT '',
			download_path TEXT NOT NULL DEFAULT '',
			metainfo TEXT NOT NULL DEFAULT '',
			added_at TEXT NOT NULL,
			started_at TEXT,
			completed_at TEXT,
			updated_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS downloads_state_updated
			ON downloads(state, updated_at)`,
		`CREATE TABLE IF NOT EXISTS download_files (
			id TEXT PRIMARY KEY,
			download_id TEXT NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
			path TEXT NOT NULL,
			length INTEGER NOT NULL,
			completed_bytes INTEGER NOT NULL DEFAULT 0,
			selected INTEGER NOT NULL DEFAULT 1,
			UNIQUE(download_id, path)
		)`,
		`CREATE INDEX IF NOT EXISTS download_files_download
			ON download_files(download_id, path)`,
		`CREATE TABLE IF NOT EXISTS media_imports (
			id TEXT PRIMARY KEY,
			request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
			download_id TEXT NOT NULL UNIQUE REFERENCES downloads(id) ON DELETE CASCADE,
			state TEXT NOT NULL,
			mode TEXT NOT NULL,
			error TEXT NOT NULL DEFAULT '',
			library_root TEXT NOT NULL,
			created_at TEXT NOT NULL,
			completed_at TEXT,
			updated_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS media_imports_state_updated
			ON media_imports(state, updated_at)`,
		`CREATE TABLE IF NOT EXISTS media_import_files (
			id TEXT PRIMARY KEY,
			import_id TEXT NOT NULL REFERENCES media_imports(id) ON DELETE CASCADE,
			download_file_id TEXT NOT NULL REFERENCES download_files(id) ON DELETE RESTRICT,
			relative_path TEXT NOT NULL,
			source_path TEXT NOT NULL,
			destination_path TEXT NOT NULL,
			length INTEGER NOT NULL,
			sha256 TEXT NOT NULL,
			verified INTEGER NOT NULL DEFAULT 0,
			linked INTEGER NOT NULL DEFAULT 0,
			transfer_mode TEXT NOT NULL,
			UNIQUE(import_id, relative_path),
			UNIQUE(import_id, download_file_id)
		)`,
		`CREATE INDEX IF NOT EXISTS media_import_files_import
			ON media_import_files(import_id, relative_path)`,
		`CREATE TABLE IF NOT EXISTS kodi_scans (
			id TEXT PRIMARY KEY,
			request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
			import_id TEXT NOT NULL UNIQUE REFERENCES media_imports(id) ON DELETE CASCADE,
			state TEXT NOT NULL,
			attempts INTEGER NOT NULL DEFAULT 0,
			available_at TEXT NOT NULL,
			lease_owner TEXT,
			lease_expires_at TEXT,
			last_error TEXT NOT NULL DEFAULT '',
			kodi_item_type TEXT NOT NULL DEFAULT '',
			kodi_item_id INTEGER NOT NULL DEFAULT 0,
			created_at TEXT NOT NULL,
			scan_started_at TEXT,
			completed_at TEXT,
			updated_at TEXT NOT NULL
		)`,
		`CREATE INDEX IF NOT EXISTS kodi_scans_claimable
			ON kodi_scans(state, available_at, created_at)`,
	}

	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return fmt.Errorf("begin migration: %w", err)
	}
	defer tx.Rollback()
	for _, statement := range statements {
		if _, err := tx.ExecContext(ctx, statement); err != nil {
			return fmt.Errorf("migrate SQLite: %w", err)
		}
	}
	hasSelectedRelease, err := hasColumn(ctx, tx, "media_requests", "selected_release_id")
	if err != nil {
		return fmt.Errorf("inspect request migration: %w", err)
	}
	if !hasSelectedRelease {
		if _, err := tx.ExecContext(ctx, `ALTER TABLE media_requests ADD COLUMN selected_release_id TEXT`); err != nil {
			return fmt.Errorf("add selected release column: %w", err)
		}
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(1, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record migration: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(2, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record settings migration: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(3, ?), (4, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano), time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record indexer and release migrations: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(5, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record job migration: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(6, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record download migration: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(7, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record import migration: %w", err)
	}
	if _, err := tx.ExecContext(ctx,
		`INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(8, ?)`,
		time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("record Kodi scan migration: %w", err)
	}
	return tx.Commit()
}

func hasColumn(ctx context.Context, tx *sql.Tx, table, column string) (bool, error) {
	rows, err := tx.QueryContext(ctx, `PRAGMA table_info(`+table+`)`)
	if err != nil {
		return false, err
	}
	defer rows.Close()
	for rows.Next() {
		var position int
		var name, dataType string
		var notNull, primaryKey int
		var defaultValue any
		if err := rows.Scan(&position, &name, &dataType, &notNull, &defaultValue, &primaryKey); err != nil {
			return false, err
		}
		if name == column {
			return true, nil
		}
	}
	return false, rows.Err()
}

func (s *Store) Setting(ctx context.Context, key string) (string, error) {
	var value string
	err := s.db.QueryRowContext(ctx, `SELECT value FROM app_settings WHERE key = ?`, key).Scan(&value)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	if err != nil {
		return "", fmt.Errorf("read setting %q: %w", key, err)
	}
	value, err = s.secrets.open("setting:"+key, value)
	if err != nil {
		return "", fmt.Errorf("decrypt setting %q: %w", key, err)
	}
	return value, nil
}

func (s *Store) SetSetting(ctx context.Context, key, value string) error {
	if strings.TrimSpace(key) == "" {
		return errors.New("setting key is required")
	}
	if value == "" {
		_, err := s.db.ExecContext(ctx, `DELETE FROM app_settings WHERE key = ?`, key)
		return err
	}
	value, err := s.secrets.seal("setting:"+key, value)
	if err != nil {
		return fmt.Errorf("encrypt setting %q: %w", key, err)
	}
	_, err = s.db.ExecContext(ctx, `INSERT INTO app_settings(key, value, updated_at) VALUES(?, ?, ?)
		ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at`,
		key, value, formatTime(time.Now()),
	)
	if err != nil {
		return fmt.Errorf("write setting %q: %w", key, err)
	}
	return nil
}

func (s *Store) CreateRequest(ctx context.Context, request app.MediaRequest, event events.Event) (app.MediaRequest, events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return app.MediaRequest{}, events.Event{}, err
	}
	defer tx.Rollback()
	if request.IdempotencyKey != "" {
		existing, findErr := getRequestByIdempotencyKey(ctx, tx, request.IdempotencyKey)
		if findErr == nil {
			return existing, events.Event{}, nil
		}
		if !errors.Is(findErr, app.ErrNotFound) {
			return app.MediaRequest{}, events.Event{}, findErr
		}
	}
	existing, err := findActiveRequest(ctx, tx, request.Media, request.Scope)
	if err == nil {
		return existing, events.Event{}, nil
	}
	if !errors.Is(err, app.ErrNotFound) {
		return app.MediaRequest{}, events.Event{}, err
	}

	_, err = tx.ExecContext(ctx, `INSERT INTO media_requests(
		id, media_source, media_type, media_id, title, scope_kind, season, episode,
		quality_profile, status, requested_by, idempotency_key, correlation_id, selected_release_id, error, created_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), NULLIF(?, ''), ?, ?, ?)`,
		request.ID, request.Media.Source, request.Media.Type, request.Media.ID, request.Title,
		request.Scope.Kind, nullableInt(request.Scope.Season), nullableInt(request.Scope.Episode),
		request.QualityProfile, request.Status, request.RequestedBy, request.IdempotencyKey,
		request.CorrelationID, request.SelectedReleaseID, request.Error, formatTime(request.CreatedAt), formatTime(request.UpdatedAt),
	)
	if err != nil {
		if request.IdempotencyKey != "" && strings.Contains(strings.ToLower(err.Error()), "unique") {
			existing, findErr := getRequestByIdempotencyKey(ctx, tx, request.IdempotencyKey)
			return existing, events.Event{}, findErr
		}
		return app.MediaRequest{}, events.Event{}, fmt.Errorf("insert request: %w", err)
	}

	result, err := tx.ExecContext(ctx, `INSERT INTO outbox_events(
		id, type, aggregate_id, correlation_id, actor_id, occurred_at, payload
	) VALUES(?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?)`,
		event.ID, event.Type, event.AggregateID, event.CorrelationID, event.ActorID,
		formatTime(event.OccurredAt), []byte(event.Payload),
	)
	if err != nil {
		return app.MediaRequest{}, events.Event{}, fmt.Errorf("insert request event: %w", err)
	}
	event.Sequence, err = result.LastInsertId()
	if err != nil {
		return app.MediaRequest{}, events.Event{}, err
	}
	if err := tx.Commit(); err != nil {
		return app.MediaRequest{}, events.Event{}, err
	}
	return request, event, nil
}

func (s *Store) GetRequest(ctx context.Context, id string) (app.MediaRequest, error) {
	return scanRequest(s.db.QueryRowContext(ctx, requestSelect+` WHERE id = ?`, id))
}

func (s *Store) ListActiveRequests(ctx context.Context) ([]app.MediaRequest, error) {
	rows, err := s.db.QueryContext(ctx, requestSelect+` WHERE status IN (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
		ORDER BY created_at DESC`, app.RequestStatusRequested, app.RequestStatusSearching,
		app.RequestStatusReleaseSelected, app.RequestStatusAwaitingVPN, app.RequestStatusFetchingMetadata,
		app.RequestStatusDownloading, app.RequestStatusVerifying, app.RequestStatusImporting,
		app.RequestStatusKodiScanning, app.RequestStatusSeeding)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	requests := make([]app.MediaRequest, 0)
	for rows.Next() {
		request, scanErr := scanRequest(rows)
		if scanErr != nil {
			return nil, scanErr
		}
		requests = append(requests, request)
	}
	return requests, rows.Err()
}

func findActiveRequest(ctx context.Context, queryer interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}, media app.MediaRef, scope app.RequestScope) (app.MediaRequest, error) {
	season, episode := -1, -1
	if scope.Season != nil {
		season = *scope.Season
	}
	if scope.Episode != nil {
		episode = *scope.Episode
	}
	return scanRequest(queryer.QueryRowContext(ctx, requestSelect+` WHERE media_source = ? AND media_type = ?
		AND media_id = ? AND scope_kind = ? AND COALESCE(season, -1) = ? AND COALESCE(episode, -1) = ?
		AND status IN (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ORDER BY created_at DESC LIMIT 1`,
		media.Source, media.Type, media.ID, scope.Kind, season, episode,
		app.RequestStatusRequested, app.RequestStatusSearching, app.RequestStatusReleaseSelected,
		app.RequestStatusAwaitingVPN, app.RequestStatusFetchingMetadata, app.RequestStatusDownloading,
		app.RequestStatusVerifying, app.RequestStatusImporting, app.RequestStatusKodiScanning,
		app.RequestStatusSeeding))
}

func (s *Store) UpdateRequest(ctx context.Context, request app.MediaRequest, expectedStatus app.RequestStatus, event events.Event) (events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return events.Event{}, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE media_requests
		SET status = ?, selected_release_id = NULLIF(?, ''), error = ?, updated_at = ?,
			correlation_id = COALESCE(NULLIF(?, ''), correlation_id)
		WHERE id = ? AND status = ?`, request.Status, request.SelectedReleaseID, request.Error,
		formatTime(request.UpdatedAt), request.CorrelationID, request.ID, expectedStatus)
	if err != nil {
		return events.Event{}, fmt.Errorf("update request: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return events.Event{}, err
	}
	if rows == 0 {
		return events.Event{}, fmt.Errorf("%w: request state changed concurrently", app.ErrConflict)
	}
	if request.Status == app.RequestStatusCancelled {
		if _, err := tx.ExecContext(ctx, `UPDATE jobs SET status = ?, lease_owner = NULL,
			lease_expires_at = NULL, finished_at = ?, updated_at = ?
			WHERE aggregate_id = ? AND status IN (?, ?, ?)`, app.JobStatusCancelled,
			formatTime(request.UpdatedAt), formatTime(request.UpdatedAt), request.ID,
			app.JobStatusPending, app.JobStatusRunning, app.JobStatusWaiting); err != nil {
			return events.Event{}, fmt.Errorf("cancel request jobs: %w", err)
		}
		if _, err := tx.ExecContext(ctx, `UPDATE downloads SET state = ?, error = '',
			download_rate = 0, upload_rate = 0, updated_at = ?
			WHERE request_id = ? AND state NOT IN (?, ?)`, app.DownloadStateCancelled,
			formatTime(request.UpdatedAt), request.ID, app.DownloadStateCancelled,
			app.DownloadStateFailed); err != nil {
			return events.Event{}, fmt.Errorf("cancel request downloads: %w", err)
		}
		if _, err := tx.ExecContext(ctx, `UPDATE media_imports SET state = ?, error = '',
			updated_at = ? WHERE request_id = ? AND state IN (?, ?)`, app.ImportStateCancelled,
			formatTime(request.UpdatedAt), request.ID, app.ImportStateVerifying,
			app.ImportStateImporting); err != nil {
			return events.Event{}, fmt.Errorf("cancel request imports: %w", err)
		}
		if _, err := tx.ExecContext(ctx, `UPDATE kodi_scans SET state = ?, lease_owner = NULL,
			lease_expires_at = NULL, last_error = '', updated_at = ?
			WHERE request_id = ? AND state IN (?, ?, ?)`, app.KodiScanStateCancelled,
			formatTime(request.UpdatedAt), request.ID, app.KodiScanStatePending,
			app.KodiScanStateRunning, app.KodiScanStateReconciling); err != nil {
			return events.Event{}, fmt.Errorf("cancel request Kodi scans: %w", err)
		}
	}

	result, err = tx.ExecContext(ctx, `INSERT INTO outbox_events(
		id, type, aggregate_id, correlation_id, actor_id, occurred_at, payload
	) VALUES(?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?)`,
		event.ID, event.Type, event.AggregateID, event.CorrelationID, event.ActorID,
		formatTime(event.OccurredAt), []byte(event.Payload),
	)
	if err != nil {
		return events.Event{}, fmt.Errorf("insert request event: %w", err)
	}
	event.Sequence, err = result.LastInsertId()
	if err != nil {
		return events.Event{}, err
	}
	if err := tx.Commit(); err != nil {
		return events.Event{}, err
	}
	return event, nil
}

func (s *Store) ListRequests(ctx context.Context, limit int) ([]app.MediaRequest, error) {
	rows, err := s.db.QueryContext(ctx, requestSelect+` ORDER BY created_at DESC LIMIT ?`, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	requests := make([]app.MediaRequest, 0)
	for rows.Next() {
		request, err := scanRequest(rows)
		if err != nil {
			return nil, err
		}
		requests = append(requests, request)
	}
	return requests, rows.Err()
}

func (s *Store) ListEvents(ctx context.Context, after int64, limit int) ([]events.Event, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT sequence, id, type, aggregate_id,
		COALESCE(correlation_id, ''), COALESCE(actor_id, ''), occurred_at, payload
		FROM outbox_events WHERE sequence > ? ORDER BY sequence LIMIT ?`, after, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]events.Event, 0)
	for rows.Next() {
		var event events.Event
		var occurredAt string
		var payload []byte
		if err := rows.Scan(&event.Sequence, &event.ID, &event.Type, &event.AggregateID,
			&event.CorrelationID, &event.ActorID, &occurredAt, &payload); err != nil {
			return nil, err
		}
		event.OccurredAt, err = parseTime(occurredAt)
		if err != nil {
			return nil, err
		}
		event.Payload = json.RawMessage(payload)
		result = append(result, event)
	}
	return result, rows.Err()
}

const requestSelect = `SELECT id, media_source, media_type, media_id, title, scope_kind,
	season, episode, quality_profile, status, requested_by, COALESCE(idempotency_key, ''),
	COALESCE(correlation_id, ''), COALESCE(selected_release_id, ''), error, created_at, updated_at FROM media_requests`

type scanner interface {
	Scan(...any) error
}

func scanRequest(row scanner) (app.MediaRequest, error) {
	var request app.MediaRequest
	var season, episode sql.NullInt64
	var createdAt, updatedAt string
	err := row.Scan(&request.ID, &request.Media.Source, &request.Media.Type, &request.Media.ID,
		&request.Title, &request.Scope.Kind, &season, &episode, &request.QualityProfile,
		&request.Status, &request.RequestedBy, &request.IdempotencyKey, &request.CorrelationID,
		&request.SelectedReleaseID, &request.Error, &createdAt, &updatedAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.MediaRequest{}, app.ErrNotFound
	}
	if err != nil {
		return app.MediaRequest{}, err
	}
	if season.Valid {
		value := int(season.Int64)
		request.Scope.Season = &value
	}
	if episode.Valid {
		value := int(episode.Int64)
		request.Scope.Episode = &value
	}
	request.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.MediaRequest{}, err
	}
	request.UpdatedAt, err = parseTime(updatedAt)
	return request, err
}

func getRequestByIdempotencyKey(ctx context.Context, tx *sql.Tx, key string) (app.MediaRequest, error) {
	return scanRequest(tx.QueryRowContext(ctx, requestSelect+` WHERE idempotency_key = ?`, key))
}

func nullableInt(value *int) any {
	if value == nil {
		return nil
	}
	return *value
}

func formatTime(value time.Time) string { return value.UTC().Format(time.RFC3339Nano) }

func parseTime(value string) (time.Time, error) { return time.Parse(time.RFC3339Nano, value) }
