package sqlite

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
)

func TestRequestAndEventArePersistedAtomically(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	command := app.CreateRequestCommand{
		Media:          app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "335984"},
		Title:          "Blade Runner 2049",
		Scope:          app.RequestScope{Kind: app.ScopeMovie},
		QualityProfile: "1080p-balanced",
		RequestedBy:    "user:1",
		IdempotencyKey: "request-blade-runner",
	}

	created, err := service.CreateRequest(ctx, command)
	if err != nil {
		t.Fatal(err)
	}
	got, err := service.GetRequest(ctx, created.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.Title != command.Title || got.Media.ID != command.Media.ID {
		t.Fatalf("stored request = %#v", got)
	}
	eventList, err := service.ListEvents(ctx, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(eventList) != 1 || eventList[0].Type != "request.created" || eventList[0].AggregateID != created.ID {
		t.Fatalf("events = %#v", eventList)
	}

	repeated, err := service.CreateRequest(ctx, command)
	if err != nil {
		t.Fatal(err)
	}
	if repeated.ID != created.ID {
		t.Fatalf("idempotent request ID = %q, want %q", repeated.ID, created.ID)
	}
	eventList, err = service.ListEvents(ctx, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(eventList) != 1 {
		t.Fatalf("idempotent retry created %d events, want 1", len(eventList))
	}
}

func TestConcurrentRequestCreationDeduplicatesScope(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	season := 1

	const workers = 16
	start := make(chan struct{})
	ids := make(chan string, workers)
	errorsFound := make(chan error, workers)
	var wait sync.WaitGroup
	for index := 0; index < workers; index++ {
		wait.Add(1)
		go func(index int) {
			defer wait.Done()
			<-start
			created, createErr := service.CreateRequest(ctx, app.CreateRequestCommand{
				Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeTV, ID: "95396"},
				Title: "Severance", Scope: app.RequestScope{Kind: app.ScopeSeason, Season: &season},
				QualityProfile: "1080p", RequestedBy: "user:1",
				IdempotencyKey: fmt.Sprintf("concurrent-%d", index),
			})
			if createErr != nil {
				errorsFound <- createErr
				return
			}
			ids <- created.ID
		}(index)
	}
	close(start)
	wait.Wait()
	close(ids)
	close(errorsFound)
	for createErr := range errorsFound {
		t.Fatal(createErr)
	}
	unique := make(map[string]bool)
	for id := range ids {
		unique[id] = true
	}
	if len(unique) != 1 {
		t.Fatalf("concurrent requests produced %d IDs: %#v", len(unique), unique)
	}
	requests, err := service.ListRequests(ctx, 100)
	if err != nil || len(requests) != 1 {
		t.Fatalf("requests = %#v, error = %v", requests, err)
	}
}

func TestIdempotencyKeyCannotBeReusedForDifferentIntent(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	base := app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "1"}, Title: "First",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:1",
		IdempotencyKey: "same-key",
	}
	if _, err := service.CreateRequest(ctx, base); err != nil {
		t.Fatal(err)
	}
	base.Media.ID = "2"
	base.Title = "Second"
	if _, err := service.CreateRequest(ctx, base); !errors.Is(err, app.ErrConflict) {
		t.Fatalf("reuse error = %v, want conflict", err)
	}
}

