package httpapi_test

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/catalog/tmdb"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/httpapi"
	sqlitestore "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/vpn"
)

type fakeReleaseSearcher struct{}

func (fakeReleaseSearcher) ValidateIndexer(app.IndexerConfiguration) error              { return nil }
func (fakeReleaseSearcher) TestIndexer(context.Context, app.IndexerConfiguration) error { return nil }
func (fakeReleaseSearcher) Search(_ context.Context, configurations []app.IndexerConfiguration, query app.ReleaseSearchQuery) (app.ReleaseSearchResult, error) {
	return app.ReleaseSearchResult{
		Indexers: []app.IndexerSearchStatus{{IndexerID: configurations[0].ID, IndexerName: configurations[0].Name, ResultCount: 1}},
		Items: []app.ReleaseCandidate{{
			IndexerID: configurations[0].ID, IndexerName: configurations[0].Name,
			Title: query.Request.Title + ".2024.1080p.WEB-DL", DownloadURL: "https://indexer.test/download?apikey=hidden",
			Decision: scoring.Decision{Accepted: true, Score: 400},
		}},
	}, nil
}

func TestCreateAndReadRequest(t *testing.T) {
	store, err := sqlitestore.Open(context.Background(), filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	handler := httpapi.New(app.NewService(store, nil, events.NewBus())).Handler()
	payload := []byte(`{
		"media":{"source":"tmdb","type":"movie","id":"335984"},
		"title":"Blade Runner 2049",
		"scope":{"kind":"movie"},
		"qualityProfile":"1080p-balanced",
		"requestedBy":"user:1"
	}`)
	request := httptest.NewRequest(http.MethodPost, "/api/media/v1/requests", bytes.NewReader(payload))
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Idempotency-Key", "test-request")
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusCreated {
		t.Fatalf("POST status = %d, body = %s", response.Code, response.Body.String())
	}
	var created app.MediaRequest
	if err := json.NewDecoder(response.Body).Decode(&created); err != nil {
		t.Fatal(err)
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet, "/api/media/v1/requests/"+created.ID, nil))
	if response.Code != http.StatusOK {
		t.Fatalf("GET status = %d, body = %s", response.Code, response.Body.String())
	}
	var fetched app.MediaRequest
	if err := json.NewDecoder(response.Body).Decode(&fetched); err != nil {
		t.Fatal(err)
	}
	if fetched.ID != created.ID || fetched.CorrelationID == "" {
		t.Fatalf("fetched request = %#v", fetched)
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet,
		"/api/media/v1/imports?requestId="+created.ID, nil))
	if response.Code != http.StatusOK || response.Header().Get("Cache-Control") != "no-store" ||
		!strings.Contains(response.Body.String(), `"items":[]`) {
		t.Fatalf("imports status = %d, cache = %q, body = %s", response.Code,
			response.Header().Get("Cache-Control"), response.Body.String())
	}

	response = httptest.NewRecorder()
	cancelRequest := httptest.NewRequest(http.MethodDelete, "/api/media/v1/requests/"+created.ID, nil)
	cancelRequest.Header.Set("X-Actor-ID", "agent:test")
	handler.ServeHTTP(response, cancelRequest)
	if response.Code != http.StatusOK {
		t.Fatalf("DELETE status = %d, body = %s", response.Code, response.Body.String())
	}
	var cancelled app.MediaRequest
	if err := json.NewDecoder(response.Body).Decode(&cancelled); err != nil {
		t.Fatal(err)
	}
	if cancelled.Status != app.RequestStatusCancelled {
		t.Fatalf("cancelled status = %q", cancelled.Status)
	}
}

