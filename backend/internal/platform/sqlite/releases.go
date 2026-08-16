package sqlite

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

const indexerSelect = `SELECT id, name, type, base_url, api_key, enabled, created_at, updated_at
	FROM indexer_configurations`

const releaseCandidateSelect = `SELECT id, search_id, request_id, indexer_id, indexer_name,
	provider_id, guid, title, info_hash, size, seeders, peers, COALESCE(published_at, ''), parsed,
	decision, link, download_url, created_at FROM release_candidates`

func (s *Store) CreateIndexer(ctx context.Context, configuration app.IndexerConfiguration) (app.IndexerConfiguration, error) {
	apiKey, err := s.secrets.seal("indexer:api-key", configuration.APIKey)
	if err != nil {
		return app.IndexerConfiguration{}, err
	}
	_, err = s.db.ExecContext(ctx, `INSERT INTO indexer_configurations(
		id, name, type, base_url, api_key, enabled, created_at, updated_at
	) VALUES(?, ?, ?, ?, ?, ?, ?, ?)`, configuration.ID, configuration.Name, configuration.Type,
		configuration.BaseURL, apiKey, configuration.Enabled, formatTime(configuration.CreatedAt),
		formatTime(configuration.UpdatedAt))
	if err != nil {
		if strings.Contains(strings.ToLower(err.Error()), "unique") {
			return app.IndexerConfiguration{}, fmt.Errorf("%w: an indexer named %q already exists", app.ErrConflict, configuration.Name)
		}
		return app.IndexerConfiguration{}, fmt.Errorf("create indexer: %w", err)
	}
	configuration.HasAPIKey = configuration.APIKey != ""
	return configuration, nil
}

func (s *Store) UpdateIndexer(ctx context.Context, configuration app.IndexerConfiguration) (app.IndexerConfiguration, error) {
	apiKey, err := s.secrets.seal("indexer:api-key", configuration.APIKey)
	if err != nil {
		return app.IndexerConfiguration{}, err
	}
	result, err := s.db.ExecContext(ctx, `UPDATE indexer_configurations SET
		name = ?, type = ?, base_url = ?, api_key = ?, enabled = ?, updated_at = ? WHERE id = ?`,
		configuration.Name, configuration.Type, configuration.BaseURL, apiKey,
		configuration.Enabled, formatTime(configuration.UpdatedAt), configuration.ID)
	if err != nil {
		if strings.Contains(strings.ToLower(err.Error()), "unique") {
			return app.IndexerConfiguration{}, fmt.Errorf("%w: an indexer named %q already exists", app.ErrConflict, configuration.Name)
		}
		return app.IndexerConfiguration{}, fmt.Errorf("update indexer: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return app.IndexerConfiguration{}, err
	}
	if rows == 0 {
		return app.IndexerConfiguration{}, app.ErrNotFound
	}
	configuration.HasAPIKey = configuration.APIKey != ""
	return configuration, nil
}

func (s *Store) GetIndexer(ctx context.Context, id string) (app.IndexerConfiguration, error) {
	return s.scanIndexer(s.db.QueryRowContext(ctx, indexerSelect+` WHERE id = ?`, id))
}

func (s *Store) ListIndexers(ctx context.Context) ([]app.IndexerConfiguration, error) {
	rows, err := s.db.QueryContext(ctx, indexerSelect+` ORDER BY name COLLATE NOCASE, id`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := make([]app.IndexerConfiguration, 0)
	for rows.Next() {
		configuration, err := s.scanIndexer(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, configuration)
	}
	return result, rows.Err()
}

func (s *Store) DeleteIndexer(ctx context.Context, id string) error {
	result, err := s.db.ExecContext(ctx, `DELETE FROM indexer_configurations WHERE id = ?`, id)
	if err != nil {
		return fmt.Errorf("delete indexer: %w", err)
	}
	rows, err := result.RowsAffected()
	if err != nil {
		return err
	}
	if rows == 0 {
		return app.ErrNotFound
	}
	return nil
}

func (s *Store) scanIndexer(row scanner) (app.IndexerConfiguration, error) {
	var configuration app.IndexerConfiguration
	var createdAt, updatedAt string
	if err := row.Scan(&configuration.ID, &configuration.Name, &configuration.Type, &configuration.BaseURL,
		&configuration.APIKey, &configuration.Enabled, &createdAt, &updatedAt); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return app.IndexerConfiguration{}, app.ErrNotFound
		}
		return app.IndexerConfiguration{}, err
	}
	var err error
	configuration.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.IndexerConfiguration{}, err
	}
	configuration.UpdatedAt, err = parseTime(updatedAt)
	if err != nil {
		return app.IndexerConfiguration{}, err
	}
	configuration.APIKey, err = s.secrets.open("indexer:api-key", configuration.APIKey)
	configuration.HasAPIKey = configuration.APIKey != ""
	return configuration, err
}

