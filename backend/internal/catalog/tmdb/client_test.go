package tmdb

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type roundTripFunc func(*http.Request) (*http.Response, error)

func (function roundTripFunc) RoundTrip(request *http.Request) (*http.Response, error) {
	return function(request)
}

func jsonClient(t *testing.T, handler func(*http.Request) string) *http.Client {
	t.Helper()
	return &http.Client{Transport: roundTripFunc(func(request *http.Request) (*http.Response, error) {
		payload := handler(request)
		return &http.Response{
			StatusCode: http.StatusOK,
			Header:     http.Header{"Content-Type": []string{"application/json"}},
			Body:       io.NopCloser(strings.NewReader(payload)),
			Request:    request,
		}, nil
	})}
}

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

func TestDiscoverMapsProviderResponse(t *testing.T) {
	httpClient := jsonClient(t, func(request *http.Request) string {
		if request.URL.Path != "/discover/movie" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		if request.URL.Query().Get("sort_by") != "popularity.desc" || request.URL.Query().Get("include_adult") != "false" {
			t.Fatalf("query = %q", request.URL.RawQuery)
		}
		if request.Header.Get("Authorization") != "Bearer test-token" {
			t.Fatalf("authorization = %q", request.Header.Get("Authorization"))
		}
		return `{"page":1,"total_pages":1,"results":[{"id":603,"title":"The Matrix","release_date":"1999-03-30","overview":"Reality is a simulation.","poster_path":"/matrix.jpg"}]}`
	})
	client := New("test-token", "en-US", WithBaseURL("https://tmdb.test"), WithImageURL("https://images.test/w500"), WithHTTPClient(httpClient))

	results, err := client.Discover(context.Background(), app.MediaTypeMovie, 24)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 || results[0].Media.ID != "603" || results[0].Title != "The Matrix" || results[0].Year != 1999 {
		t.Fatalf("results = %#v", results)
	}
	if results[0].PosterURL != "https://images.test/w500/matrix.jpg" {
		t.Fatalf("poster URL = %q", results[0].PosterURL)
	}
}

func TestDetailsMapsMovieAndTVWithoutProviderJSON(t *testing.T) {
	tests := []struct {
		name      string
		mediaType app.MediaType
		path      string
		payload   string
		assert    func(*testing.T, app.CatalogDetails)
	}{
		{
			name: "movie", mediaType: app.MediaTypeMovie, path: "/movie/603",
			payload: `{"id":603,"title":"The Matrix","overview":"Simulation.","poster_path":"/poster.jpg","backdrop_path":"/backdrop.jpg","release_date":"1999-03-30","runtime":136,"genres":[{"id":28,"name":"Action"}]}`,
			assert: func(t *testing.T, details app.CatalogDetails) {
				if details.Title != "The Matrix" || details.ReleaseDate != "1999-03-30" || details.RuntimeMinutes != 136 || len(details.Genres) != 1 {
					t.Fatalf("details = %#v", details)
				}
			},
		},
		{
			name: "tv", mediaType: app.MediaTypeTV, path: "/tv/95396",
			payload: `{"id":95396,"name":"Severance","first_air_date":"2022-02-18","episode_run_time":[0,48],"genres":[{"name":"Drama"}],"seasons":[{"air_date":"2022-02-18","episode_count":9,"name":"Season 1","poster_path":"/s1.jpg","season_number":1}]}`,
			assert: func(t *testing.T, details app.CatalogDetails) {
				if details.Title != "Severance" || details.RuntimeMinutes != 48 || len(details.Seasons) != 1 || details.Seasons[0].EpisodeCount != 9 {
					t.Fatalf("details = %#v", details)
				}
			},
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			httpClient := jsonClient(t, func(request *http.Request) string {
				if request.URL.Path != test.path || request.URL.Query().Get("language") != "en-US" {
					t.Fatalf("request = %s?%s", request.URL.Path, request.URL.RawQuery)
				}
				return test.payload
			})
			client := New("token", "en-US", WithBaseURL("https://tmdb.test"), WithImageURL("https://images.test/w500"), WithHTTPClient(httpClient))
			details, err := client.Details(context.Background(), test.mediaType, strings.TrimPrefix(test.path, "/"+string(test.mediaType)+"/"))
			if err != nil {
				t.Fatal(err)
			}
			test.assert(t, details)
		})
	}
}

func TestSeasonMapsEpisodes(t *testing.T) {
	httpClient := jsonClient(t, func(request *http.Request) string {
		if request.URL.Path != "/tv/95396/season/1" {
			t.Fatalf("path = %q", request.URL.Path)
		}
		return `{"name":"Season 1","overview":"Office mysteries.","poster_path":"/season.jpg","season_number":1,"episodes":[{"air_date":"2022-02-18","episode_number":1,"name":"Good News About Hell","overview":"Mark starts work.","still_path":"/episode.jpg"}]}`
	})
	client := New("token", "en-US", WithBaseURL("https://tmdb.test"), WithImageURL("https://images.test/w500"), WithHTTPClient(httpClient))

	season, err := client.Season(context.Background(), "95396", 1)
	if err != nil {
		t.Fatal(err)
	}
	if season.Media.Type != app.MediaTypeTV || season.Number != 1 || len(season.Episodes) != 1 || season.Episodes[0].Number != 1 {
		t.Fatalf("season = %#v", season)
	}
	if season.Episodes[0].StillURL != "https://images.test/w500/episode.jpg" {
		t.Fatalf("still URL = %q", season.Episodes[0].StillURL)
	}
}

func TestCatalogBrowseValidatesIdentifiers(t *testing.T) {
	client := New("token", "en-US", WithHTTPClient(jsonClient(t, func(*http.Request) string {
		t.Fatal("HTTP should not be called")
		return ""
	})))
	if _, err := client.Details(context.Background(), app.MediaTypeMovie, "not-an-id"); err == nil {
		t.Fatal("expected invalid id error")
	}
	if _, err := client.Season(context.Background(), "1", -1); err == nil {
		t.Fatal("expected invalid season error")
	}
}
