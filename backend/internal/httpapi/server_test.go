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
