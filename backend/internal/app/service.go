package app

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

type Service struct {
	store   Store
	catalog Catalog
	bus     *events.Bus
	now     func() time.Time
	newID   func() string
}

func NewService(store Store, catalog Catalog, bus *events.Bus) *Service {
	if bus == nil {
		bus = events.NewBus()
	}
	return &Service{store: store, catalog: catalog, bus: bus, now: time.Now, newID: randomID}
}

func (s *Service) Bus() *events.Bus { return s.bus }

func (s *Service) SearchCatalog(ctx context.Context, query string, mediaType MediaType, limit int) ([]CatalogResult, error) {
	if s.catalog == nil {
		return nil, ErrNotConfigured
	}
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, nil
	}
	if limit < 1 || limit > 100 {
		limit = 24
	}
	return s.catalog.Search(ctx, query, mediaType, limit)
}

func (s *Service) CreateRequest(ctx context.Context, command CreateRequestCommand) (MediaRequest, error) {
	if err := command.Validate(); err != nil {
		return MediaRequest{}, err
	}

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
	if storedEvent.ID != "" {
		s.bus.Publish(storedEvent)
	}
	return stored, nil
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
	if request.Status == RequestStatusAvailable || request.Status == RequestStatusImporting || request.Status == RequestStatusFailed {
		return MediaRequest{}, fmt.Errorf("%w: request in %q state cannot be cancelled", ErrConflict, request.Status)
	}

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
	storedEvent, err := s.store.UpdateRequest(ctx, request, event)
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

func randomID() string {
	var value [16]byte
	if _, err := rand.Read(value[:]); err != nil {
		panic(err)
	}
	return hex.EncodeToString(value[:])
}