func TestIndexerSecretsAndReleaseDecisionHistoryArePersisted(t *testing.T) {
	ctx := context.Background()
	databasePath := filepath.Join(t.TempDir(), "media.db")
	store, err := Open(ctx, databasePath)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	now := time.Now().UTC().Truncate(time.Microsecond)
	configuration := app.IndexerConfiguration{
		ID: "indexer-1", Name: "Fixture", Type: app.IndexerTypeTorznab, BaseURL: "https://indexer.test/api",
		APIKey: "secret", Enabled: true, CreatedAt: now, UpdatedAt: now,
	}
	created, err := store.CreateIndexer(ctx, configuration)
	if err != nil {
		t.Fatal(err)
	}
	encoded, err := json.Marshal(created)
	if err != nil {
		t.Fatal(err)
	}
	if string(encoded) == "" || containsBytes(encoded, []byte("secret")) {
		t.Fatalf("redacted configuration JSON = %s", encoded)
	}
	loaded, err := store.GetIndexer(ctx, configuration.ID)
	if err != nil || loaded.APIKey != "secret" || !loaded.HasAPIKey {
		t.Fatalf("loaded configuration = %#v, error = %v", loaded, err)
	}
	var storedAPIKey string
	if err := store.db.QueryRowContext(ctx, `SELECT api_key FROM indexer_configurations WHERE id = ?`, configuration.ID).Scan(&storedAPIKey); err != nil {
		t.Fatal(err)
	}
	if storedAPIKey == "secret" || !strings.HasPrefix(storedAPIKey, encryptedValuePrefix) {
		t.Fatalf("API key was not encrypted at rest: %q", storedAPIKey)
	}
	keyInfo, err := os.Stat(databasePath + ".key")
	if err != nil {
		t.Fatal(err)
	}
	if keyInfo.Mode().Perm() != 0o600 {
		t.Fatalf("key mode = %v", keyInfo.Mode().Perm())
	}

	service := app.NewService(store, nil, events.NewBus())
	request, err := service.CreateRequest(ctx, app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "1"}, Title: "Movie",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:test",
	})
	if err != nil {
		t.Fatal(err)
	}
	search := app.ReleaseSearchResult{
		ID: "search-1", RequestID: request.ID, CreatedAt: now,
		Indexers: []app.IndexerSearchStatus{{IndexerID: configuration.ID, IndexerName: configuration.Name, ResultCount: 1}},
		Items: []app.ReleaseCandidate{{
			ID: "candidate-1", SearchID: "search-1", RequestID: request.ID, IndexerID: configuration.ID,
			IndexerName: configuration.Name, Title: "Movie.2024.1080p.WEB-DL", Parsed: releases.Parse("Movie.2024.1080p.WEB-DL"),
			Decision:    scoring.Decision{Accepted: true, Score: 400, Reasons: []scoring.Reason{{Code: "quality", Kind: scoring.ReasonScore, Points: 400, Message: "quality"}}},
			DownloadURL: "https://indexer.test/download?apikey=secret", CreatedAt: now,
		}},
	}
	if _, err := store.SaveReleaseSearch(ctx, search, events.Event{
		ID: "event-search-1", Type: "release.search.completed", AggregateID: request.ID,
		OccurredAt: now, Payload: json.RawMessage(`{"searchId":"search-1"}`),
	}); err != nil {
		t.Fatal(err)
	}
	latest, err := store.LatestReleaseSearch(ctx, request.ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(latest.Items) != 1 || !latest.Items[0].Decision.Accepted || latest.Items[0].DownloadURL == "" {
		t.Fatalf("latest search = %#v", latest)
	}
	publicJSON, _ := json.Marshal(latest)
	if containsBytes(publicJSON, []byte("apikey")) || containsBytes(publicJSON, []byte("secret")) {
		t.Fatalf("release response exposed download credentials: %s", publicJSON)
	}
	var storedDownloadURL string
	if err := store.db.QueryRowContext(ctx, `SELECT download_url FROM release_candidates WHERE id = ?`, "candidate-1").Scan(&storedDownloadURL); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(storedDownloadURL, "secret") || !strings.HasPrefix(storedDownloadURL, encryptedValuePrefix) {
		t.Fatalf("download URL was not encrypted at rest: %q", storedDownloadURL)
	}
}

