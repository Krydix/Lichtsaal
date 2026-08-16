package app

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

type Service struct {
	store           Store
	catalog         Catalog
	releaseSearcher ReleaseSearcher
	bus             *events.Bus
	now             func() time.Time
	newID           func() string
}

type Option func(*Service)

func WithReleaseSearcher(searcher ReleaseSearcher) Option {
	return func(service *Service) { service.releaseSearcher = searcher }
}

func NewService(store Store, catalog Catalog, bus *events.Bus, options ...Option) *Service {
	if bus == nil {
		bus = events.NewBus()
	}
	service := &Service{store: store, catalog: catalog, bus: bus, now: time.Now, newID: randomID}
	for _, option := range options {
		option(service)
	}
	return service
}

func (s *Service) Bus() *events.Bus { return s.bus }

func (s *Service) SearchCatalog(ctx context.Context, query string, mediaType MediaType, limit int) ([]CatalogResult, error) {
	if s.catalog == nil {
		return nil, ErrNotConfigured
	}
	if err := validateMediaType(mediaType); err != nil {
		return nil, err
	}
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, nil
	}
	if limit < 1 || limit > 100 {
		limit = 24
	}
	items, err := s.catalog.Search(ctx, query, mediaType, limit)
	if err != nil {
		return nil, err
	}
	return s.enrichCatalogRequests(ctx, items)
}

func (s *Service) DiscoverCatalog(ctx context.Context, mediaType MediaType, limit int) ([]CatalogResult, error) {
	if s.catalog == nil {
		return nil, ErrNotConfigured
	}
	if err := validateMediaType(mediaType); err != nil {
		return nil, err
	}
	if limit < 1 || limit > 100 {
		limit = 24
	}
	items, err := s.catalog.Discover(ctx, mediaType, limit)
	if err != nil {
		return nil, err
	}
	return s.enrichCatalogRequests(ctx, items)
}

func (s *Service) CatalogDetails(ctx context.Context, mediaType MediaType, id string) (CatalogDetails, error) {
	if s.catalog == nil {
		return CatalogDetails{}, ErrNotConfigured
	}
	if err := validateMediaType(mediaType); err != nil {
		return CatalogDetails{}, err
	}
	id = strings.TrimSpace(id)
	if id == "" {
		return CatalogDetails{}, errors.New("catalog id is required")
	}
	return s.catalog.Details(ctx, mediaType, id)
}

func (s *Service) CatalogSeason(ctx context.Context, id string, season int) (CatalogSeasonDetails, error) {
	if s.catalog == nil {
		return CatalogSeasonDetails{}, ErrNotConfigured
	}
	id = strings.TrimSpace(id)
	if id == "" {
		return CatalogSeasonDetails{}, errors.New("catalog id is required")
	}
	if season < 0 {
		return CatalogSeasonDetails{}, errors.New("season must be non-negative")
	}
	details, err := s.catalog.Season(ctx, id, season)
	if err != nil {
		return CatalogSeasonDetails{}, err
	}
	requests, err := s.store.ListActiveRequests(ctx)
	if err != nil {
		return CatalogSeasonDetails{}, err
	}
	episodeRequests := make(map[int]string)
	seasonRequestID := ""
	for _, request := range requests {
		if request.Media.Type != MediaTypeTV || request.Media.ID != id {
			continue
		}
		if request.Scope.Kind == ScopeSeason && request.Scope.Season != nil && *request.Scope.Season == season {
			seasonRequestID = request.ID
		}
		if request.Scope.Kind == ScopeEpisode && request.Scope.Season != nil && request.Scope.Episode != nil &&
			*request.Scope.Season == season {
			episodeRequests[*request.Scope.Episode] = request.ID
		}
	}
	for index := range details.Episodes {
		details.Episodes[index].RequestID = episodeRequests[details.Episodes[index].Number]
		if details.Episodes[index].RequestID == "" {
			details.Episodes[index].RequestID = seasonRequestID
		}
	}
	return details, nil
}

func (s *Service) enrichCatalogRequests(ctx context.Context, items []CatalogResult) ([]CatalogResult, error) {
	if len(items) == 0 || s.store == nil {
		return items, nil
	}
	requests, err := s.store.ListActiveRequests(ctx)
	if err != nil {
		return nil, err
	}
	active := make(map[MediaRef]string, len(requests))
	for _, request := range requests {
		if _, exists := active[request.Media]; !exists {
			active[request.Media] = request.ID
		}
	}
	for index := range items {
		items[index].RequestID = active[items[index].Media]
	}
	return items, nil
}

func validateMediaType(mediaType MediaType) error {
	if mediaType != MediaTypeMovie && mediaType != MediaTypeTV {
		return fmt.Errorf("unsupported media type %q", mediaType)
	}
	return nil
}

