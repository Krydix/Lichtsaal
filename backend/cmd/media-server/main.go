package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/catalog/tmdb"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/httpapi"
	sqlitestore "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
)

func main() {
	if err := run(); err != nil {
		slog.Error("media server stopped", "error", err)
		os.Exit(1)
	}
}

func run() error {
	dataDir := env("KODIYT_MEDIA_DATA_DIR", ".local-data/media")
	if err := os.MkdirAll(dataDir, 0o700); err != nil {
		return fmt.Errorf("create data directory: %w", err)
	}
	databasePath := filepath.Join(dataDir, "media.db")
	store, err := sqlitestore.Open(context.Background(), databasePath)
	if err != nil {
		return err
	}
	defer store.Close()

	var catalog app.Catalog
	if token := os.Getenv("TMDB_API_TOKEN"); token != "" {
		catalog = tmdb.New(token, env("TMDB_LANGUAGE", "en-US"))
	}
	service := app.NewService(store, catalog, events.NewBus())
	server := &http.Server{
		Addr:              env("KODIYT_MEDIA_ADDRESS", "127.0.0.1:8096"),
		Handler:           httpapi.New(service).Handler(),
		ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout:       60 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	errChannel := make(chan error, 1)
	go func() {
		slog.Info("KodiYT media backend listening", "address", server.Addr, "database", databasePath)
		errChannel <- server.ListenAndServe()
	}()

	select {
	case err := <-errChannel:
		if errors.Is(err, http.ErrServerClosed) {
			return nil
		}
		return err
	case <-ctx.Done():
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		return server.Shutdown(shutdownCtx)
	}
}

func env(name, fallback string) string {
	if value := os.Getenv(name); value != "" {
		return value
	}
	return fallback
}
