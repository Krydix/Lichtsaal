package tmdb

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type memoryCredentials struct{ value string }

func (store *memoryCredentials) Setting(context.Context, string) (string, error) {
	return store.value, nil
}
func (store *memoryCredentials) SetSetting(_ context.Context, _ string, value string) error {
	store.value = value
	return nil
}

func TestProviderConfiguresValidTokenWithoutReturningIt(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.URL.Path != "/authentication" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		if request.Header.Get("Authorization") != "Bearer valid-token" {
			http.Error(response, "unauthorized", http.StatusUnauthorized)
			return
		}
		response.WriteHeader(http.StatusOK)
	}))
	defer server.Close()

	store := &memoryCredentials{}
	provider := NewProvider(store, "", "en-US", WithBaseURL(server.URL))
	status, err := provider.Configure(context.Background(), " valid-token ")
	if err != nil {
		t.Fatal(err)
	}
	if !status.Configured || status.Managed || status.Source != "settings" {
		t.Fatalf("status = %#v", status)
	}
	if store.value != "valid-token" {
		t.Fatalf("stored value = %q", store.value)
	}
}

func TestProviderRejectsInvalidTokenWithoutStoringIt(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		http.Error(response, "invalid", http.StatusUnauthorized)
	}))
	defer server.Close()

	store := &memoryCredentials{}
	provider := NewProvider(store, "", "en-US", WithBaseURL(server.URL))
	if _, err := provider.Configure(context.Background(), "invalid-token"); err == nil {
		t.Fatal("expected invalid token error")
	}
	if store.value != "" {
		t.Fatal("invalid token was stored")
	}
}

func TestProviderEnvironmentTokenIsManaged(t *testing.T) {
	provider := NewProvider(&memoryCredentials{}, "deployed-token", "en-US")
	status, err := provider.Status(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if !status.Configured || !status.Managed || status.Source != "environment" {
		t.Fatalf("status = %#v", status)
	}
	if _, err := provider.Configure(context.Background(), "replacement"); err == nil {
		t.Fatal("expected environment override conflict")
	}
}

func TestProviderDelegatesCatalogBrowseWithStoredToken(t *testing.T) {
	httpClient := jsonClient(t, func(request *http.Request) string {
		if request.Header.Get("Authorization") != "Bearer stored-token" {
			t.Fatalf("authorization = %q", request.Header.Get("Authorization"))
		}
		if request.URL.Path != "/discover/tv" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		return `{"page":1,"total_pages":1,"results":[{"id":95396,"name":"Severance","first_air_date":"2022-02-18"}]}`
	})
	provider := NewProvider(
		&memoryCredentials{value: "stored-token"}, "", "en-US",
		WithBaseURL("https://tmdb.test"), WithHTTPClient(httpClient),
	)

	results, err := provider.Discover(context.Background(), app.MediaTypeTV, 24)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 || results[0].Media.ID != "95396" || results[0].Title != "Severance" {
		t.Fatalf("results = %#v", results)
	}
}
