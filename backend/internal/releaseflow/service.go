// Package releaseflow connects configured indexers to identity checks, release
// parsing, and deterministic quality scoring. It performs no downloading.
package releaseflow

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"
	"unicode"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/indexers"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/indexers/torznab"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
)

const (
	defaultSearchTimeout   = 12 * time.Second
	defaultFastResultGrace = 400 * time.Millisecond
)

type Service struct {
	searchTimeout   time.Duration
	fastResultGrace time.Duration
}

type Option func(*Service)

// WithSearchTimeout bounds how long a search waits when no indexer has
// produced usable results.
func WithSearchTimeout(timeout time.Duration) Option {
	return func(service *Service) {
		if timeout > 0 {
			service.searchTimeout = timeout
		}
	}
}

// WithFastResultGrace controls how briefly a search waits for stragglers after
// the first indexer has produced usable releases.
func WithFastResultGrace(grace time.Duration) Option {
	return func(service *Service) {
		if grace >= 0 {
			service.fastResultGrace = grace
		}
	}
}

func New(options ...Option) *Service {
	service := &Service{searchTimeout: defaultSearchTimeout, fastResultGrace: defaultFastResultGrace}
	for _, option := range options {
		option(service)
	}
	return service
}

func (*Service) ValidateIndexer(configuration app.IndexerConfiguration) error {
	if configuration.Type != app.IndexerTypeTorznab {
		return fmt.Errorf("unsupported indexer type %q", configuration.Type)
	}
	_, err := torznab.New(torznab.Config{
		Name: configuration.Name, BaseURL: configuration.BaseURL, APIKey: configuration.APIKey,
	})
	return err
}

func (service *Service) TestIndexer(ctx context.Context, configuration app.IndexerConfiguration) error {
	if err := service.ValidateIndexer(configuration); err != nil {
		return err
	}
	client, _ := torznab.New(torznab.Config{
		Name: configuration.Name, BaseURL: configuration.BaseURL, APIKey: configuration.APIKey,
	})
	return client.Test(ctx)
}