func (s *Service) CreateRequest(ctx context.Context, command CreateRequestCommand) (MediaRequest, error) {
	if err := command.Validate(); err != nil {
		return MediaRequest{}, err
	}
	command.Media.Source = strings.TrimSpace(command.Media.Source)
	command.Media.ID = strings.TrimSpace(command.Media.ID)

	now := s.now().UTC()
	request := MediaRequest{
		ID:             s.newID(),
		Media:          command.Media,
		Title:          strings.TrimSpace(command.Title),
		Scope:          command.Scope,
		QualityProfile: strings.TrimSpace(command.QualityProfile),
		Status:         RequestStatusRequested,
		RequestedBy:    strings.TrimSpace(command.RequestedBy),
		IdempotencyKey: strings.TrimSpace(command.IdempotencyKey),
		CorrelationID:  strings.TrimSpace(command.CorrelationID),
		CreatedAt:      now,
		UpdatedAt:      now,
	}
	payload, err := json.Marshal(request)
	if err != nil {
		return MediaRequest{}, err
	}
	event := events.Event{
		ID:            s.newID(),
		Type:          "request.created",
		AggregateID:   request.ID,
		CorrelationID: request.CorrelationID,
		ActorID:       request.RequestedBy,
		OccurredAt:    now,
		Payload:       payload,
	}

	stored, storedEvent, err := s.store.CreateRequest(ctx, request, event)
	if err != nil {
		return MediaRequest{}, err
	}
	if stored.ID != request.ID && stored.IdempotencyKey == request.IdempotencyKey &&
		stored.IdempotencyKey != "" && !sameRequestIntent(stored, request) {
		return MediaRequest{}, fmt.Errorf("%w: idempotency key was already used for another request", ErrConflict)
	}
	if storedEvent.ID != "" {
		s.bus.Publish(storedEvent)
	}
	return stored, nil
}

func sameRequestIntent(left, right MediaRequest) bool {
	return left.Media == right.Media && sameScope(left.Scope, right.Scope) &&
		left.Title == right.Title && left.QualityProfile == right.QualityProfile && left.RequestedBy == right.RequestedBy
}

func sameScope(left, right RequestScope) bool {
	return left.Kind == right.Kind && optionalIntEqual(left.Season, right.Season) && optionalIntEqual(left.Episode, right.Episode)
}

func optionalIntEqual(left, right *int) bool {
	if left == nil || right == nil {
		return left == nil && right == nil
	}
	return *left == *right
}

func (s *Service) GetRequest(ctx context.Context, id string) (MediaRequest, error) {
	return s.store.GetRequest(ctx, strings.TrimSpace(id))
}

func (s *Service) CancelRequest(ctx context.Context, id, actorID, correlationID string) (MediaRequest, error) {
	request, err := s.GetRequest(ctx, id)
	if err != nil {
		return MediaRequest{}, err
	}
	if request.Status == RequestStatusCancelled {
		return request, nil
	}
	if !request.Status.CanTransitionTo(RequestStatusCancelled) {
		return MediaRequest{}, fmt.Errorf("%w: request in %q state cannot be cancelled", ErrConflict, request.Status)
	}

	previousStatus := request.Status
	request.Status = RequestStatusCancelled
	request.UpdatedAt = s.now().UTC()
	request.Error = ""
	payload, err := json.Marshal(request)
	if err != nil {
		return MediaRequest{}, err
	}
	event := events.Event{
		ID:            s.newID(),
		Type:          "request.cancelled",
		AggregateID:   request.ID,
		CorrelationID: strings.TrimSpace(correlationID),
		ActorID:       strings.TrimSpace(actorID),
		OccurredAt:    request.UpdatedAt,
		Payload:       payload,
	}
	storedEvent, err := s.store.UpdateRequest(ctx, request, previousStatus, event)
	if err != nil {
		return MediaRequest{}, err
	}
	s.bus.Publish(storedEvent)
	return request, nil
}

func (s *Service) ListRequests(ctx context.Context, limit int) ([]MediaRequest, error) {
	if limit < 1 || limit > 500 {
		limit = 100
	}
	return s.store.ListRequests(ctx, limit)
}

func (s *Service) ListEvents(ctx context.Context, after int64, limit int) ([]events.Event, error) {
	if limit < 1 || limit > 1000 {
		limit = 250
	}
	return s.store.ListEvents(ctx, after, limit)
}