func TestIndexerConfigurationAndReleaseSearchRoutesRedactSecrets(t *testing.T) {
	store, err := sqlitestore.Open(context.Background(), filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus(), app.WithReleaseSearcher(fakeReleaseSearcher{}))
	handler := httpapi.New(service).Handler()

	response := httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPost, "/api/media/v1/settings/indexers", strings.NewReader(`{
		"name":"Fixture","type":"torznab","baseUrl":"https://indexer.test/api","apiKey":"top-secret","enabled":true
	}`)))
	if response.Code != http.StatusCreated {
		t.Fatalf("create indexer status = %d, body = %s", response.Code, response.Body.String())
	}
	if strings.Contains(response.Body.String(), "top-secret") {
		t.Fatalf("create response exposed API key: %s", response.Body.String())
	}
	var configuration app.IndexerConfiguration
	if err := json.NewDecoder(response.Body).Decode(&configuration); err != nil {
		t.Fatal(err)
	}
	if !configuration.HasAPIKey || response.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("configuration = %#v, cache = %q", configuration, response.Header().Get("Cache-Control"))
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPost, "/api/media/v1/settings/indexers/"+configuration.ID+"/test", nil))
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), `"healthy":true`) {
		t.Fatalf("test indexer status = %d, body = %s", response.Code, response.Body.String())
	}

	mediaRequest, err := service.CreateRequest(context.Background(), app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "1"}, Title: "Fixture Movie",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:test",
	})
	if err != nil {
		t.Fatal(err)
	}
	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPost, "/api/media/v1/requests/"+mediaRequest.ID+"/releases/search", nil))
	if response.Code != http.StatusOK {
		t.Fatalf("search status = %d, body = %s", response.Code, response.Body.String())
	}
	if strings.Contains(response.Body.String(), "apikey") || strings.Contains(response.Body.String(), "hidden") {
		t.Fatalf("search response exposed download URL: %s", response.Body.String())
	}
	var releaseSearch app.ReleaseSearchResult
	if err := json.NewDecoder(response.Body).Decode(&releaseSearch); err != nil {
		t.Fatal(err)
	}
	if len(releaseSearch.Items) != 1 {
		t.Fatalf("release search = %#v", releaseSearch)
	}
	updated, err := service.GetRequest(context.Background(), mediaRequest.ID)
	if err != nil || updated.Status != app.RequestStatusSearching {
		t.Fatalf("request = %#v, error = %v", updated, err)
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet, "/api/media/v1/requests/"+mediaRequest.ID+"/releases", nil))
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), "Fixture Movie") {
		t.Fatalf("latest releases status = %d, body = %s", response.Code, response.Body.String())
	}

	response = httptest.NewRecorder()
	selectionRequest := httptest.NewRequest(http.MethodPost, "/api/media/v1/requests/"+mediaRequest.ID+
		"/releases/"+releaseSearch.Items[0].ID+"/select", nil)
	handler.ServeHTTP(response, selectionRequest)
	if response.Code != http.StatusAccepted {
		t.Fatalf("select release status = %d, body = %s", response.Code, response.Body.String())
	}
	if strings.Contains(response.Body.String(), "apikey") || strings.Contains(response.Body.String(), "hidden") {
		t.Fatalf("selection response exposed download URL: %s", response.Body.String())
	}
	var selection app.ReleaseSelection
	if err := json.NewDecoder(response.Body).Decode(&selection); err != nil {
		t.Fatal(err)
	}
	if selection.Request.Status != app.RequestStatusReleaseSelected ||
		selection.Request.SelectedReleaseID != releaseSearch.Items[0].ID || selection.Job.Status != app.JobStatusPending {
		t.Fatalf("selection = %#v", selection)
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet,
		"/api/media/v1/jobs?requestId="+mediaRequest.ID, nil))
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), selection.Job.ID) {
		t.Fatalf("list jobs status = %d, body = %s", response.Code, response.Body.String())
	}

	download, _, err := service.PrepareTorrentAcquisition(context.Background(), mediaRequest.ID, releaseSearch.Items[0].ID)
	if err != nil {
		t.Fatal(err)
	}
	download.Metainfo = []byte("private-metainfo")
	download.DownloadPath = "/data/torrents/private"
	download.TotalBytes = 1_000
	download.CompletedBytes = 250
	if err := service.SaveDownloadProgress(context.Background(), download, []app.DownloadFile{{
		ID: "file", DownloadID: download.ID, Path: "Fixture.Movie.2024.mkv",
		Length: 1_000, CompletedBytes: 250, Selected: true,
	}}); err != nil {
		t.Fatal(err)
	}
	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet,
		"/api/media/v1/downloads?requestId="+mediaRequest.ID, nil))
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), download.ID) ||
		!strings.Contains(response.Body.String(), "\"progress\":0.25") {
		t.Fatalf("list downloads status = %d, body = %s", response.Code, response.Body.String())
	}
	if response.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("download cache control = %q", response.Header().Get("Cache-Control"))
	}
	if strings.Contains(response.Body.String(), "private-metainfo") ||
		strings.Contains(response.Body.String(), "/data/torrents") ||
		strings.Contains(response.Body.String(), "apikey") {
		t.Fatalf("download response exposed private state: %s", response.Body.String())
	}
}