func (service *Service) Search(ctx context.Context, configurations []app.IndexerConfiguration, query app.ReleaseSearchQuery) (app.ReleaseSearchResult, error) {
	if len(configurations) == 0 {
		return app.ReleaseSearchResult{}, app.ErrNotConfigured
	}
	indexerQuery, err := providerQuery(query)
	if err != nil {
		return app.ReleaseSearchResult{}, err
	}

	type response struct {
		worker        int
		configuration app.IndexerConfiguration
		releases      []indexers.Release
		err           error
	}
	searchContext, cancelSearch := context.WithTimeout(ctx, service.searchTimeout)
	defer cancelSearch()
	responses := make(chan response, len(configurations))
	pending := make(map[int]app.IndexerConfiguration, len(configurations))
	for worker, configuration := range configurations {
		worker := worker
		configuration := configuration
		pending[worker] = configuration
		go func() {
			client, createErr := torznab.New(torznab.Config{
				Name: configuration.Name, BaseURL: configuration.BaseURL, APIKey: configuration.APIKey,
			})
			if createErr != nil {
				responses <- response{worker: worker, configuration: configuration, err: createErr}
				return
			}
			found, searchErr := client.Search(searchContext, indexerQuery)
			responses <- response{worker: worker, configuration: configuration, releases: found, err: searchErr}
		}()
	}

	allResponses := make([]response, 0, len(configurations))
	var fastResultTimer *time.Timer
	var fastResultDeadline <-chan time.Time
	for len(pending) > 0 {
		select {
		case current := <-responses:
			if _, waiting := pending[current.worker]; !waiting {
				continue
			}
			delete(pending, current.worker)
			allResponses = append(allResponses, current)
			if current.err == nil && len(current.releases) > 0 && len(pending) > 0 && fastResultDeadline == nil {
				fastResultTimer = time.NewTimer(service.fastResultGrace)
				fastResultDeadline = fastResultTimer.C
			}
		case <-fastResultDeadline:
			cancelSearch()
			for worker, configuration := range pending {
				allResponses = append(allResponses, response{
					worker: worker, configuration: configuration,
					err: fmt.Errorf("did not respond within the %s fast-result window; returned faster indexer results without waiting", service.fastResultGrace),
				})
				delete(pending, worker)
			}
			fastResultDeadline = nil
		case <-searchContext.Done():
			if err := ctx.Err(); err != nil {
				return app.ReleaseSearchResult{}, err
			}
			for worker, configuration := range pending {
				allResponses = append(allResponses, response{
					worker: worker, configuration: configuration,
					err: fmt.Errorf("search timed out after %s", service.searchTimeout),
				})
				delete(pending, worker)
			}
		}
	}
	if fastResultTimer != nil {
		fastResultTimer.Stop()
	}
	if err := ctx.Err(); err != nil {
		return app.ReleaseSearchResult{}, err
	}
	sort.SliceStable(allResponses, func(left, right int) bool {
		leftName, rightName := strings.ToLower(allResponses[left].configuration.Name), strings.ToLower(allResponses[right].configuration.Name)
		if leftName != rightName {
			return leftName < rightName
		}
		return allResponses[left].configuration.ID < allResponses[right].configuration.ID
	})

	result := app.ReleaseSearchResult{Items: make([]app.ReleaseCandidate, 0), Indexers: make([]app.IndexerSearchStatus, 0, len(configurations))}
	seen := make(map[string]bool)
	for _, response := range allResponses {
		status := app.IndexerSearchStatus{IndexerID: response.configuration.ID, IndexerName: response.configuration.Name}
		if response.err != nil {
			status.Error = redactSecret(response.err.Error(), response.configuration.APIKey)
			result.Indexers = append(result.Indexers, status)
			continue
		}
		status.ResultCount = len(response.releases)
		result.Indexers = append(result.Indexers, status)
		for _, providerRelease := range response.releases {
			key := candidateKey(response.configuration.ID, providerRelease)
			if seen[key] {
				continue
			}
			seen[key] = true
			parsed := releases.Parse(providerRelease.Title)
			decision := scoring.Evaluate(profile(query.Request.QualityProfile), parsed)
			applyIdentity(&decision, query, parsed)
			applySwarmScore(&decision, providerRelease.Seeders)
			result.Items = append(result.Items, app.ReleaseCandidate{
				IndexerID: response.configuration.ID, IndexerName: response.configuration.Name,
				ProviderID: providerRelease.ID, GUID: providerRelease.GUID, Title: providerRelease.Title,
				InfoHash: providerRelease.InfoHash, Size: providerRelease.Size, Seeders: providerRelease.Seeders,
				Peers: providerRelease.Peers, PublishedAt: providerRelease.PublishedAt, Parsed: parsed, Decision: decision,
				Link: providerRelease.Link, DownloadURL: providerRelease.DownloadURL,
			})
		}
	}
	sort.SliceStable(result.Items, func(left, right int) bool {
		a, b := result.Items[left], result.Items[right]
		if a.Decision.Accepted != b.Decision.Accepted {
			return a.Decision.Accepted
		}
		if a.Decision.Score != b.Decision.Score {
			return a.Decision.Score > b.Decision.Score
		}
		if a.Seeders != b.Seeders {
			return a.Seeders > b.Seeders
		}
		if titleA, titleB := strings.ToLower(a.Title), strings.ToLower(b.Title); titleA != titleB {
			return titleA < titleB
		}
		if indexerA, indexerB := strings.ToLower(a.IndexerName), strings.ToLower(b.IndexerName); indexerA != indexerB {
			return indexerA < indexerB
		}
		if a.IndexerID != b.IndexerID {
			return a.IndexerID < b.IndexerID
		}
		return a.ProviderID < b.ProviderID
	})
	return result, nil
}

func redactSecret(message, secret string) string {
	if strings.TrimSpace(secret) == "" {
		return message
	}
	return strings.ReplaceAll(message, secret, "[redacted]")
}

func providerQuery(query app.ReleaseSearchQuery) (indexers.Query, error) {
	request := query.Request
	result := indexers.Query{
		Title: request.Title, Year: query.Year, Limit: 100,
		ExternalIDs: map[string]string{strings.ToLower(request.Media.Source): request.Media.ID},
	}
	switch request.Media.Type {
	case app.MediaTypeMovie:
		result.MediaType = indexers.MediaTypeMovie
	case app.MediaTypeTV:
		result.MediaType = indexers.MediaTypeTV
	default:
		return indexers.Query{}, errors.New("unsupported media type for release search")
	}
	result.Season = request.Scope.Season
	result.Episode = request.Scope.Episode
	if err := result.Validate(); err != nil {
		return indexers.Query{}, err
	}
	return result, nil
}

