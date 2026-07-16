package tmdb

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

func TestSearchMoviesMapsResultsAndAuthentication(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.URL.Path != "/search/movie" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		if request.Header.Get("Authorization") != "Bearer test-token" {
			t.Fatalf("authorization = %q", request.Header.Get("Authorization"))
		}
		if request.URL.Query().Get("query") != "Arrival" || request.URL.Query().Get("include_adult") != "false" {
			t.Fatalf("unexpected query: %s", request.URL.RawQuery)
		}
		response.Header().Set("Content-Type", "application/json")
		_, _ = response.Write([]byte(`{"page":1,"total_pages":1,"results":[{"id":329865,"title":"Arrival","release_date":"2016-11-10","overview":"First contact.","poster_path":"/poster.jpg"}]}`))
	}))
	defer server.Close()

	client := New("test-token", "en-US", WithBaseURL(server.URL), WithImageURL("https://images.example/w500"))
	results, err := client.Search(context.Background(), "Arrival", app.MediaTypeMovie, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 {
		t.Fatalf("len(results) = %d", len(results))
	}
	result := results[0]
	if result.Media.Source != "tmdb" || result.Media.ID != "329865" || result.Media.Type != app.MediaTypeMovie {
		t.Fatalf("media = %#v", result.Media)
	}
	if result.Title != "Arrival" || result.Year != 2016 || result.PosterURL != "https://images.example/w500/poster.jpg" {
		t.Fatalf("result = %#v", result)
	}
}

func TestSearchTVPaginatesToLimit(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		response.Header().Set("Content-Type", "application/json")
		if request.URL.Path != "/search/tv" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		if request.URL.Query().Get("page") == "1" {
			_, _ = response.Write([]byte(`{"page":1,"total_pages":2,"results":[{"id":1,"name":"One","first_air_date":"2020-01-01"}]}`))
			return
		}
		_, _ = response.Write([]byte(`{"page":2,"total_pages":2,"results":[{"id":2,"name":"Two","first_air_date":"2021-01-01"}]}`))
	}))
	defer server.Close()

	client := New("test-token", "en-US", WithBaseURL(server.URL))
	results, err := client.Search(context.Background(), "show", app.MediaTypeTV, 2)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 2 || results[1].Title != "Two" || results[1].Media.Type != app.MediaTypeTV {
		t.Fatalf("results = %#v", results)
	}
}

func TestSearchWithoutTokenIsNotConfigured(t *testing.T) {
	client := New("", "en-US")
	_, err := client.Search(context.Background(), "Arrival", app.MediaTypeMovie, 10)
	if err != app.ErrNotConfigured {
		t.Fatalf("error = %v", err)
	}
}

func TestSearchReportsProviderError(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		http.Error(response, "rate limited", http.StatusTooManyRequests)
	}))
	defer server.Close()

	client := New("test-token", "en-US", WithBaseURL(server.URL))
	_, err := client.Search(context.Background(), "Arrival", app.MediaTypeMovie, 10)
	if err == nil {
		t.Fatal("expected an error")
	}
}
