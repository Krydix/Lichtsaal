package sqlite

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

const jobSelect = `SELECT id, type, aggregate_id, dedup_key, payload, status, priority,
	attempts, max_attempts, available_at, COALESCE(lease_owner, ''), COALESCE(lease_expires_at, ''),
	last_error, created_at, COALESCE(started_at, ''), COALESCE(finished_at, ''), updated_at FROM jobs`

func (s *Store) SelectReleaseAndEnqueue(ctx context.Context, request app.MediaRequest, job app.Job, event events.Event) (app.Job, events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return app.Job{}, events.Event{}, err
	}
	defer tx.Rollback()

	var currentStatus app.RequestStatus
	var selectedReleaseID string
	err = tx.QueryRowContext(ctx, `SELECT status, COALESCE(selected_release_id, '') FROM media_requests WHERE id = ?`, request.ID).
		Scan(&currentStatus, &selectedReleaseID)
	if errors.Is(err, sql.ErrNoRows) {
		return app.Job{}, events.Event{}, app.ErrNotFound
	}
	if err != nil {
		return app.Job{}, events.Event{}, err
	}
	if selectedReleaseID == request.SelectedReleaseID {
		existing, findErr := scanJob(tx.QueryRowContext(ctx, jobSelect+` WHERE dedup_key = ?`, job.DedupKey))
		return existing, events.Event{}, findErr
	}
	if currentStatus != app.RequestStatusSearching {
		return app.Job{}, events.Event{}, fmt.Errorf("%w: request in %q state cannot select a release", app.ErrConflict, currentStatus)
	}

	result, err := tx.ExecContext(ctx, `UPDATE media_requests SET status = ?, selected_release_id = ?,
		error = '', updated_at = ?, correlation_id = COALESCE(NULLIF(?, ''), correlation_id)
		WHERE id = ? AND status = ? AND selected_release_id IS NULL`, request.Status,
		request.SelectedReleaseID, formatTime(request.UpdatedAt), request.CorrelationID, request.ID,
		app.RequestStatusSearching)
	if err != nil {
		return app.Job{}, events.Event{}, fmt.Errorf("select release: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return app.Job{}, events.Event{}, err
	}
	if rows != 1 {
		return app.Job{}, events.Event{}, fmt.Errorf("%w: request release selection changed concurrently", app.ErrConflict)
	}
	if _, err := tx.ExecContext(ctx, `INSERT INTO jobs(
		id, type, aggregate_id, dedup_key, payload, status, priority, attempts, max_attempts,
		available_at, last_error, created_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`, job.ID, job.Type, job.AggregateID,
		job.DedupKey, []byte(job.Payload), job.Status, job.Priority, job.Attempts, job.MaxAttempts,
		formatTime(job.AvailableAt), job.LastError, formatTime(job.CreatedAt), formatTime(job.UpdatedAt)); err != nil {
		return app.Job{}, events.Event{}, fmt.Errorf("enqueue acquisition job: %w", err)
	}
	inserted, err := insertOutboxEvent(ctx, tx, event)
	if err != nil {
		return app.Job{}, events.Event{}, fmt.Errorf("save release selection event: %w", err)
	}
	if err := tx.Commit(); err != nil {
		return app.Job{}, events.Event{}, err
	}
	return job, inserted, nil
}

func (s *Store) GetJob(ctx context.Context, id string) (app.Job, error) {
	return scanJob(s.db.QueryRowContext(ctx, jobSelect+` WHERE id = ?`, id))
}

func (s *Store) ListJobs(ctx context.Context, aggregateID string, limit int) ([]app.Job, error) {
	query := jobSelect
	arguments := make([]any, 0, 2)
	if aggregateID != "" {
		query += ` WHERE aggregate_id = ?`
		arguments = append(arguments, aggregateID)
	}
	query += ` ORDER BY created_at DESC, id DESC LIMIT ?`
	arguments = append(arguments, limit)
	rows, err := s.db.QueryContext(ctx, query, arguments...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.Job, 0)
	for rows.Next() {
		job, err := scanJob(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, job)
	}
	return result, rows.Err()
}