func (s *Service) CreateIndexer(ctx context.Context, command SaveIndexerCommand) (IndexerConfiguration, error) {
	if err := command.Validate(); err != nil {
		return IndexerConfiguration{}, err
	}
	now := s.now().UTC()
	configuration := IndexerConfiguration{
		ID: s.newID(), Name: strings.TrimSpace(command.Name), Type: strings.TrimSpace(command.Type),
		BaseURL: strings.TrimSpace(command.BaseURL), APIKey: strings.TrimSpace(command.APIKey),
		HasAPIKey: strings.TrimSpace(command.APIKey) != "", Enabled: command.Enabled, CreatedAt: now, UpdatedAt: now,
	}
	if s.releaseSearcher == nil {
		return IndexerConfiguration{}, ErrNotConfigured
	}
	if err := s.releaseSearcher.ValidateIndexer(configuration); err != nil {
		return IndexerConfiguration{}, err
	}
	return s.store.CreateIndexer(ctx, configuration)
}

func (s *Service) UpdateIndexer(ctx context.Context, id string, command SaveIndexerCommand) (IndexerConfiguration, error) {
	if err := command.Validate(); err != nil {
		return IndexerConfiguration{}, err
	}
	existing, err := s.store.GetIndexer(ctx, strings.TrimSpace(id))
	if err != nil {
		return IndexerConfiguration{}, err
	}
	existing.Name = strings.TrimSpace(command.Name)
	existing.Type = strings.TrimSpace(command.Type)
	existing.BaseURL = strings.TrimSpace(command.BaseURL)
	if command.ClearAPIKey {
		existing.APIKey = ""
	} else if apiKey := strings.TrimSpace(command.APIKey); apiKey != "" {
		existing.APIKey = apiKey
	}
	existing.HasAPIKey = existing.APIKey != ""
	existing.Enabled = command.Enabled
	existing.UpdatedAt = s.now().UTC()
	if s.releaseSearcher == nil {
		return IndexerConfiguration{}, ErrNotConfigured
	}
	if err := s.releaseSearcher.ValidateIndexer(existing); err != nil {
		return IndexerConfiguration{}, err
	}
	return s.store.UpdateIndexer(ctx, existing)
}

func (s *Service) ListIndexers(ctx context.Context) ([]IndexerConfiguration, error) {
	return s.store.ListIndexers(ctx)
}

func (s *Service) DeleteIndexer(ctx context.Context, id string) error {
	return s.store.DeleteIndexer(ctx, strings.TrimSpace(id))
}

func (s *Service) TestIndexer(ctx context.Context, id string) (IndexerHealth, error) {
	configuration, err := s.store.GetIndexer(ctx, strings.TrimSpace(id))
	if err != nil {
		return IndexerHealth{}, err
	}
	if s.releaseSearcher == nil {
		return IndexerHealth{}, ErrNotConfigured
	}
	health := IndexerHealth{ID: configuration.ID, CheckedAt: s.now().UTC()}
	if err := s.releaseSearcher.TestIndexer(ctx, configuration); err != nil {
		health.Error = redactSecret(err.Error(), configuration.APIKey)
		return health, nil
	}
	health.Healthy = true
	return health, nil
}

func redactSecret(message, secret string) string {
	if strings.TrimSpace(secret) == "" {
		return message
	}
	return strings.ReplaceAll(message, secret, "[redacted]")
}

func (s *Service) SearchRequestReleases(ctx context.Context, requestID, actorID, correlationID string) (ReleaseSearchResult, error) {
	mediaRequest, err := s.GetRequest(ctx, requestID)
	if err != nil {
		return ReleaseSearchResult{}, err
	}
	if mediaRequest.Status != RequestStatusRequested && mediaRequest.Status != RequestStatusSearching {
		return ReleaseSearchResult{}, fmt.Errorf("%w: releases cannot be searched for a %q request", ErrConflict, mediaRequest.Status)
	}
	if mediaRequest.Scope.Kind == ScopeShow {
		return ReleaseSearchResult{}, errors.New("manual release search requires a movie, season, or episode request")
	}
	configurations, err := s.store.ListIndexers(ctx)
	if err != nil {
		return ReleaseSearchResult{}, err
	}
	enabled := configurations[:0]
	for _, configuration := range configurations {
		if configuration.Enabled {
			enabled = append(enabled, configuration)
		}
	}
	if len(enabled) == 0 || s.releaseSearcher == nil {
		return ReleaseSearchResult{}, ErrNotConfigured
	}

	if mediaRequest.Status == RequestStatusRequested {
		mediaRequest, err = s.transitionRequest(ctx, mediaRequest, RequestStatusSearching, "request.searching", actorID, correlationID, "")
		if err != nil {
			return ReleaseSearchResult{}, err
		}
	}
	year := 0
	if s.catalog != nil {
		if details, detailErr := s.catalog.Details(ctx, mediaRequest.Media.Type, mediaRequest.Media.ID); detailErr == nil {
			year = details.Year
		}
	}
	result, err := s.releaseSearcher.Search(ctx, enabled, ReleaseSearchQuery{Request: mediaRequest, Year: year})
	if err != nil {
		return ReleaseSearchResult{}, err
	}
	result.ID = s.newID()
	result.RequestID = mediaRequest.ID
	result.CreatedAt = s.now().UTC()
	for index := range result.Items {
		result.Items[index].ID = s.newID()
		result.Items[index].SearchID = result.ID
		result.Items[index].RequestID = mediaRequest.ID
		result.Items[index].CreatedAt = result.CreatedAt
	}
	payload, err := json.Marshal(map[string]any{
		"searchId": result.ID, "requestId": result.RequestID, "candidateCount": len(result.Items), "indexers": result.Indexers,
	})
	if err != nil {
		return ReleaseSearchResult{}, err
	}
	event := events.Event{
		ID: s.newID(), Type: "release.search.completed", AggregateID: mediaRequest.ID,
		CorrelationID: strings.TrimSpace(correlationID), ActorID: strings.TrimSpace(actorID),
		OccurredAt: result.CreatedAt, Payload: payload,
	}
	storedEvent, err := s.store.SaveReleaseSearch(ctx, result, event)
	if err != nil {
		return ReleaseSearchResult{}, err
	}
	s.bus.Publish(storedEvent)
	return result, nil
}

