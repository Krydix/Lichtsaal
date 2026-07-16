package httpapi_test

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/catalog/tmdb"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/httpapi"
	sqlitestore "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
)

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

	createBody := bytes.NewBufferString(`{"media":{"source":"tmdb","type":"tv","id":"95396"},"title":"Severance","scope":{"kind":"show"},"qualityProfile":"1080p","requestedBy":"user:1"}`)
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
	retryBody := bytes.NewBufferString(`{"media":{"source":"tmdb","type":"tv","id":"95396"},"title":"Severance","scope":{"kind":"show"},"qualityProfile":"1080p","requestedBy":"user:1"}`)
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
