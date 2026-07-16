// Package indexers defines the provider-neutral contract used to discover
// downloadable media releases.
package indexers

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
)

// MediaType identifies the kind of catalog item being searched for.
type MediaType string

const (
	MediaTypeMovie MediaType = "movie"
	MediaTypeTV    MediaType = "tv"
)

// Query describes a release search without exposing provider-specific query
// parameters. ExternalIDs uses lower-case namespaces such as imdb, tmdb and
// tvdb. Season and Episode are pointers because season zero is meaningful.
type Query struct {
	MediaType   MediaType
	Title       string
	Year        int
	Season      *int
	Episode     *int
	ExternalIDs map[string]string
	Categories  []int
	Limit       int
	Offset      int
}

// Validate checks invariants shared by all indexer implementations.
func (query Query) Validate() error {
	if query.MediaType != MediaTypeMovie && query.MediaType != MediaTypeTV {
		return fmt.Errorf("indexer query: unsupported media type %q", query.MediaType)
	}
	if strings.TrimSpace(query.Title) == "" && len(query.ExternalIDs) == 0 {
		return errors.New("indexer query: title or external ID is required")
	}
	if query.MediaType == MediaTypeMovie && (query.Season != nil || query.Episode != nil) {
		return errors.New("indexer query: season and episode are only valid for TV searches")
	}
	if query.Season != nil && *query.Season < 0 {
		return errors.New("indexer query: season cannot be negative")
	}
	if query.Episode != nil && *query.Episode < 0 {
		return errors.New("indexer query: episode cannot be negative")
	}
	if query.Year < 0 || query.Limit < 0 || query.Offset < 0 {
		return errors.New("indexer query: year, limit and offset cannot be negative")
	}
	for namespace, value := range query.ExternalIDs {
		if strings.TrimSpace(namespace) == "" || strings.TrimSpace(value) == "" {
			return errors.New("indexer query: external ID namespace and value are required")
		}
	}
	return nil
}

// Release is a normalized indexer result. Attributes preserves extended
// provider data without making the core contract depend on Torznab.
type Release struct {
	Indexer     string
	ID          string
	Title       string
	GUID        string
	Link        string
	DownloadURL string
	InfoHash    string
	Size        int64
	Seeders     int
	Peers       int
	PublishedAt time.Time
	Categories  []int
	Attributes  map[string][]string
}

// Indexer searches a release provider.
type Indexer interface {
	Search(context.Context, Query) ([]Release, error)
}

// Static is a small deterministic Indexer useful in vertical and service
// tests. Search returns defensive copies of its configured values.
type Static struct {
	Releases []Release
	Err      error
}

func (provider Static) Search(ctx context.Context, query Query) ([]Release, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if err := query.Validate(); err != nil {
		return nil, err
	}
	if provider.Err != nil {
		return nil, provider.Err
	}
	results := make([]Release, len(provider.Releases))
	for i, release := range provider.Releases {
		results[i] = release
		results[i].Categories = slices.Clone(release.Categories)
		results[i].Attributes = cloneAttributes(release.Attributes)
	}
	if query.Offset >= len(results) {
		return []Release{}, nil
	}
	results = results[query.Offset:]
	if query.Limit > 0 && len(results) > query.Limit {
		results = results[:query.Limit]
	}
	return results, nil
}

func cloneAttributes(attributes map[string][]string) map[string][]string {
	if attributes == nil {
		return nil
	}
	clone := make(map[string][]string, len(attributes))
	for key, values := range attributes {
		clone[key] = slices.Clone(values)
	}
	return clone
}