func (s *Service) LatestRequestReleaseSearch(ctx context.Context, requestID string) (ReleaseSearchResult, error) {
	if _, err := s.GetRequest(ctx, requestID); err != nil {
		return ReleaseSearchResult{}, err
	}
	return s.store.LatestReleaseSearch(ctx, strings.TrimSpace(requestID))
}

func (s *Service) SelectReleaseCandidate(ctx context.Context, requestID, candidateID, actorID, correlationID string) (ReleaseSelection, error) {
	requestID = strings.TrimSpace(requestID)
	candidateID = strings.TrimSpace(candidateID)
	if requestID == "" || candidateID == "" {
		return ReleaseSelection{}, errors.New("request and release candidate IDs are required")
	}
	mediaRequest, err := s.GetRequest(ctx, requestID)
	if err != nil {
		return ReleaseSelection{}, err
	}
	candidate, err := s.store.GetReleaseCandidate(ctx, candidateID)
	if err != nil {
		return ReleaseSelection{}, err
	}
	if candidate.RequestID != mediaRequest.ID {
		return ReleaseSelection{}, ErrNotFound
	}
	if !candidate.Decision.Accepted {
		return ReleaseSelection{}, fmt.Errorf("%w: rejected release candidates cannot be selected", ErrConflict)
	}
	dedupKey := "acquire:" + mediaRequest.ID + ":" + candidate.ID
	if mediaRequest.SelectedReleaseID == candidate.ID {
		jobs, listErr := s.store.ListJobs(ctx, mediaRequest.ID, 100)
		if listErr != nil {
			return ReleaseSelection{}, listErr
		}
		for _, job := range jobs {
			if job.DedupKey == dedupKey {
				return ReleaseSelection{Request: mediaRequest, Candidate: candidate, Job: job}, nil
			}
		}
	}
	if mediaRequest.Status != RequestStatusSearching {
		return ReleaseSelection{}, fmt.Errorf("%w: a release cannot be selected for a %q request", ErrConflict, mediaRequest.Status)
	}
	now := s.now().UTC()
	payload, err := json.Marshal(map[string]string{"requestId": mediaRequest.ID, "candidateId": candidate.ID})
	if err != nil {
		return ReleaseSelection{}, err
	}
	job := Job{
		ID: s.newID(), Type: JobTypeAcquireRelease, AggregateID: mediaRequest.ID, DedupKey: dedupKey,
		Payload: payload, Status: JobStatusPending, Priority: 100, MaxAttempts: 5,
		AvailableAt: now, CreatedAt: now, UpdatedAt: now,
	}
	mediaRequest.Status = RequestStatusReleaseSelected
	mediaRequest.SelectedReleaseID = candidate.ID
	mediaRequest.Error = ""
	mediaRequest.UpdatedAt = now
	eventPayload, err := json.Marshal(map[string]any{
		"requestId": mediaRequest.ID, "candidateId": candidate.ID, "jobId": job.ID,
		"title": candidate.Title, "score": candidate.Decision.Score,
	})
	if err != nil {
		return ReleaseSelection{}, err
	}
	event := events.Event{
		ID: s.newID(), Type: "release.selected", AggregateID: mediaRequest.ID,
		CorrelationID: strings.TrimSpace(correlationID), ActorID: strings.TrimSpace(actorID),
		OccurredAt: now, Payload: eventPayload,
	}
	storedJob, storedEvent, err := s.store.SelectReleaseAndEnqueue(ctx, mediaRequest, job, event)
	if err != nil {
		return ReleaseSelection{}, err
	}
	if storedEvent.ID != "" {
		s.bus.Publish(storedEvent)
	} else {
		mediaRequest, err = s.GetRequest(ctx, mediaRequest.ID)
		if err != nil {
			return ReleaseSelection{}, err
		}
	}
	return ReleaseSelection{Request: mediaRequest, Candidate: candidate, Job: storedJob}, nil
}