func TestReleaseSelectionCreatesDurableRecoverableJob(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	mediaRequest, err := service.CreateRequest(ctx, app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "11"}, Title: "Arrival",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:test",
	})
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC().Truncate(time.Microsecond)
	mediaRequest.Status = app.RequestStatusSearching
	mediaRequest.UpdatedAt = now
	requestPayload, _ := json.Marshal(mediaRequest)
	if _, err := store.UpdateRequest(ctx, mediaRequest, app.RequestStatusRequested, events.Event{
		ID: "request-searching", Type: "request.searching", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: requestPayload,
	}); err != nil {
		t.Fatal(err)
	}
	search := app.ReleaseSearchResult{
		ID: "search-selection", RequestID: mediaRequest.ID, CreatedAt: now,
		Items: []app.ReleaseCandidate{{
			ID: "candidate-selection", SearchID: "search-selection", RequestID: mediaRequest.ID,
			IndexerID: "indexer", IndexerName: "Fixture", Title: "Arrival.2016.1080p.WEB-DL",
			Decision: scoring.Decision{Accepted: true, Score: 500}, DownloadURL: "magnet:?xt=urn:btih:secret",
			CreatedAt: now,
		}, {
			ID: "candidate-rejected", SearchID: "search-selection", RequestID: mediaRequest.ID,
			IndexerID: "indexer", IndexerName: "Fixture", Title: "Arrival.2016.CAM",
			Decision: scoring.Decision{Accepted: false, Score: -1000}, DownloadURL: "https://indexer.test/rejected",
			CreatedAt: now,
		}},
	}
	if _, err := store.SaveReleaseSearch(ctx, search, events.Event{
		ID: "search-selection-event", Type: "release.search.completed", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: json.RawMessage(`{"searchId":"search-selection"}`),
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, "candidate-rejected", "user:test", "correlation"); !errors.Is(err, app.ErrConflict) {
		t.Fatalf("rejected candidate selection error = %v", err)
	}
	selection, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, "candidate-selection", "user:test", "correlation")
	if err != nil {
		t.Fatal(err)
	}
	if selection.Request.Status != app.RequestStatusReleaseSelected || selection.Job.Status != app.JobStatusPending {
		t.Fatalf("selection = %#v", selection)
	}
	repeated, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, "candidate-selection", "user:test", "correlation")
	if err != nil || repeated.Job.ID != selection.Job.ID {
		t.Fatalf("idempotent selection = %#v, error = %v", repeated, err)
	}

	claimed, err := store.ClaimJob(ctx, "worker:test", now.Add(time.Second), now.Add(time.Minute))
	if err != nil {
		t.Fatal(err)
	}
	if claimed.ID != selection.Job.ID || claimed.Status != app.JobStatusRunning || claimed.Attempts != 1 {
		t.Fatalf("claimed job = %#v", claimed)
	}
	leaseOwner := claimed.LeaseOwner
	claimed.Status = app.JobStatusWaiting
	claimed.LastError = "waiting for VPN"
	claimed.AvailableAt = now.Add(time.Hour)
	claimed.UpdatedAt = now.Add(2 * time.Second)
	jobPayload, _ := json.Marshal(claimed)
	if _, err := store.UpdateJob(ctx, claimed, leaseOwner, events.Event{
		ID: "job-waiting-event", Type: "job.waiting", AggregateID: mediaRequest.ID,
		OccurredAt: claimed.UpdatedAt, Payload: jobPayload,
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := store.ClaimJob(ctx, "worker:early", now.Add(3*time.Second), now.Add(time.Minute)); !errors.Is(err, app.ErrNotFound) {
		t.Fatalf("early claim error = %v", err)
	}
	if err := store.WakeJobs(ctx, app.JobTypeAcquireRelease, now.Add(4*time.Second)); err != nil {
		t.Fatal(err)
	}
	woken, err := store.ClaimJob(ctx, "worker:woken", now.Add(4*time.Second), now.Add(time.Minute))
	if err != nil {
		t.Fatal(err)
	}
	if woken.ID != claimed.ID || woken.Attempts != 1 {
		t.Fatalf("woken job = %#v", woken)
	}

	if _, err := store.db.ExecContext(ctx, `UPDATE jobs SET status = ?, lease_owner = ?, lease_expires_at = ? WHERE id = ?`,
		app.JobStatusRunning, "worker:dead", formatTime(now.Add(-time.Minute)), claimed.ID); err != nil {
		t.Fatal(err)
	}
	recovered, err := store.ClaimJob(ctx, "worker:recovery", now.Add(5*time.Second), now.Add(time.Minute))
	if err != nil {
		t.Fatal(err)
	}
	if recovered.ID != claimed.ID || recovered.LeaseOwner != "worker:recovery" || recovered.Attempts != 2 {
		t.Fatalf("recovered job = %#v", recovered)
	}
}

func TestTorrentIntentIsEncryptedAndCancelledWithRequest(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	mediaRequest, err := service.CreateRequest(ctx, app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "329865"}, Title: "Arrival",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:test",
	})
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC()
	mediaRequest.Status = app.RequestStatusSearching
	mediaRequest.UpdatedAt = now
	payload, _ := json.Marshal(mediaRequest)
	if _, err := store.UpdateRequest(ctx, mediaRequest, app.RequestStatusRequested, events.Event{
		ID: "torrent-request-searching", Type: "request.searching", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: payload,
	}); err != nil {
		t.Fatal(err)
	}
	search := app.ReleaseSearchResult{
		ID: "torrent-search", RequestID: mediaRequest.ID, CreatedAt: now,
		Items: []app.ReleaseCandidate{{
			ID: "torrent-candidate", SearchID: "torrent-search", RequestID: mediaRequest.ID,
			IndexerID: "fixture", IndexerName: "Fixture", Title: "Arrival.2016.1080p.mkv",
			Decision:    scoring.Decision{Accepted: true, Score: 500},
			DownloadURL: "magnet:?xt=urn:btih:credential-bearing-source", CreatedAt: now,
		}},
	}
	if _, err := store.SaveReleaseSearch(ctx, search, events.Event{
		ID: "torrent-search-event", Type: "release.search.completed", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: json.RawMessage("{\"searchId\":\"torrent-search\"}"),
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, "torrent-candidate", "user:test", ""); err != nil {
		t.Fatal(err)
	}
	download, _, err := service.PrepareTorrentAcquisition(ctx, mediaRequest.ID, "torrent-candidate")
	if err != nil {
		t.Fatal(err)
	}
	download.Metainfo = []byte("private metainfo bytes")
	download.DownloadPath = "/data/torrents/private"
	files := []app.DownloadFile{{
		ID: "torrent-file", DownloadID: download.ID, Path: "Arrival.2016.mkv",
		Length: 1_000, CompletedBytes: 250, Selected: true,
	}}
	if err := service.SaveDownloadProgress(ctx, download, files); err != nil {
		t.Fatal(err)
	}
	staleRequest, err := service.GetRequest(ctx, mediaRequest.ID)
	if err != nil {
		t.Fatal(err)
	}
	loaded, err := service.GetDownload(ctx, download.ID)
	if err != nil || string(loaded.Metainfo) != "private metainfo bytes" || len(loaded.Files) != 1 {
		t.Fatalf("loaded download = %#v, error = %v", loaded, err)
	}
	public, _ := json.Marshal(loaded)
	if strings.Contains(string(public), "metainfo") || strings.Contains(string(public), "/data/torrents") ||
		strings.Contains(string(public), "credential-bearing-source") {
		t.Fatalf("public download exposed private state: %s", public)
	}
	var encryptedMetainfo string
	if err := store.db.QueryRowContext(ctx, "SELECT metainfo FROM downloads WHERE id = ?", download.ID).
		Scan(&encryptedMetainfo); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(encryptedMetainfo, "private metainfo") || !strings.HasPrefix(encryptedMetainfo, encryptedValuePrefix) {
		t.Fatalf("metainfo was not encrypted at rest: %q", encryptedMetainfo)
	}
	if _, err := service.CancelRequest(ctx, mediaRequest.ID, "user:test", ""); err != nil {
		t.Fatal(err)
	}
	download.State = app.DownloadStateDownloading
	if err := store.UpdateDownload(ctx, download, files); !errors.Is(err, app.ErrConflict) {
		t.Fatalf("stale download update error = %v", err)
	}
	previousStatus := staleRequest.Status
	staleRequest.Status = app.RequestStatusDownloading
	staleRequest.UpdatedAt = time.Now().UTC()
	stalePayload, _ := json.Marshal(staleRequest)
	if _, err := store.UpdateRequest(ctx, staleRequest, previousStatus, events.Event{
		ID: "stale-torrent-progress", Type: "request.downloading", AggregateID: staleRequest.ID,
		OccurredAt: staleRequest.UpdatedAt, Payload: stalePayload,
	}); !errors.Is(err, app.ErrConflict) {
		t.Fatalf("stale request update error = %v", err)
	}
	cancelled, err := service.GetDownload(ctx, download.ID)
	if err != nil || cancelled.State != app.DownloadStateCancelled {
		t.Fatalf("cancelled download = %#v, error = %v", cancelled, err)
	}
	cancelledRequest, err := service.GetRequest(ctx, mediaRequest.ID)
	if err != nil || cancelledRequest.Status != app.RequestStatusCancelled {
		t.Fatalf("cancelled request = %#v, error = %v", cancelledRequest, err)
	}
}