type fakeCatalogSettings struct {
	status tmdb.ConfigurationStatus
	token  string
}

func (settings *fakeCatalogSettings) Status(context.Context) (tmdb.ConfigurationStatus, error) {
	return settings.status, nil
}
func (settings *fakeCatalogSettings) Configure(_ context.Context, token string) (tmdb.ConfigurationStatus, error) {
	settings.token = token
	settings.status = tmdb.ConfigurationStatus{Configured: true, Source: "settings"}
	return settings.status, nil
}
func (settings *fakeCatalogSettings) Validate(context.Context) error { return nil }
func (settings *fakeCatalogSettings) Remove(context.Context) (tmdb.ConfigurationStatus, error) {
	settings.token = ""
	settings.status = tmdb.ConfigurationStatus{Source: "none"}
	return settings.status, nil
}

func TestTMDBSettingsNeverReturnToken(t *testing.T) {
	store, err := sqlitestore.Open(context.Background(), filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	settings := &fakeCatalogSettings{}
	handler := httpapi.New(app.NewService(store, nil, events.NewBus()), settings).Handler()
	request := httptest.NewRequest(http.MethodPut, "/api/media/v1/settings/tmdb", bytes.NewBufferString(`{"token":"secret-token"}`))
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusOK {
		t.Fatalf("PUT status = %d, body = %s", response.Code, response.Body.String())
	}
	if settings.token != "secret-token" {
		t.Fatalf("configured token = %q", settings.token)
	}
	if bytes.Contains(response.Body.Bytes(), []byte("secret-token")) {
		t.Fatalf("response exposed token: %s", response.Body.String())
	}
	if response.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("cache control = %q", response.Header().Get("Cache-Control"))
	}
}

func TestVPNSettingsRoutesRedactCredentialsAndRejectUnsafeEnablement(t *testing.T) {
	ctx := context.Background()
	store, err := sqlitestore.Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	manager, err := vpn.NewManager(ctx, store)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(manager.Close)
	handler := httpapi.New(app.NewService(store, nil, events.NewBus())).WithVPNSettings(manager).Handler()

	response := httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPut, "/api/media/v1/settings/vpn", strings.NewReader(`{
		"enabled":false,
		"controlUrl":"http://127.0.0.1:8000",
		"healthUrl":"http://127.0.0.1:9999",
		"authMode":"api_key",
		"username":"",
		"credential":"vpn-secret",
		"clearCredential":false
	}`)))
	if response.Code != http.StatusOK {
		t.Fatalf("save VPN status = %d, body = %s", response.Code, response.Body.String())
	}
	if strings.Contains(response.Body.String(), "vpn-secret") || !strings.Contains(response.Body.String(), `"hasCredential":true`) {
		t.Fatalf("VPN response did not redact credential: %s", response.Body.String())
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPut, "/api/media/v1/settings/vpn", strings.NewReader(`{
		"enabled":true,
		"controlUrl":"http://127.0.0.1:8000",
		"healthUrl":"http://127.0.0.1:9999",
		"authMode":"api_key",
		"username":"",
		"credential":"",
		"clearCredential":false
	}`)))
	if response.Code != http.StatusBadRequest || !strings.Contains(response.Body.String(), "shared network namespace") {
		t.Fatalf("unsafe VPN enable status = %d, body = %s", response.Code, response.Body.String())
	}

	response = httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodDelete, "/api/media/v1/settings/vpn", nil))
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), `"configured":false`) {
		t.Fatalf("remove VPN status = %d, body = %s", response.Code, response.Body.String())
	}
}