func (s *Service) ListJobs(ctx context.Context, requestID string, limit int) ([]Job, error) {
	requestID = strings.TrimSpace(requestID)
	if requestID != "" {
		if _, err := s.GetRequest(ctx, requestID); err != nil {
			return nil, err
		}
	}
	if limit < 1 || limit > 500 {
		limit = 100
	}
	return s.store.ListJobs(ctx, requestID, limit)
}

func (s *Service) GetJob(ctx context.Context, id string) (Job, error) {
	return s.store.GetJob(ctx, strings.TrimSpace(id))
}

func (s *Service) MarkRequestAwaitingVPN(ctx context.Context, requestID, reason string) (MediaRequest, error) {
	mediaRequest, err := s.GetRequest(ctx, requestID)
	if err != nil {
		return MediaRequest{}, err
	}
	if mediaRequest.Status == RequestStatusAwaitingVPN && mediaRequest.Error == reason {
		return mediaRequest, nil
	}
	return s.transitionRequest(ctx, mediaRequest, RequestStatusAwaitingVPN, "request.awaiting_vpn", "system:job-runner", "", reason)
}

func (s *Service) WakeAcquisitionJobs(ctx context.Context) error {
	return s.store.WakeJobs(ctx, JobTypeAcquireRelease, s.now().UTC())
}

func (s *Service) PrepareTorrentAcquisition(ctx context.Context, requestID, candidateID string) (Download, ReleaseCandidate, error) {
	mediaRequest, err := s.GetRequest(ctx, requestID)
	if err != nil {
		return Download{}, ReleaseCandidate{}, err
	}
	candidate, err := s.store.GetReleaseCandidate(ctx, strings.TrimSpace(candidateID))
	if err != nil {
		return Download{}, ReleaseCandidate{}, err
	}
	if candidate.RequestID != mediaRequest.ID || candidate.ID != mediaRequest.SelectedReleaseID {
		return Download{}, ReleaseCandidate{}, ErrNotFound
	}
	if !candidate.Decision.Accepted || strings.TrimSpace(candidate.DownloadURL) == "" {
		return Download{}, ReleaseCandidate{}, fmt.Errorf("%w: selected release is not downloadable", ErrConflict)
	}
	if mediaRequest.Status == RequestStatusReleaseSelected {
		mediaRequest, err = s.MarkRequestAwaitingVPN(ctx, mediaRequest.ID, "VPN gate confirmed; preparing torrent metadata")
		if err != nil {
			return Download{}, ReleaseCandidate{}, err
		}
	}
	switch mediaRequest.Status {
	case RequestStatusAwaitingVPN:
		mediaRequest, err = s.transitionRequest(ctx, mediaRequest, RequestStatusFetchingMetadata,
			"request.fetching_metadata", "system:torrent-engine", "", "")
		if err != nil {
			return Download{}, ReleaseCandidate{}, err
		}
	case RequestStatusFetchingMetadata, RequestStatusDownloading, RequestStatusVerifying:
	default:
		return Download{}, ReleaseCandidate{}, fmt.Errorf("%w: request in %q cannot start a torrent", ErrConflict, mediaRequest.Status)
	}
	download, err := s.store.GetDownloadForRequest(ctx, mediaRequest.ID)
	if err == nil {
		return download, candidate, nil
	}
	if !errors.Is(err, ErrNotFound) {
		return Download{}, ReleaseCandidate{}, err
	}
	now := s.now().UTC()
	download = Download{
		ID: s.newID(), RequestID: mediaRequest.ID, CandidateID: candidate.ID, Engine: "anacrolix",
		State: DownloadStateFetchingMetadata, Files: []DownloadFile{}, AddedAt: now, UpdatedAt: now,
	}
	download, err = s.store.CreateDownload(ctx, download)
	return download, candidate, err
}

func (s *Service) TorrentSource(ctx context.Context, candidateID string) (ReleaseCandidate, error) {
	return s.store.GetReleaseCandidate(ctx, strings.TrimSpace(candidateID))
}

func (s *Service) SaveDownloadProgress(ctx context.Context, download Download, files []DownloadFile) error {
	download.UpdatedAt = s.now().UTC()
	return s.store.UpdateDownload(ctx, download, files)
}

