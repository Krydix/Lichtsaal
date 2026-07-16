package app

import (
	"context"
	"errors"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

var (
	ErrNotFound      = errors.New("not found")
	ErrNotConfigured = errors.New("not configured")
)

type Store interface {
	CreateRequest(context.Context, MediaRequest, events.Event) (MediaRequest, events.Event, error)
	GetRequest(context.Context, string) (MediaRequest, error)
	ListRequests(context.Context, int) ([]MediaRequest, error)
	ListEvents(context.Context, int64, int) ([]events.Event, error)
	Close() error
}

type Catalog interface {
	Search(context.Context, string, MediaType, int) ([]CatalogResult, error)
}
