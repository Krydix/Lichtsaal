package main

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/jobs"
	sqlitestore "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releaseflow"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
)

func TestDiscoverJackettAPIKey(t *testing.T) {
	configPath := filepath.Join(t.TempDir(), "ServerConfig.json")
	if err := os.WriteFile(configPath, []byte(`{"APIKey":"generated-key"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	key, err := discoverJackettAPIKey("", configPath)
	if err != nil || key != "generated-key" {
		t.Fatalf("key = %q, err = %v", key, err)
	}
	key, err = discoverJackettAPIKey("explicit-key", configPath)
	if err != nil || key != "explicit-key" {
		t.Fatalf("explicit key = %q, err = %v", key, err)
	}
}

func TestConfigureJackettFlareSolverr(t *testing.T) {
	var posted map[string]any
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.URL.Query().Get("apikey") != "generated-key" {
			t.Fatalf("apikey = %q", request.URL.Query().Get("apikey"))
		}
		switch request.Method {
		case http.MethodGet:
			_ = json.NewEncoder(response).Encode(map[string]any{
				"port": 9117, "flaresolverrurl": "", "flaresolverr_maxtimeout": 55000,
			})
		case http.MethodPost:
			if err := json.NewDecoder(request.Body).Decode(&posted); err != nil {
				t.Fatal(err)
			}
			response.WriteHeader(http.StatusNoContent)
		default:
			response.WriteHeader(http.StatusMethodNotAllowed)
		}
	}))
	defer server.Close()

	if err := configureJackettFlareSolverr(context.Background(), server.URL, "generated-key",
		"http://flaresolverr:8191/"); err != nil {
		t.Fatal(err)
	}
	if posted["flaresolverrurl"] != "http://flaresolverr:8191" || posted["port"] != float64(9117) {
		t.Fatalf("posted = %#v", posted)
	}
}

func TestAcquisitionRunnerStopsAtVisibleVPNGate(t *testing.T) {
	ctx := context.Background()
	store, err := sqlitestore.Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	bus := events.NewBus()
	service := app.NewService(store, nil, bus)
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
	requestPayload, _ := json.Marshal(mediaRequest)
	if _, err := store.UpdateRequest(ctx, mediaRequest, app.RequestStatusRequested, events.Event{
		ID: "request-searching", Type: "request.searching", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: requestPayload,
	}); err != nil {
		t.Fatal(err)
	}
	search := app.ReleaseSearchResult{
		ID: "search", RequestID: mediaRequest.ID, CreatedAt: now,
		Items: []app.ReleaseCandidate{{
			ID: "candidate", SearchID: "search", RequestID: mediaRequest.ID, IndexerID: "fixture",
			IndexerName: "Fixture", Title: "Arrival.2016.1080p.WEB-DL",
			Decision:    scoring.Decision{Accepted: true, Score: 500},
			DownloadURL: "magnet:?xt=urn:btih:must-remain-private", CreatedAt: now,
		}},
	}
	if _, err := store.SaveReleaseSearch(ctx, search, events.Event{
		ID: "release-search", Type: "release.search.completed", AggregateID: mediaRequest.ID,
		OccurredAt: now, Payload: json.RawMessage(`{"searchId":"search"}`),
	}); err != nil {
		t.Fatal(err)
	}
	selection, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, "candidate", "user:test", "correlation")
	if err != nil {
		t.Fatal(err)
	}

	runnerContext, cancel := context.WithCancel(context.Background())
	runner := jobs.New(store, bus, map[string]jobs.Handler{
		app.JobTypeAcquireRelease: acquisitionHandler(service, nil, nil),
	})
	done := make(chan struct{})
	go func() {
		defer close(done)
		runner.Run(runnerContext)
	}()
	t.Cleanup(func() {
		cancel()
		<-done
	})

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		updatedRequest, requestErr := service.GetRequest(ctx, mediaRequest.ID)
		updatedJob, jobErr := service.GetJob(ctx, selection.Job.ID)
		if requestErr == nil && jobErr == nil && updatedRequest.Status == app.RequestStatusAwaitingVPN &&
			updatedJob.Status == app.JobStatusWaiting {
			if !strings.Contains(updatedJob.LastError, "VPN controller is not configured") ||
				!strings.Contains(updatedRequest.Error, "safely paused") {
				t.Fatalf("request = %#v, job = %#v", updatedRequest, updatedJob)
			}
			encoded, _ := json.Marshal(struct {
				Request app.MediaRequest `json:"request"`
				Job     app.Job          `json:"job"`
			}{updatedRequest, updatedJob})
			if strings.Contains(string(encoded), "must-remain-private") {
				t.Fatalf("public workflow state exposed provider URL: %s", encoded)
			}
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("acquisition job did not reach the fail-closed VPN waiting state")
}

func TestBootstrapJackettIndexersCreatesAndUpdatesIndividualFeeds(t *testing.T) {
	ctx := context.Background()
	store, err := sqlitestore.Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus(), app.WithReleaseSearcher(releaseflow.New()))
	endpoint := "http://jackett:9117/api/v2.0/indexers/all/results/torznab/"
	if err := bootstrapJackettIndexer(ctx, service, endpoint, "legacy-key", true); err != nil {
		t.Fatal(err)
	}
	if err := bootstrapJackettIndexers(ctx, service, endpoint, "first-key", true, "1337x,therarbg"); err != nil {
		t.Fatal(err)
	}
	if err := bootstrapJackettIndexers(ctx, service, endpoint, "rotated-key", false, "1337x,therarbg"); err != nil {
		t.Fatal(err)
	}
	indexers, err := service.ListIndexers(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if len(indexers) != 2 {
		t.Fatalf("indexers = %#v", indexers)
	}
	for _, indexer := range indexers {
		id := jackettIndexerID(indexer.BaseURL)
		if (id != "1337x" && id != "therarbg") || indexer.Name != jackettIndexerNames[id] ||
			indexer.APIKey != "rotated-key" || indexer.Enabled {
			t.Fatalf("indexer = %#v", indexer)
		}
	}
}
