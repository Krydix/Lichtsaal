package indexers

import (
	"context"
	"testing"
)

func TestStaticReturnsDefensiveLimitedCopy(t *testing.T) {
	provider := Static{Releases: []Release{
		{Title: "one", Categories: []int{2000}, Attributes: map[string][]string{"source": {"one"}}},
		{Title: "two"},
		{Title: "three"},
	}}
	results, err := provider.Search(context.Background(), Query{MediaType: MediaTypeMovie, Title: "test", Offset: 1, Limit: 1})
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 || results[0].Title != "two" {
		t.Fatalf("results = %#v", results)
	}

	all, err := provider.Search(context.Background(), Query{MediaType: MediaTypeMovie, Title: "test"})
	if err != nil {
		t.Fatal(err)
	}
	all[0].Categories[0] = 9999
	all[0].Attributes["source"][0] = "changed"
	if provider.Releases[0].Categories[0] != 2000 || provider.Releases[0].Attributes["source"][0] != "one" {
		t.Fatal("static indexer leaked mutable result storage")
	}
}

func TestQueryValidation(t *testing.T) {
	season := 1
	if err := (Query{MediaType: MediaTypeMovie, Title: "movie", Season: &season}).Validate(); err == nil {
		t.Fatal("expected movie season to be rejected")
	}
	if err := (Query{MediaType: MediaTypeTV, ExternalIDs: map[string]string{"tvdb": "123"}}).Validate(); err != nil {
		t.Fatalf("valid ID query rejected: %v", err)
	}
}
