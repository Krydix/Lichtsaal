package tmdb

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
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
