package torznab

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/indexers"
)

const movieFixture = `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed">
  <channel>
    <item>
      <title>Arrival.2016.1080p.BluRay.x264</title>
      <guid isPermaLink="false">release-42</guid>
      <link>/api?t=get&amp;id=42</link>
      <enclosure url="/download/42.torrent" length="7340032000" type="application/x-bittorrent" />
      <size>7340032000</size>
      <pubDate>Thu, 10 Nov 2016 20:00:00 +0000</pubDate>
      <category>2000</category>
      <torznab:attr name="category" value="2040" />
      <torznab:attr name="seeders" value="37" />
      <torznab:attr name="peers" value="45" />
      <torznab:attr name="infohash" value="0123456789abcdef0123456789abcdef01234567" />
      <torznab:attr name="language" value="en" />
      <torznab:attr name="language" value="de" />
    </item>
  </channel>
</rss>`

func TestSearchMovieBuildsQueryAndParsesExtendedFeed(t *testing.T) {
	var baseURL string
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		query := request.URL.Query()
		for key, expected := range map[string]string{
			"t": "movie", "q": "Arrival", "year": "2016", "imdbid": "tt2543164",
			"cat": "2000,2040", "extended": "1", "apikey": "secret", "limit": "25", "offset": "5",
		} {
			if actual := query.Get(key); actual != expected {
				t.Errorf("query[%s] = %q, want %q", key, actual, expected)
			}
		}
		if request.Header.Get("Accept") == "" || request.Header.Get("User-Agent") == "" {
			t.Error("expected protocol headers")
		}
		response.Header().Set("Content-Type", "application/rss+xml")
		_, _ = response.Write([]byte(movieFixture))
	}))
	defer server.Close()
	baseURL = server.URL

	client := newTestClient(t, Config{Name: "fixture", BaseURL: baseURL, APIKey: "secret", HTTPClient: server.Client()})
	results, err := client.Search(context.Background(), indexers.Query{
		MediaType: indexers.MediaTypeMovie, Title: "Arrival", Year: 2016,
		ExternalIDs: map[string]string{"IMDb": "tt2543164"}, Categories: []int{2000, 2040}, Limit: 25, Offset: 5,
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 {
		t.Fatalf("len(results) = %d", len(results))
	}
	release := results[0]
	if release.Indexer != "fixture" || release.ID != "release-42" || release.GUID != "release-42" {
		t.Fatalf("identity = %#v", release)
	}
	if release.Link != server.URL+"/api?t=get&id=42" || release.DownloadURL != server.URL+"/download/42.torrent" {
		t.Fatalf("URLs: link=%q download=%q", release.Link, release.DownloadURL)
	}
	if release.InfoHash != "0123456789ABCDEF0123456789ABCDEF01234567" || release.Size != 7340032000 {
		t.Fatalf("payload facts = %#v", release)
	}
	if release.Seeders != 37 || release.Peers != 45 || len(release.Categories) != 2 {
		t.Fatalf("swarm/categories = %#v", release)
	}
	if got := release.Attributes["language"]; len(got) != 2 || got[0] != "en" || got[1] != "de" {
		t.Fatalf("language attrs = %#v", got)
	}
	if release.PublishedAt.Format(time.RFC3339) != "2016-11-10T20:00:00Z" {
		t.Fatalf("published = %s", release.PublishedAt)
	}
}

func TestSearchTVUsesTVParametersAndMagnet(t *testing.T) {
	season, episode := 2, 7
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		query := request.URL.Query()
		for key, expected := range map[string]string{
			"t": "tvsearch", "q": "Severance", "season": "2", "ep": "7", "tvdbid": "371980", "tvmazeid": "47887",
		} {
			if query.Get(key) != expected {
				t.Errorf("query[%s] = %q, want %q", key, query.Get(key), expected)
			}
		}
		_, _ = response.Write([]byte(`<rss><channel><item>
          <title>Severance.S02E07.1080p.WEB-DL</title>
          <guid isPermaLink="true">magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA</guid>
          <torznab:attr xmlns:torznab="urn:torznab" name="seeders" value="10" />
          <torznab:attr xmlns:torznab="urn:torznab" name="leechers" value="3" />
        </item></channel></rss>`))
	}))
	defer server.Close()

	client := newTestClient(t, Config{BaseURL: server.URL, HTTPClient: server.Client()})
	results, err := client.Search(context.Background(), indexers.Query{
		MediaType: indexers.MediaTypeTV, Title: "Severance", Season: &season, Episode: &episode,
		ExternalIDs: map[string]string{"tvdb": "371980", "tvmaze": "47887"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 || !strings.HasPrefix(results[0].DownloadURL, "magnet:") {
		t.Fatalf("results = %#v", results)
	}
	if results[0].InfoHash != strings.Repeat("A", 40) || results[0].Peers != 13 {
		t.Fatalf("magnet/swarm = %#v", results[0])
	}
}

func TestSearchAcceptsMagnetInLink(t *testing.T) {
	const infoHash = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		_, _ = response.Write([]byte(`<rss><channel><item>
			<title>Arrival.2016.1080p.BluRay.x264</title>
			<guid isPermaLink="false">release-magnet-link</guid>
			<link>magnet:?xt=urn:btih:` + infoHash + `</link>
		</item></channel></rss>`))
	}))
	defer server.Close()

	client := newTestClient(t, Config{Name: "fixture", BaseURL: server.URL, HTTPClient: server.Client()})
	results, err := client.Search(context.Background(), indexers.Query{
		MediaType: indexers.MediaTypeMovie,
		Title:     "Arrival",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 {
		t.Fatalf("results = %#v", results)
	}
	if results[0].DownloadURL != "magnet:?xt=urn:btih:"+infoHash {
		t.Fatalf("download URL = %q", results[0].DownloadURL)
	}
	if results[0].InfoHash != infoHash {
		t.Fatalf("info hash = %q", results[0].InfoHash)
	}
}

func TestSearchPropagatesContextCancellation(t *testing.T) {
	started := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, request *http.Request) {
		close(started)
		<-request.Context().Done()
	}))
	defer server.Close()
	client := newTestClient(t, Config{BaseURL: server.URL, HTTPClient: server.Client()})
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		_, err := client.Search(ctx, indexers.Query{MediaType: indexers.MediaTypeMovie, Title: "Arrival"})
		done <- err
	}()
	<-started
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("error = %v", err)
	}
}