func (s *Service) MarkDownloadState(ctx context.Context, download Download, files []DownloadFile, state DownloadState, reason string) error {
	now := s.now().UTC()
	reason = strings.TrimSpace(reason)
	download.State = state
	download.Error = reason
	download.UpdatedAt = now
	if state == DownloadStateDownloading && download.StartedAt == nil {
		download.StartedAt = &now
	}
	if state == DownloadStateCompleted && download.CompletedAt == nil {
		download.CompletedAt = &now
	}
	if err := s.store.UpdateDownload(ctx, download, files); err != nil {
		return err
	}
	mediaRequest, err := s.GetRequest(ctx, download.RequestID)
	if err != nil || mediaRequest.Status == RequestStatusCancelled {
		return err
	}
	var next RequestStatus
	var eventType string
	switch state {
	case DownloadStateDownloading:
		next, eventType = RequestStatusDownloading, "request.downloading"
	case DownloadStateCompleted:
		next, eventType = RequestStatusVerifying, "request.verifying"
	case DownloadStatePausedVPN:
		next, eventType = RequestStatusAwaitingVPN, "request.awaiting_vpn"
	case DownloadStateFailed:
		next, eventType = RequestStatusFailed, "request.failed"
	default:
		return nil
	}
	if mediaRequest.Status == next && mediaRequest.Error == reason {
		return nil
	}
	_, err = s.transitionRequest(ctx, mediaRequest, next, eventType, "system:torrent-engine", "", reason)
	return err
}

func (s *Service) FailTorrentAcquisition(ctx context.Context, requestID, reason string) error {
	download, err := s.store.GetDownloadForRequest(ctx, strings.TrimSpace(requestID))
	if errors.Is(err, ErrNotFound) {
		mediaRequest, requestErr := s.GetRequest(ctx, requestID)
		if requestErr != nil {
			return requestErr
		}
		_, requestErr = s.transitionRequest(ctx, mediaRequest, RequestStatusFailed,
			"request.failed", "system:torrent-engine", "", strings.TrimSpace(reason))
		return requestErr
	}
	if err != nil {
		return err
	}
	return s.MarkDownloadState(ctx, download, download.Files, DownloadStateFailed, reason)
}

func (s *Service) ListDownloads(ctx context.Context, requestID string, limit int) ([]Download, error) {
	requestID = strings.TrimSpace(requestID)
	if requestID != "" {
		if _, err := s.GetRequest(ctx, requestID); err != nil {
			return nil, err
		}
	}
	if limit < 1 || limit > 500 {
		limit = 100
	}
	return s.store.ListDownloads(ctx, requestID, limit)
}

func (s *Service) GetDownload(ctx context.Context, id string) (Download, error) {
	return s.store.GetDownload(ctx, strings.TrimSpace(id))
}

func (s *Service) PrepareMediaImport(ctx context.Context, downloadID, libraryRoot string) (MediaImport, Download, MediaRequest, ReleaseCandidate, error) {
	download, err := s.store.GetDownload(ctx, strings.TrimSpace(downloadID))
	if err != nil {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, err
	}
	if download.State != DownloadStateCompleted {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, fmt.Errorf("%w: download in %q cannot be imported", ErrConflict, download.State)
	}
	mediaRequest, err := s.GetRequest(ctx, download.RequestID)
	if err != nil {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, err
	}
	if mediaRequest.Status != RequestStatusVerifying && mediaRequest.Status != RequestStatusImporting &&
		mediaRequest.Status != RequestStatusKodiScanning {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, fmt.Errorf("%w: request in %q cannot be imported", ErrConflict, mediaRequest.Status)
	}
	candidate, err := s.store.GetReleaseCandidate(ctx, download.CandidateID)
	if err != nil {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, err
	}
	mediaImport, err := s.store.GetMediaImportForDownload(ctx, download.ID)
	if errors.Is(err, ErrNotFound) {
		now := s.now().UTC()
		mediaImport = MediaImport{
			ID: s.newID(), RequestID: mediaRequest.ID, DownloadID: download.ID,
			State: ImportStateVerifying, Mode: "hardlink", Files: []ImportFile{},
			LibraryRoot: strings.TrimSpace(libraryRoot), CreatedAt: now, UpdatedAt: now,
		}
		if mediaImport.LibraryRoot == "" {
			return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, errors.New("library root is required")
		}
		mediaImport, err = s.store.CreateMediaImport(ctx, mediaImport)
	}
	if err != nil {
		return MediaImport{}, Download{}, MediaRequest{}, ReleaseCandidate{}, err
	}
	return mediaImport, download, mediaRequest, candidate, nil
}

func (s *Service) SaveMediaImport(ctx context.Context, mediaImport MediaImport, files []ImportFile) error {
	mediaImport.UpdatedAt = s.now().UTC()
	return s.store.UpdateMediaImport(ctx, mediaImport, files)
}