func (s *Store) ClaimJob(ctx context.Context, workerID string, now, leaseExpiresAt time.Time) (app.Job, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return app.Job{}, err
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, `UPDATE jobs SET
		status = CASE WHEN attempts >= max_attempts THEN ? ELSE ? END,
		available_at = ?, lease_owner = NULL, lease_expires_at = NULL,
		last_error = CASE WHEN last_error = '' THEN 'worker lease expired; recovered' ELSE last_error END,
		finished_at = CASE WHEN attempts >= max_attempts THEN ? ELSE finished_at END, updated_at = ?
		WHERE status = ? AND lease_expires_at < ?`, app.JobStatusFailed, app.JobStatusPending,
		formatTime(now), formatTime(now), formatTime(now), app.JobStatusRunning, formatTime(now)); err != nil {
		return app.Job{}, fmt.Errorf("recover expired jobs: %w", err)
	}
	var id string
	err = tx.QueryRowContext(ctx, `SELECT id FROM jobs WHERE status IN (?, ?) AND available_at <= ?
		AND (status = ? OR attempts < max_attempts)
		ORDER BY priority DESC, created_at, id LIMIT 1`, app.JobStatusPending, app.JobStatusWaiting,
		formatTime(now), app.JobStatusWaiting).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return app.Job{}, app.ErrNotFound
	}
	if err != nil {
		return app.Job{}, err
	}
	result, err := tx.ExecContext(ctx, `UPDATE jobs SET status = ?,
		attempts = attempts + CASE WHEN status = ? THEN 1 ELSE 0 END,
		lease_owner = ?, lease_expires_at = ?, started_at = COALESCE(started_at, ?), updated_at = ?
		WHERE id = ? AND status IN (?, ?)`, app.JobStatusRunning, app.JobStatusPending, workerID,
		formatTime(leaseExpiresAt), formatTime(now), formatTime(now), id, app.JobStatusPending, app.JobStatusWaiting)
	if err != nil {
		return app.Job{}, fmt.Errorf("claim job: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil || rows != 1 {
		if err != nil {
			return app.Job{}, err
		}
		return app.Job{}, app.ErrConflict
	}
	job, err := scanJob(tx.QueryRowContext(ctx, jobSelect+` WHERE id = ?`, id))
	if err != nil {
		return app.Job{}, err
	}
	if err := tx.Commit(); err != nil {
		return app.Job{}, err
	}
	return job, nil
}

func (s *Store) UpdateJob(ctx context.Context, job app.Job, expectedLeaseOwner string, event events.Event) (events.Event, error) {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return events.Event{}, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `UPDATE jobs SET status = ?, available_at = ?, lease_owner = NULL,
		lease_expires_at = NULL, last_error = ?, finished_at = ?, updated_at = ?
		WHERE id = ? AND status = ? AND lease_owner = ?`, job.Status, formatTime(job.AvailableAt),
		job.LastError, nullableTime(job.FinishedAt), formatTime(job.UpdatedAt), job.ID,
		app.JobStatusRunning, expectedLeaseOwner)
	if err != nil {
		return events.Event{}, fmt.Errorf("update job: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return events.Event{}, err
	}
	if rows != 1 {
		return events.Event{}, fmt.Errorf("%w: job lease is no longer owned by %q", app.ErrConflict, expectedLeaseOwner)
	}
	inserted, err := insertOutboxEvent(ctx, tx, event)
	if err != nil {
		return events.Event{}, err
	}
	if err := tx.Commit(); err != nil {
		return events.Event{}, err
	}
	return inserted, nil
}

func (s *Store) WakeJobs(ctx context.Context, jobType string, now time.Time) error {
	_, err := s.db.ExecContext(ctx, `UPDATE jobs SET available_at = ?, updated_at = ?
		WHERE type = ? AND status = ?`, formatTime(now), formatTime(now), jobType, app.JobStatusWaiting)
	if err != nil {
		return fmt.Errorf("wake waiting jobs: %w", err)
	}
	return nil
}

func scanJob(row scanner) (app.Job, error) {
	var job app.Job
	var payload []byte
	var availableAt, leaseExpiresAt, createdAt, startedAt, finishedAt, updatedAt string
	err := row.Scan(&job.ID, &job.Type, &job.AggregateID, &job.DedupKey, &payload, &job.Status,
		&job.Priority, &job.Attempts, &job.MaxAttempts, &availableAt, &job.LeaseOwner,
		&leaseExpiresAt, &job.LastError, &createdAt, &startedAt, &finishedAt, &updatedAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.Job{}, app.ErrNotFound
	}
	if err != nil {
		return app.Job{}, err
	}
	job.Payload = json.RawMessage(payload)
	job.AvailableAt, err = parseTime(availableAt)
	if err != nil {
		return app.Job{}, err
	}
	job.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.Job{}, err
	}
	job.UpdatedAt, err = parseTime(updatedAt)
	if err != nil {
		return app.Job{}, err
	}
	if leaseExpiresAt != "" {
		value, parseErr := parseTime(leaseExpiresAt)
		if parseErr != nil {
			return app.Job{}, parseErr
		}
		job.LeaseExpiresAt = &value
	}
	if startedAt != "" {
		value, parseErr := parseTime(startedAt)
		if parseErr != nil {
			return app.Job{}, parseErr
		}
		job.StartedAt = &value
	}
	if finishedAt != "" {
		value, parseErr := parseTime(finishedAt)
		if parseErr != nil {
			return app.Job{}, parseErr
		}
		job.FinishedAt = &value
	}
	return job, nil
}

func insertOutboxEvent(ctx context.Context, tx *sql.Tx, event events.Event) (events.Event, error) {
	result, err := tx.ExecContext(ctx, `INSERT INTO outbox_events(
		id, type, aggregate_id, correlation_id, actor_id, occurred_at, payload
	) VALUES(?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?)`, event.ID, event.Type,
		event.AggregateID, event.CorrelationID, event.ActorID, formatTime(event.OccurredAt), []byte(event.Payload))
	if err != nil {
		return events.Event{}, err
	}
	event.Sequence, err = result.LastInsertId()
	return event, err
}

func nullableTime(value *time.Time) any {
	if value == nil {
		return nil
	}
	return formatTime(*value)
}