func TestSearchReportsNonSuccessStatus(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		http.Error(response, "rate limited", http.StatusTooManyRequests)
	}))
	defer server.Close()
	client := newTestClient(t, Config{BaseURL: server.URL, HTTPClient: server.Client()})
	_, err := client.Search(context.Background(), indexers.Query{MediaType: indexers.MediaTypeMovie, Title: "Arrival"})
	var statusError *HTTPStatusError
	if !errors.As(err, &statusError) || statusError.StatusCode != http.StatusTooManyRequests || !strings.Contains(err.Error(), "rate limited") {
		t.Fatalf("error = %#v", err)
	}
}

func TestSearchRetriesWithoutUnsupportedExternalID(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		requests++
		query := request.URL.Query()
		if requests == 1 {
			if query.Get("tmdbid") != "329865" {
				t.Fatalf("first request tmdbid = %q", query.Get("tmdbid"))
			}
			response.WriteHeader(http.StatusBadRequest)
			_, _ = response.Write([]byte(`<?xml version="1.0"?><error code="203" description="Function Not Available: tmdbid is not supported for movie search by this indexer" />`))
			return
		}
		if query.Get("tmdbid") != "" {
			t.Fatalf("fallback request tmdbid = %q", query.Get("tmdbid"))
		}
		if query.Get("q") != "Arrival" || query.Get("year") != "2016" {
			t.Fatalf("fallback query = %q", request.URL.RawQuery)
		}
		_, _ = response.Write([]byte(movieFixture))
	}))
	defer server.Close()

	client := newTestClient(t, Config{Name: "fixture", BaseURL: server.URL, HTTPClient: server.Client()})
	results, err := client.Search(context.Background(), indexers.Query{
		MediaType: indexers.MediaTypeMovie,
		Title:     "Arrival",
		Year:      2016,
		ExternalIDs: map[string]string{
			"tmdb": "329865",
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	if requests != 2 {
		t.Fatalf("requests = %d, want 2", requests)
	}
	if len(results) != 1 {
		t.Fatalf("results = %#v", results)
	}
}

func TestSearchDoesNotRetryUnrelatedBadRequest(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		requests++
		response.WriteHeader(http.StatusBadRequest)
		_, _ = response.Write([]byte(`<error code="100" description="Incorrect user credentials" />`))
	}))
	defer server.Close()

	client := newTestClient(t, Config{Name: "fixture", BaseURL: server.URL, HTTPClient: server.Client()})
	_, err := client.Search(context.Background(), indexers.Query{
		MediaType:   indexers.MediaTypeMovie,
		Title:       "Arrival",
		ExternalIDs: map[string]string{"tmdb": "329865"},
	})
	if err == nil {
		t.Fatal("expected search error")
	}
	if requests != 1 {
		t.Fatalf("requests = %d, want 1", requests)
	}
}