func (s *Service) MarkMediaImportState(ctx context.Context, mediaImport MediaImport, files []ImportFile, state ImportState, reason string) error {
	now := s.now().UTC()
	mediaImport.State = state
	mediaImport.Error = strings.TrimSpace(reason)
	mediaImport.UpdatedAt = now
	if state == ImportStateCompleted && mediaImport.CompletedAt == nil {
		mediaImport.CompletedAt = &now
	}
	if err := s.store.UpdateMediaImport(ctx, mediaImport, files); err != nil {
		return err
	}
	mediaRequest, err := s.GetRequest(ctx, mediaImport.RequestID)
	if err != nil || mediaRequest.Status == RequestStatusCancelled {
		return err
	}
	var next RequestStatus
	var eventType string
	switch state {
	case ImportStateImporting:
		next, eventType = RequestStatusImporting, "request.importing"
	case ImportStateCompleted:
		next, eventType = RequestStatusKodiScanning, "request.kodi_scanning"
	case ImportStateFailed:
		next, eventType = RequestStatusFailed, "request.failed"
	default:
		return nil
	}
	if mediaRequest.Status == next && mediaRequest.Error == mediaImport.Error {
		return nil
	}
	_, err = s.transitionRequest(ctx, mediaRequest, next, eventType, "system:media-importer", "", mediaImport.Error)
	return err
}

func (s *Service) ListMediaImports(ctx context.Context, requestID string, limit int) ([]MediaImport, error) {
	requestID = strings.TrimSpace(requestID)
	if requestID != "" {
		if _, err := s.GetRequest(ctx, requestID); err != nil {
			return nil, err
		}
	}
	if limit < 1 || limit > 500 {
		limit = 100
	}
	return s.store.ListMediaImports(ctx, requestID, limit)
}

func (s *Service) GetMediaImport(ctx context.Context, id string) (MediaImport, error) {
	return s.store.GetMediaImport(ctx, strings.TrimSpace(id))
}

func (s *Service) EnsureKodiScan(ctx context.Context, mediaImport MediaImport) (KodiScan, error) {
	if mediaImport.State != ImportStateCompleted {
		return KodiScan{}, fmt.Errorf("%w: import in %q cannot be scanned", ErrConflict, mediaImport.State)
	}
	mediaRequest, err := s.GetRequest(ctx, mediaImport.RequestID)
	if err != nil {
		return KodiScan{}, err
	}
	if mediaRequest.Status != RequestStatusKodiScanning && mediaRequest.Status != RequestStatusSeeding {
		return KodiScan{}, fmt.Errorf("%w: request in %q cannot be scanned", ErrConflict, mediaRequest.Status)
	}
	now := s.now().UTC()
	scan := KodiScan{
		ID: s.newID(), RequestID: mediaRequest.ID, ImportID: mediaImport.ID,
		State: KodiScanStatePending, AvailableAt: now, CreatedAt: now, UpdatedAt: now,
	}
	payload, err := json.Marshal(scan)
	if err != nil {
		return KodiScan{}, err
	}
	event := events.Event{
		ID: s.newID(), Type: "kodi.scan.queued", AggregateID: mediaRequest.ID,
		ActorID: "system:kodi-scanner", OccurredAt: now, Payload: payload,
	}
	stored, storedEvent, err := s.store.CreateKodiScan(ctx, scan, event)
	if err != nil {
		return KodiScan{}, err
	}
	if storedEvent.ID != "" {
		s.bus.Publish(storedEvent)
	}
	return stored, nil
}

func (s *Service) ClaimKodiScan(ctx context.Context, workerID string, lease time.Duration) (KodiScan, error) {
	now := s.now().UTC()
	return s.store.ClaimKodiScan(ctx, strings.TrimSpace(workerID), now, now.Add(lease))
}

func (s *Service) KodiScanTask(ctx context.Context, scan KodiScan) (KodiScanTask, error) {
	mediaRequest, err := s.GetRequest(ctx, scan.RequestID)
	if err != nil {
		return KodiScanTask{}, err
	}
	mediaImport, err := s.store.GetMediaImport(ctx, scan.ImportID)
	if err != nil {
		return KodiScanTask{}, err
	}
	paths := make([]string, 0, len(mediaImport.Files))
	for _, file := range mediaImport.Files {
		if file.Linked {
			paths = append(paths, file.RelativePath)
		}
	}
	if len(paths) == 0 {
		return KodiScanTask{}, errors.New("completed import has no linked Kodi paths")
	}
	return KodiScanTask{Scan: scan, Media: mediaRequest.Media, Title: mediaRequest.Title,
		Scope: mediaRequest.Scope, RelativePaths: paths}, nil
}

func (s *Service) RescheduleKodiScan(ctx context.Context, scan KodiScan, workerID, reason string, delay time.Duration) error {
	now := s.now().UTC()
	scan.State = KodiScanStateReconciling
	scan.AvailableAt = now.Add(delay)
	scan.LastError = strings.TrimSpace(reason)
	scan.UpdatedAt = now
	return s.updateKodiScan(ctx, scan, workerID, "kodi.scan.waiting")
}

