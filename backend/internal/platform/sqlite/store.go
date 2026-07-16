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
	db *sql.DB
}

func Open(ctx context.Context, dataSource string) (*Store, error) {
	if strings.TrimSpace(dataSource) == "" {
		return nil, errors.New("SQLite data source is required")
	}
	db, err := sql.Open("sqlite", dataSource)
	if err != nil {
		return nil, fmt.Errorf("open SQLite: %w", err)
	}
	db.SetMaxOpenConns(1)
	store := &Store{db: db}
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
	return tx.Commit()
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
	_, err := s.db.ExecContext(ctx, `INSERT INTO app_settings(key, value, updated_at) VALUES(?, ?, ?)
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

	_, err = tx.ExecContext(ctx, `INSERT INTO media_requests(
		id, media_source, media_type, media_id, title, scope_kind, season, episode,
		quality_profile, status, requested_by, idempotency_key, correlation_id, error, created_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?, ?)`,
		request.ID, request.Media.Source, request.Media.Type, request.Media.ID, request.Title,
		request.Scope.Kind, nullableInt(request.Scope.Season), nullableInt(request.Scope.Episode),
		request.QualityProfile, request.Status, request.RequestedBy, request.IdempotencyKey,
		request.CorrelationID, request.Error, formatTime(request.CreatedAt), formatTime(request.UpdatedAt),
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

func (s *Store) UpdateRequest(ctx context.Context, request app.MediaRequest, event events.Event) (events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return events.Event{}, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE media_requests
		SET status = ?, error = ?, updated_at = ?, correlation_id = COALESCE(NULLIF(?, ''), correlation_id)
		WHERE id = ?`, request.Status, request.Error, formatTime(request.UpdatedAt), request.CorrelationID, request.ID)
	if err != nil {
		return events.Event{}, fmt.Errorf("update request: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return events.Event{}, err
	}
	if rows == 0 {
		return events.Event{}, app.ErrNotFound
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
	COALESCE(correlation_id, ''), error, created_at, updated_at FROM media_requests`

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
		&request.Error, &createdAt, &updatedAt)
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