func (s *Store) SaveReleaseSearch(ctx context.Context, search app.ReleaseSearchResult, event events.Event) (events.Event, error) {
	statuses, err := json.Marshal(search.Indexers)
	if err != nil {
		return events.Event{}, err
	}
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return events.Event{}, err
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, `INSERT INTO release_searches(id, request_id, indexer_statuses, created_at)
		VALUES(?, ?, ?, ?)`, search.ID, search.RequestID, statuses, formatTime(search.CreatedAt)); err != nil {
		return events.Event{}, fmt.Errorf("save release search: %w", err)
	}
	for position, candidate := range search.Items {
		parsed, err := json.Marshal(candidate.Parsed)
		if err != nil {
			return events.Event{}, err
		}
		decision, err := json.Marshal(candidate.Decision)
		if err != nil {
			return events.Event{}, err
		}
		var publishedAt any
		if !candidate.PublishedAt.IsZero() {
			publishedAt = formatTime(candidate.PublishedAt)
		}
		link, err := s.secrets.seal("release:link", candidate.Link)
		if err != nil {
			return events.Event{}, err
		}
		downloadURL, err := s.secrets.seal("release:download-url", candidate.DownloadURL)
		if err != nil {
			return events.Event{}, err
		}
		if _, err := tx.ExecContext(ctx, `INSERT INTO release_candidates(
			id, search_id, request_id, position, indexer_id, indexer_name, provider_id, guid, title,
			info_hash, size, seeders, peers, published_at, parsed, decision, link, download_url, created_at
		) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
			candidate.ID, search.ID, search.RequestID, position, candidate.IndexerID, candidate.IndexerName,
			candidate.ProviderID, candidate.GUID, candidate.Title, candidate.InfoHash, candidate.Size,
			candidate.Seeders, candidate.Peers, publishedAt, parsed, decision, link,
			downloadURL, formatTime(candidate.CreatedAt)); err != nil {
			return events.Event{}, fmt.Errorf("save release candidate: %w", err)
		}
	}
	inserted, err := tx.ExecContext(ctx, `INSERT INTO outbox_events(
		id, type, aggregate_id, correlation_id, actor_id, occurred_at, payload
	) VALUES(?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?)`, event.ID, event.Type, event.AggregateID,
		event.CorrelationID, event.ActorID, formatTime(event.OccurredAt), []byte(event.Payload))
	if err != nil {
		return events.Event{}, fmt.Errorf("save release search event: %w", err)
	}
	event.Sequence, err = inserted.LastInsertId()
	if err != nil {
		return events.Event{}, err
	}
	if err := tx.Commit(); err != nil {
		return events.Event{}, err
	}
	return event, nil
}

func (s *Store) LatestReleaseSearch(ctx context.Context, requestID string) (app.ReleaseSearchResult, error) {
	var result app.ReleaseSearchResult
	var statuses []byte
	var createdAt string
	err := s.db.QueryRowContext(ctx, `SELECT id, request_id, indexer_statuses, created_at
		FROM release_searches WHERE request_id = ? ORDER BY created_at DESC, id DESC LIMIT 1`, requestID).
		Scan(&result.ID, &result.RequestID, &statuses, &createdAt)
	if errors.Is(err, sql.ErrNoRows) {
		return app.ReleaseSearchResult{}, app.ErrNotFound
	}
	if err != nil {
		return app.ReleaseSearchResult{}, err
	}
	if err := json.Unmarshal(statuses, &result.Indexers); err != nil {
		return app.ReleaseSearchResult{}, err
	}
	result.CreatedAt, err = parseTime(createdAt)
	if err != nil {
		return app.ReleaseSearchResult{}, err
	}
	rows, err := s.db.QueryContext(ctx, releaseCandidateSelect+` WHERE search_id = ? ORDER BY position`, result.ID)
	if err != nil {
		return app.ReleaseSearchResult{}, err
	}
	defer rows.Close()
	result.Items = make([]app.ReleaseCandidate, 0)
	for rows.Next() {
		candidate, err := s.scanReleaseCandidate(rows)
		if err != nil {
			return app.ReleaseSearchResult{}, err
		}
		result.Items = append(result.Items, candidate)
	}
	return result, rows.Err()
}

func (s *Store) GetReleaseCandidate(ctx context.Context, id string) (app.ReleaseCandidate, error) {
	candidate, err := s.scanReleaseCandidate(s.db.QueryRowContext(ctx, releaseCandidateSelect+` WHERE id = ?`, id))
	if errors.Is(err, sql.ErrNoRows) {
		return app.ReleaseCandidate{}, app.ErrNotFound
	}
	return candidate, err
}

func (s *Store) scanReleaseCandidate(row scanner) (app.ReleaseCandidate, error) {
	var candidate app.ReleaseCandidate
	var publishedAt, createdAt string
	var parsed, decision []byte
	err := row.Scan(&candidate.ID, &candidate.SearchID, &candidate.RequestID, &candidate.IndexerID,
		&candidate.IndexerName, &candidate.ProviderID, &candidate.GUID, &candidate.Title, &candidate.InfoHash,
		&candidate.Size, &candidate.Seeders, &candidate.Peers, &publishedAt, &parsed, &decision,
		&candidate.Link, &candidate.DownloadURL, &createdAt)
	if err != nil {
		return app.ReleaseCandidate{}, err
	}
	if publishedAt != "" {
		candidate.PublishedAt, err = parseTime(publishedAt)
		if err != nil {
			return app.ReleaseCandidate{}, err
		}
	}
	if err := json.Unmarshal(parsed, &candidate.Parsed); err != nil {
		return app.ReleaseCandidate{}, err
	}
	if err := json.Unmarshal(decision, &candidate.Decision); err != nil {
		return app.ReleaseCandidate{}, err
	}
	candidate.Link, err = s.secrets.open("release:link", candidate.Link)
	if err != nil {
		return app.ReleaseCandidate{}, err
	}
	candidate.DownloadURL, err = s.secrets.open("release:download-url", candidate.DownloadURL)
	if err != nil {
		return app.ReleaseCandidate{}, err
	}
	candidate.CreatedAt, err = parseTime(createdAt)
	return candidate, err
}