func (s *Service) CompleteKodiScan(ctx context.Context, scan KodiScan, workerID, itemType string, itemID int64) error {
	now := s.now().UTC()
	scan.State = KodiScanStateCompleted
	scan.AvailableAt = now
	scan.LastError = ""
	scan.KodiItemType = strings.TrimSpace(itemType)
	scan.KodiItemID = itemID
	scan.CompletedAt = &now
	scan.UpdatedAt = now
	if err := s.updateKodiScan(ctx, scan, workerID, "kodi.scan.completed"); err != nil {
		return err
	}
	return s.markRequestAvailable(ctx, scan.RequestID)
}

func (s *Service) FailKodiScan(ctx context.Context, scan KodiScan, workerID, reason string) error {
	now := s.now().UTC()
	scan.State = KodiScanStateFailed
	scan.AvailableAt = now
	scan.LastError = strings.TrimSpace(reason)
	scan.UpdatedAt = now
	if err := s.updateKodiScan(ctx, scan, workerID, "kodi.scan.failed"); err != nil {
		return err
	}
	mediaRequest, err := s.GetRequest(ctx, scan.RequestID)
	if err != nil || mediaRequest.Status.IsTerminal() {
		return err
	}
	_, err = s.transitionRequest(ctx, mediaRequest, RequestStatusFailed, "request.failed",
		"system:kodi-scanner", "", scan.LastError)
	return err
}

func (s *Service) ReconcileCompletedKodiScans(ctx context.Context) error {
	scans, err := s.store.ListKodiScansForReconciliation(ctx)
	if err != nil {
		return err
	}
	for _, scan := range scans {
		if err := s.markRequestAvailable(ctx, scan.RequestID); err != nil && !errors.Is(err, ErrConflict) {
			return err
		}
	}
	return nil
}

func (s *Service) ListKodiScans(ctx context.Context, requestID string, limit int) ([]KodiScan, error) {
	requestID = strings.TrimSpace(requestID)
	if requestID != "" {
		if _, err := s.GetRequest(ctx, requestID); err != nil {
			return nil, err
		}
	}
	if limit < 1 || limit > 500 {
		limit = 100
	}
	return s.store.ListKodiScans(ctx, requestID, limit)
}

func (s *Service) updateKodiScan(ctx context.Context, scan KodiScan, workerID, eventType string) error {
	payload, err := json.Marshal(scan)
	if err != nil {
		return err
	}
	event := events.Event{
		ID: s.newID(), Type: eventType, AggregateID: scan.RequestID,
		ActorID: strings.TrimSpace(workerID), OccurredAt: scan.UpdatedAt, Payload: payload,
	}
	storedEvent, err := s.store.UpdateKodiScan(ctx, scan, strings.TrimSpace(workerID), event)
	if err != nil {
		return err
	}
	s.bus.Publish(storedEvent)
	return nil
}

func (s *Service) markRequestAvailable(ctx context.Context, requestID string) error {
	mediaRequest, err := s.GetRequest(ctx, requestID)
	if err != nil || mediaRequest.Status == RequestStatusAvailable {
		return err
	}
	if mediaRequest.Status != RequestStatusKodiScanning && mediaRequest.Status != RequestStatusSeeding {
		return fmt.Errorf("%w: request in %q cannot become available", ErrConflict, mediaRequest.Status)
	}
	_, err = s.transitionRequest(ctx, mediaRequest, RequestStatusAvailable, "request.available",
		"system:kodi-scanner", "", "")
	return err
}

func (s *Service) transitionRequest(ctx context.Context, request MediaRequest, next RequestStatus, eventType, actorID, correlationID, reason string) (MediaRequest, error) {
	if !request.Status.CanTransitionTo(next) {
		return MediaRequest{}, fmt.Errorf("%w: request in %q state cannot transition to %q", ErrConflict, request.Status, next)
	}
	previousStatus := request.Status
	request.Status = next
	request.Error = reason
	request.UpdatedAt = s.now().UTC()
	payload, err := json.Marshal(request)
	if err != nil {
		return MediaRequest{}, err
	}
	event := events.Event{ID: s.newID(), Type: eventType, AggregateID: request.ID, CorrelationID: strings.TrimSpace(correlationID), ActorID: strings.TrimSpace(actorID), OccurredAt: request.UpdatedAt, Payload: payload}
	storedEvent, err := s.store.UpdateRequest(ctx, request, previousStatus, event)
	if err != nil {
		return MediaRequest{}, err
	}
	s.bus.Publish(storedEvent)
	return request, nil
}

func randomID() string {
	var value [16]byte
	if _, err := rand.Read(value[:]); err != nil {
		panic(err)
	}
	return hex.EncodeToString(value[:])
}