type fakeCatalog struct {
	discovered []app.CatalogResult
}

func (catalog *fakeCatalog) Search(context.Context, string, app.MediaType, int) ([]app.CatalogResult, error) {
	return catalog.discovered, nil
}

func (catalog *fakeCatalog) Discover(_ context.Context, _ app.MediaType, limit int) ([]app.CatalogResult, error) {
	if limit < len(catalog.discovered) {
		return catalog.discovered[:limit], nil
	}
	return catalog.discovered, nil
}

func (*fakeCatalog) Details(_ context.Context, mediaType app.MediaType, id string) (app.CatalogDetails, error) {
	return app.CatalogDetails{
		Media: app.MediaRef{Source: "tmdb", Type: mediaType, ID: id}, Title: "Severance", Year: 2022,
		Genres: []string{"Drama"}, Seasons: []app.CatalogSeason{{Number: 1, Name: "Season 1", EpisodeCount: 9}},
	}, nil
}

func (*fakeCatalog) Season(_ context.Context, id string, number int) (app.CatalogSeasonDetails, error) {
	return app.CatalogSeasonDetails{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeTV, ID: id}, Number: number, Name: "Season 1",
		Episodes: []app.CatalogEpisode{{Number: 1, Name: "Good News About Hell"}},
	}, nil
}