func containsBytes(value, wanted []byte) bool {
	for index := 0; index+len(wanted) <= len(value); index++ {
		match := true
		for offset := range wanted {
			if value[index+offset] != wanted[offset] {
				match = false
				break
			}
		}
		if match {
			return true
		}
	}
	return false
}

func TestSettingsCanBeStoredAndRemoved(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })

	if err := store.SetSetting(ctx, "catalog.tmdb.token", "token-value"); err != nil {
		t.Fatal(err)
	}
	var stored string
	if err := store.db.QueryRowContext(ctx, `SELECT value FROM app_settings WHERE key = ?`, "catalog.tmdb.token").Scan(&stored); err != nil {
		t.Fatal(err)
	}
	if stored == "token-value" || !strings.HasPrefix(stored, encryptedValuePrefix) {
		t.Fatalf("setting was not encrypted at rest: %q", stored)
	}
	value, err := store.Setting(ctx, "catalog.tmdb.token")
	if err != nil || value != "token-value" {
		t.Fatalf("value = %q, error = %v", value, err)
	}
	if err := store.SetSetting(ctx, "catalog.tmdb.token", ""); err != nil {
		t.Fatal(err)
	}
	value, err = store.Setting(ctx, "catalog.tmdb.token")
	if err != nil || value != "" {
		t.Fatalf("removed value = %q, error = %v", value, err)
	}
}
