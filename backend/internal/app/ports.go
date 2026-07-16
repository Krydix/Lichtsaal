package app

import (
	"context"
	"errors"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

var (
	ErrNotFound      = errors.New("not found")
	ErrNotConfigured = errors.New("not configured")
	ErrConflict      = errors.New("conflict")
)

type Store interface {
	CreateRequest(context.Context, MediaRequest, events.Event) (MediaRequest, events.Event, error)
	UpdateRequest(context.Context, MediaRequest, events.Event) (events.Event, error)
	GetRequest(context.Context, string) (MediaRequest, error)
	ListRequests(context.Context, int) ([]MediaRequest, error)
	ListEvents(context.Context, int64, int) ([]events.Event, error)
	Close() error
}

type Catalog interface {
	Search(context.Context, string, MediaType, int) ([]CatalogResult, error)
	Discover(context.Context, MediaType, int) ([]CatalogResult, error)
	Details(context.Context, MediaType, string) (CatalogDetails, error)
	Season(context.Context, string, int) (CatalogSeasonDetails, error)
}