func TestCatalogBrowseRoutesAndRequestEnrichment(t *testing.T) {
	store, err := sqlitestore.Open(context.Background(), filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	catalog := &fakeCatalog{discovered: []app.CatalogResult{{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeTV, ID: "95396"}, Title: "Severance", Year: 2022,
	}}}
	handler := httpapi.New(app.NewService(store, catalog, events.NewBus())).Handler()

	createBody := bytes.NewBufferString(`{"media":{"source":"tmdb","type":"tv","id":"95396"},"title":"Severance","scope":{"kind":"season","season":1},"qualityProfile":"1080p","requestedBy":"user:1"}`)
	createResponse := httptest.NewRecorder()
	handler.ServeHTTP(createResponse, httptest.NewRequest(http.MethodPost, "/api/media/v1/requests", createBody))
	if createResponse.Code != http.StatusCreated {
		t.Fatalf("create status = %d, body = %s", createResponse.Code, createResponse.Body.String())
	}
	var created app.MediaRequest
	if err := json.NewDecoder(createResponse.Body).Decode(&created); err != nil {
		t.Fatal(err)
	}
	retryResponse := httptest.NewRecorder()
	retryBody := bytes.NewBufferString(`{"media":{"source":"tmdb","type":"tv","id":"95396"},"title":"Severance","scope":{"kind":"season","season":1},"qualityProfile":"1080p","requestedBy":"user:1"}`)
	handler.ServeHTTP(retryResponse, httptest.NewRequest(http.MethodPost, "/api/media/v1/requests", retryBody))
	var retried app.MediaRequest
	if err := json.NewDecoder(retryResponse.Body).Decode(&retried); err != nil {
		t.Fatal(err)
	}
	if retryResponse.Code != http.StatusCreated || retried.ID != created.ID {
		t.Fatalf("retry created duplicate: status=%d request=%#v", retryResponse.Code, retried)
	}

	discoverResponse := httptest.NewRecorder()
	handler.ServeHTTP(discoverResponse, httptest.NewRequest(http.MethodGet, "/api/media/v1/catalog/discover?type=tv&limit=24", nil))
	if discoverResponse.Code != http.StatusOK {
		t.Fatalf("discover status = %d, body = %s", discoverResponse.Code, discoverResponse.Body.String())
	}
	var discovered struct {
		Items []app.CatalogResult `json:"items"`
	}
	if err := json.NewDecoder(discoverResponse.Body).Decode(&discovered); err != nil {
		t.Fatal(err)
	}
	if len(discovered.Items) != 1 || discovered.Items[0].RequestID != created.ID {
		t.Fatalf("discovered = %#v", discovered.Items)
	}

	cancelResponse := httptest.NewRecorder()
	handler.ServeHTTP(cancelResponse, httptest.NewRequest(http.MethodDelete, "/api/media/v1/requests/"+created.ID, nil))
	if cancelResponse.Code != http.StatusOK {
		t.Fatalf("cancel status = %d, body = %s", cancelResponse.Code, cancelResponse.Body.String())
	}
	discoverResponse = httptest.NewRecorder()
	handler.ServeHTTP(discoverResponse, httptest.NewRequest(http.MethodGet, "/api/media/v1/catalog/discover?type=tv", nil))
	discovered.Items = nil
	if err := json.NewDecoder(discoverResponse.Body).Decode(&discovered); err != nil {
		t.Fatal(err)
	}
	if discovered.Items[0].RequestID != "" {
		t.Fatalf("cancelled request still enriched result: %#v", discovered.Items[0])
	}

	detailsResponse := httptest.NewRecorder()
	handler.ServeHTTP(detailsResponse, httptest.NewRequest(http.MethodGet, "/api/media/v1/catalog/tv/95396", nil))
	if detailsResponse.Code != http.StatusOK {
		t.Fatalf("details status = %d, body = %s", detailsResponse.Code, detailsResponse.Body.String())
	}
	var details app.CatalogDetails
	if err := json.NewDecoder(detailsResponse.Body).Decode(&details); err != nil {
		t.Fatal(err)
	}
	if details.Media.ID != "95396" || len(details.Seasons) != 1 {
		t.Fatalf("details = %#v", details)
	}

	seasonResponse := httptest.NewRecorder()
	handler.ServeHTTP(seasonResponse, httptest.NewRequest(http.MethodGet, "/api/media/v1/catalog/tv/95396/seasons/1", nil))
	if seasonResponse.Code != http.StatusOK {
		t.Fatalf("season status = %d, body = %s", seasonResponse.Code, seasonResponse.Body.String())
	}
	var season app.CatalogSeasonDetails
	if err := json.NewDecoder(seasonResponse.Body).Decode(&season); err != nil {
		t.Fatal(err)
	}
	if season.Number != 1 || len(season.Episodes) != 1 {
		t.Fatalf("season = %#v", season)
	}
}

func TestCatalogBrowseRejectsInvalidPaths(t *testing.T) {
	store, err := sqlitestore.Open(context.Background(), filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	handler := httpapi.New(app.NewService(store, &fakeCatalog{}, events.NewBus())).Handler()

	paths := []string{
		"/api/media/v1/catalog/discover",
		"/api/media/v1/catalog/discover?type=book",
		"/api/media/v1/catalog/book/1",
		"/api/media/v1/catalog/movie/nope",
		"/api/media/v1/catalog/tv/1/seasons/-1",
	}
	for _, path := range paths {
		t.Run(path, func(t *testing.T) {
			response := httptest.NewRecorder()
			handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet, path, nil))
			if response.Code != http.StatusBadRequest {
				t.Fatalf("status = %d, body = %s", response.Code, response.Body.String())
			}
		})
	}
}