func profile(name string) scoring.Profile {
	base := scoring.Profile{
		AllowedSources:   []string{"remux", "web-dl", "web-rip", "blu-ray", "hdtv", "dvd"},
		RejectedTerms:    []string{"cam", "telesync", "sample"},
		ResolutionScores: map[string]int{"2160p": 400, "1080p": 300, "1080i": 220, "720p": 150, "576p": 50, "480p": 25},
		SourceScores:     map[string]int{"remux": 180, "blu-ray": 140, "web-dl": 120, "web-rip": 80, "hdtv": 40, "dvd": 10},
		VideoCodecScores: map[string]int{"av1": 40, "h265": 35, "h264": 20},
		ProperScore:      20, RepackScore: 20,
	}
	switch strings.ToLower(strings.TrimSpace(name)) {
	case "4k":
		base.AllowedResolutions = []string{"2160p"}
		base.RejectUnknownResolution = true
	case "1080p":
		base.AllowedResolutions = []string{"1080p", "1080i", "720p"}
		base.RejectUnknownResolution = true
	case "any":
	default:
		base.AllowedResolutions = []string{"1080p", "1080i", "720p"}
		base.RejectUnknownResolution = true
	}
	return base
}

func applyIdentity(decision *scoring.Decision, query app.ReleaseSearchQuery, parsed releases.Release) {
	reject := func(code, field, value, message string) {
		decision.Accepted = false
		decision.Reasons = append([]scoring.Reason{{Code: code, Kind: scoring.ReasonRejection, Field: field, Value: value, Message: message}}, decision.Reasons...)
	}
	request := query.Request
	if !sameTitle(parsed.Title, request.Title) {
		reject("title_mismatch", "title", parsed.Title, fmt.Sprintf("parsed title %q does not match requested title %q", parsed.Title, request.Title))
	}
	if query.Year > 0 && parsed.Year > 0 && parsed.Year != query.Year {
		reject("year_mismatch", "year", fmt.Sprint(parsed.Year), fmt.Sprintf("release year %d does not match requested year %d", parsed.Year, query.Year))
	}
	switch request.Scope.Kind {
	case app.ScopeMovie:
		if parsed.Kind != releases.KindMovie {
			reject("media_kind_mismatch", "kind", string(parsed.Kind), "release was not recognized as a movie")
		}
	case app.ScopeSeason:
		if parsed.Kind != releases.KindSeasonPack || parsed.Season != value(request.Scope.Season) {
			reject("season_mismatch", "season", fmt.Sprint(parsed.Season), fmt.Sprintf("release is not a complete season %d pack", value(request.Scope.Season)))
		}
	case app.ScopeEpisode:
		if parsed.Kind != releases.KindEpisode || parsed.Season != value(request.Scope.Season) || !contains(parsed.Episodes, value(request.Scope.Episode)) {
			reject("episode_mismatch", "episode", fmt.Sprintf("S%02dE%02d", parsed.Season, first(parsed.Episodes)), fmt.Sprintf("release does not contain requested S%02dE%02d", value(request.Scope.Season), value(request.Scope.Episode)))
		}
	}
}

func applySwarmScore(decision *scoring.Decision, seeders int) {
	points := seeders
	if points > 100 {
		points = 100
	}
	if points < 0 {
		points = 0
	}
	decision.Score += points
	decision.Reasons = append(decision.Reasons, scoring.Reason{
		Code: "swarm_seeders", Kind: scoring.ReasonScore, Field: "seeders", Value: fmt.Sprint(seeders), Points: points,
		Message: fmt.Sprintf("healthy swarm preference from %d reported seeders", seeders),
	})
}

func candidateKey(indexerID string, release indexers.Release) string {
	if release.InfoHash != "" {
		return "hash:" + strings.ToUpper(release.InfoHash)
	}
	if release.GUID != "" {
		return indexerID + ":guid:" + release.GUID
	}
	return indexerID + ":title:" + strings.ToLower(release.Title) + fmt.Sprintf(":%d", release.Size)
}

func sameTitle(left, right string) bool {
	left = normalizeTitle(left)
	return left != "" && left == normalizeTitle(right)
}
func normalizeTitle(value string) string {
	return strings.Join(strings.FieldsFunc(strings.ToLower(value), func(r rune) bool {
		return !unicode.IsLetter(r) && !unicode.IsDigit(r)
	}), "")
}
func value(number *int) int {
	if number == nil {
		return 0
	}
	return *number
}
func contains(values []int, wanted int) bool {
	for _, candidate := range values {
		if candidate == wanted {
			return true
		}
	}
	return false
}
func first(values []int) int {
	if len(values) == 0 {
		return 0
	}
	return values[0]
}