func TestSearchReportsTorznabErrorDocument(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		_, _ = response.Write([]byte(`<error code="100" description="Incorrect user credentials" />`))
	}))
	defer server.Close()
	client := newTestClient(t, Config{BaseURL: server.URL, HTTPClient: server.Client()})
	_, err := client.Search(context.Background(), indexers.Query{MediaType: indexers.MediaTypeMovie, Title: "Arrival"})
	var providerError *ProviderError
	if !errors.As(err, &providerError) || providerError.Code != "100" {
		t.Fatalf("error = %#v", err)
	}
}

func TestSearchRejectsUnsafeAndInvalidResponses(t *testing.T) {
	tests := []struct {
		name        string
		contentType string
		body        string
		maxBytes    int64
	}{
		{name: "HTML content type", contentType: "text/html", body: `<rss><channel /></rss>`},
		{name: "HTML body", body: `<html><body>login</body></html>`},
		{name: "DTD", body: `<!DOCTYPE rss><rss><channel /></rss>`},
		{name: "malformed XML", body: `<rss><channel>`},
		{name: "wrong root", body: `<feed />`},
		{name: "unsafe URL", body: `<rss><channel><item><title>bad</title><link>file:///etc/passwd</link></item></channel></rss>`},
		{name: "oversized", body: `<rss><channel /></rss>`, maxBytes: 4},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
				response.Header().Set("Content-Type", test.contentType)
				_, _ = response.Write([]byte(test.body))
			}))
			defer server.Close()
			config := Config{BaseURL: server.URL, HTTPClient: server.Client(), MaxResponseBytes: test.maxBytes}
			client := newTestClient(t, config)
			_, err := client.Search(context.Background(), indexers.Query{MediaType: indexers.MediaTypeMovie, Title: "test"})
			if !errors.Is(err, ErrInvalidResponse) {
				t.Fatalf("error = %v", err)
			}
		})
	}
}

func TestNewRejectsUnsafeBaseURLs(t *testing.T) {
	for _, value := range []string{"", "file:///tmp/indexer", "https://user:secret@example.com/api", "https://example.com/api?q=x"} {
		t.Run(fmt.Sprintf("%q", value), func(t *testing.T) {
			if _, err := New(Config{BaseURL: value}); err == nil {
				t.Fatalf("accepted unsafe URL %q", value)
			}
		})
	}
}

func newTestClient(t *testing.T, config Config) *Client {
	t.Helper()
	client, err := New(config)
	if err != nil {
		t.Fatal(err)
	}
	return client
}
