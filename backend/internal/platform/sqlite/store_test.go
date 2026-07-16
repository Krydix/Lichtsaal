package sqlite

import (
	"context"
	"path/filepath"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

func TestRequestAndEventArePersistedAtomically(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus())
	command := app.CreateRequestCommand{
		Media:          app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "335984"},
		Title:          "Blade Runner 2049",
		Scope:          app.RequestScope{Kind: app.ScopeMovie},
		QualityProfile: "1080p-balanced",
		RequestedBy:    "user:1",
		IdempotencyKey: "request-blade-runner",
	}

	created, err := service.CreateRequest(ctx, command)
	if err != nil {
		t.Fatal(err)
	}
	got, err := service.GetRequest(ctx, created.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.Title != command.Title || got.Media.ID != command.Media.ID {
		t.Fatalf("stored request = %#v", got)
	}
	eventList, err := service.ListEvents(ctx, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(eventList) != 1 || eventList[0].Type != "request.created" || eventList[0].AggregateID != created.ID {
		t.Fatalf("events = %#v", eventList)
	}

	repeated, err := service.CreateRequest(ctx, command)
	if err != nil {
		t.Fatal(err)
	}
	if repeated.ID != created.ID {
		t.Fatalf("idempotent request ID = %q, want %q", repeated.ID, created.ID)
	}
	eventList, err = service.ListEvents(ctx, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(eventList) != 1 {
		t.Fatalf("idempotent retry created %d events, want 1", len(eventList))
	}
}

func TestSettingsCanBeStoredAndRemoved(t *testing.T) {
	ctx := context.Background()
	store, err := Open(ctx, filepath.Join(t.TempDir(), "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })

	if err := store.SetSetting(ctx, "catalog.tmdb.token", "token-value"); err != nil {
		t.Fatal(err)
	}
	value, err := store.Setting(ctx, "catalog.tmdb.token")
	if err != nil || value != "token-value" {
		t.Fatalf("value = %q, error = %v", value, err)
	}
	if err := store.SetSetting(ctx, "catalog.tmdb.token", ""); err != nil {
		t.Fatal(err)
	}
	value, err = store.Setting(ctx, "catalog.tmdb.token")
	if err != nil || value != "" {
		t.Fatalf("removed value = %q, error = %v", value, err)
	}
}
