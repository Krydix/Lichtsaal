package releaseflow

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

func TestSearchParsesScoresExplainsAndSortsCandidates(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.URL.Query().Get("apikey") != "secret" {
			t.Fatalf("apikey = %q", request.URL.Query().Get("apikey"))
		}
		if request.URL.Query().Get("t") == "caps" {
			response.Header().Set("Content-Type", "application/xml")
			_, _ = fmt.Fprint(response, `<caps><searching><movie-search available="yes" /></searching></caps>`)
			return
		}
		response.Header().Set("Content-Type", "application/rss+xml")
		_, _ = fmt.Fprint(response, `<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
			<item><title>Blade.Runner.2049.2017.1080p.BluRay.x265-GROUP</title><guid>good</guid><link>https://indexer.test/good</link><size>12000000000</size><torznab:attr name="seeders" value="42" /></item>
			<item><title>Blade.Runner.2049.2017.2160p.WEB-DL.x265-GROUP</title><guid>wrong-quality</guid><link>https://indexer.test/4k</link><torznab:attr name="seeders" value="100" /></item>
			<item><title>Blade.Runner.1982.1080p.BluRay.x264-GROUP</title><guid>wrong-title</guid><link>https://indexer.test/wrong</link><torznab:attr name="seeders" value="200" /></item>
		</channel></rss>`)
	}))
	defer server.Close()

	service := New()
	configuration := app.IndexerConfiguration{ID: "indexer-1", Name: "Fixture", Type: app.IndexerTypeTorznab, BaseURL: server.URL, APIKey: "secret", Enabled: true}
	if err := service.TestIndexer(context.Background(), configuration); err != nil {
		t.Fatal(err)
	}
	result, err := service.Search(context.Background(), []app.IndexerConfiguration{configuration}, app.ReleaseSearchQuery{
		Request: app.MediaRequest{
			ID: "request-1", Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "335984"},
			Title: "Blade Runner 2049", Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p",
		},
		Year: 2017,
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Indexers) != 1 || result.Indexers[0].ResultCount != 3 {
		t.Fatalf("indexer statuses = %#v", result.Indexers)
	}
	if len(result.Items) != 3 {
		t.Fatalf("items = %#v", result.Items)
	}
	if !result.Items[0].Decision.Accepted || result.Items[0].Parsed.Title != "Blade Runner 2049" {
		t.Fatalf("best item = %#v", result.Items[0])
	}
	if result.Items[1].Decision.Accepted || result.Items[2].Decision.Accepted {
		t.Fatalf("rejected items were accepted: %#v", result.Items[1:])
	}
	if result.Items[0].DownloadURL == "" {
		t.Fatal("server-side download URL was not retained")
	}
}

func TestSearchReportsPartialIndexerFailure(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		response.WriteHeader(http.StatusUnauthorized)
		_, _ = response.Write([]byte("credential secret rejected"))
	}))
	defer server.Close()
	service := New()
	result, err := service.Search(context.Background(), []app.IndexerConfiguration{{
		ID: "broken", Name: "Broken", Type: app.IndexerTypeTorznab, BaseURL: server.URL, APIKey: "secret", Enabled: true,
	}}, app.ReleaseSearchQuery{Request: app.MediaRequest{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "1"}, Title: "Movie",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "any",
	}})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Indexers) != 1 || result.Indexers[0].Error == "" || len(result.Items) != 0 {
		t.Fatalf("result = %#v", result)
	}
	if strings.Contains(result.Indexers[0].Error, "secret") || !strings.Contains(result.Indexers[0].Error, "[redacted]") {
		t.Fatalf("provider error was not redacted: %q", result.Indexers[0].Error)
	}
}

func TestSearchReturnsFastResultsWithoutWaitingForSlowIndexer(t *testing.T) {
	fast := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		response.Header().Set("Content-Type", "application/rss+xml")
		_, _ = fmt.Fprint(response, `<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
			<item><title>Arrival.2016.1080p.WEB-DL.x265-GROUP</title><guid>fast</guid><link>magnet:?xt=urn:btih:0123456789012345678901234567890123456789</link><torznab:attr name="seeders" value="30" /></item>
		</channel></rss>`)
	}))
	defer fast.Close()

	slow := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, request *http.Request) {
		<-request.Context().Done()
	}))
	defer slow.Close()

	service := New(WithSearchTimeout(2*time.Second), WithFastResultGrace(40*time.Millisecond))
	started := time.Now()
	result, err := service.Search(context.Background(), []app.IndexerConfiguration{
		{ID: "slow", Name: "1337x", Type: app.IndexerTypeTorznab, BaseURL: slow.URL, Enabled: true},
		{ID: "fast", Name: "TheRARBG", Type: app.IndexerTypeTorznab, BaseURL: fast.URL, Enabled: true},
	}, app.ReleaseSearchQuery{Request: app.MediaRequest{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "329865"}, Title: "Arrival",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p",
	}, Year: 2016})
	if err != nil {
		t.Fatal(err)
	}
	if elapsed := time.Since(started); elapsed >= time.Second {
		t.Fatalf("search waited %s for slow indexer", elapsed)
	}
	if len(result.Items) != 1 || result.Items[0].IndexerName != "TheRARBG" {
		t.Fatalf("items = %#v", result.Items)
	}
	if len(result.Indexers) != 2 || result.Indexers[0].IndexerName != "1337x" ||
		!strings.Contains(result.Indexers[0].Error, "fast-result window") || result.Indexers[1].ResultCount != 1 {
		t.Fatalf("indexer statuses = %#v", result.Indexers)
	}
}

func TestSearchBoundsWaitWhenNoIndexerFindsResults(t *testing.T) {
	slow := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, request *http.Request) {
		<-request.Context().Done()
	}))
	defer slow.Close()

	service := New(WithSearchTimeout(40 * time.Millisecond))
	started := time.Now()
	result, err := service.Search(context.Background(), []app.IndexerConfiguration{{
		ID: "slow", Name: "Slow", Type: app.IndexerTypeTorznab, BaseURL: slow.URL, Enabled: true,
	}}, app.ReleaseSearchQuery{Request: app.MediaRequest{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "1"}, Title: "Movie",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "any",
	}})
	if err != nil {
		t.Fatal(err)
	}
	if elapsed := time.Since(started); elapsed >= time.Second {
		t.Fatalf("search exceeded bounded timeout: %s", elapsed)
	}
	if len(result.Indexers) != 1 || !strings.Contains(result.Indexers[0].Error, "timed out after 40ms") {
		t.Fatalf("indexer statuses = %#v", result.Indexers)
	}
}
