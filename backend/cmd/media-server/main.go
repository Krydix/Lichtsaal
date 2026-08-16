package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/catalog/tmdb"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/httpapi"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/importing"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/jobs"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/kodiscanning"
	sqlitestore "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releaseflow"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/torrentengine"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/vpn"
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
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	catalog := tmdb.NewProvider(store, os.Getenv("TMDB_API_TOKEN"), env("TMDB_LANGUAGE", "en-US"))
	service := app.NewService(store, catalog, events.NewBus(), app.WithReleaseSearcher(releaseflow.New(
		releaseflow.WithSearchTimeout(envDuration("KODIYT_INDEXER_SEARCH_TIMEOUT", 12*time.Second)),
		releaseflow.WithFastResultGrace(envDuration("KODIYT_INDEXER_FAST_RESULT_GRACE", 400*time.Millisecond)),
	)))
	jackettAPIKey, err := discoverJackettAPIKey(os.Getenv("JACKETT_API_KEY"), env("JACKETT_API_KEY_FILE", ""))
	if err != nil {
		return fmt.Errorf("discover Jackett API key: %w", err)
	}
	if err := bootstrapJackettIndexers(ctx, service, env("JACKETT_TORZNAB_URL", ""), jackettAPIKey,
		envBoolDefault("JACKETT_INDEXER_ENABLED", true), env("JACKETT_INDEXER_IDS", "1337x,therarbg")); err != nil {
		return fmt.Errorf("bootstrap Jackett indexer: %w", err)
	}
	vpnManager, err := vpn.NewManager(ctx, store,
		vpn.WithSharedNetworkNamespace(envBool("KODIYT_VPN_SHARED_NAMESPACE")),
		vpn.WithRequired(true))
	if err != nil {
		return fmt.Errorf("initialize VPN manager: %w", err)
	}
	defer vpnManager.Close()
	torrentSupervisor, err := torrentengine.New(ctx, store, service, vpnManager.Gate(),
		envBool("KODIYT_VPN_SHARED_NAMESPACE"),
		env("KODIYT_TORRENT_DATA_DIR", filepath.Join(dataDir, "torrents")),
		torrentengine.WithStallTimeout(envDuration("KODIYT_TORRENT_STALL_TIMEOUT", 20*time.Minute)),
		torrentengine.WithSeedDuration(envDuration("KODIYT_SEED_DURATION", 24*time.Hour)),
		torrentengine.WithMinimumFreeBytes(envInt64("KODIYT_MIN_FREE_BYTES", 5<<30)))
	if err != nil {
		return fmt.Errorf("initialize torrent engine: %w", err)
	}
	defer torrentSupervisor.Close()
	importProcessor, err := importing.New(store, service,
		env("KODIYT_LIBRARY_DATA_DIR", filepath.Join(dataDir, "library")),
		importing.WithLibraryFolders(
			env("KODIYT_MOVIES_FOLDER", "Movies"),
			env("KODIYT_SERIES_FOLDER", "TV Shows")))
	if err != nil {
		return fmt.Errorf("initialize media importer: %w", err)
	}
	kodiGateway, err := kodiscanning.NewGateway(env("KODIYT_KODI_BASE_URL", "http://127.0.0.1:8095"))
	if err != nil {
		return fmt.Errorf("initialize Kodi gateway: %w", err)
	}
	kodiProcessor, err := kodiscanning.New(store, service, kodiGateway)
	if err != nil {
		return fmt.Errorf("initialize Kodi scanner: %w", err)
	}
	vpnManager.SetGateOpenedHandler(func() {
		wakeCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := service.WakeAcquisitionJobs(wakeCtx); err != nil {
			slog.Error("wake VPN-gated acquisition jobs", "error", err)
		}
	})
	vpnManager.SetGateChangedHandler(torrentSupervisor.SetGate)
	server := &http.Server{
		Addr:              env("KODIYT_MEDIA_ADDRESS", "127.0.0.1:8096"),
		Handler:           httpapi.New(service, catalog).WithVPNSettings(vpnManager).Handler(),
		ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout:       60 * time.Second,
	}

	jobRunner := jobs.New(store, service.Bus(), map[string]jobs.Handler{
		app.JobTypeAcquireRelease: acquisitionHandler(service, vpnManager.Gate(), torrentSupervisor),
	})
	go jobRunner.Run(ctx)
	go importProcessor.Run(ctx)
	go kodiProcessor.Run(ctx)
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

type torrentQueue interface {
	Queue(context.Context, string, string) (app.Download, error)
}

const legacyJackettIndexerName = "Jackett aggregate"

var jackettIndexerNames = map[string]string{
	"1337x":    "Jackett 1337x",
	"therarbg": "Jackett TheRARBG",
}

func discoverJackettAPIKey(explicit, configPath string) (string, error) {
	if explicit = strings.TrimSpace(explicit); explicit != "" {
		return explicit, nil
	}
	configPath = strings.TrimSpace(configPath)
	if configPath == "" {
		return "", nil
	}
	encoded, err := os.ReadFile(configPath)
	if err != nil {
		return "", err
	}
	var configuration struct {
		APIKey string `json:"APIKey"`
	}
	if err := json.Unmarshal(encoded, &configuration); err != nil {
		return "", fmt.Errorf("decode %s: %w", configPath, err)
	}
	if configuration.APIKey = strings.TrimSpace(configuration.APIKey); configuration.APIKey == "" {
		return "", fmt.Errorf("%s does not contain an APIKey", configPath)
	}
	return configuration.APIKey, nil
}

func configureJackettFlareSolverr(ctx context.Context, baseURL, apiKey, flareSolverrURL string) error {
	baseURL = strings.TrimRight(strings.TrimSpace(baseURL), "/")
	apiKey = strings.TrimSpace(apiKey)
	flareSolverrURL = strings.TrimRight(strings.TrimSpace(flareSolverrURL), "/")
	if baseURL == "" || apiKey == "" || flareSolverrURL == "" {
		return nil
	}
	configURL := baseURL + "/api/v2.0/server/config?apikey=" + url.QueryEscape(apiKey)
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, configURL, nil)
	if err != nil {
		return err
	}
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return fmt.Errorf("read Jackett configuration: status %d", response.StatusCode)
	}
	var configuration map[string]any
	if err := json.NewDecoder(response.Body).Decode(&configuration); err != nil {
		return fmt.Errorf("decode Jackett configuration: %w", err)
	}
	if current, _ := configuration["flaresolverrurl"].(string); strings.TrimRight(current, "/") == flareSolverrURL {
		return nil
	}
	configuration["flaresolverrurl"] = flareSolverrURL
	encoded, err := json.Marshal(configuration)
	if err != nil {
		return err
	}
	request, err = http.NewRequestWithContext(ctx, http.MethodPost, configURL, strings.NewReader(string(encoded)))
	if err != nil {
		return err
	}
	request.Header.Set("Content-Type", "application/json")
	response, err = http.DefaultClient.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		return fmt.Errorf("update Jackett configuration: status %d", response.StatusCode)
	}
	slog.Info("configured Jackett to use bundled FlareSolverr", "url", flareSolverrURL)
	return nil
}

func bootstrapJackettIndexers(ctx context.Context, service *app.Service, aggregateURL, apiKey string, enabled bool, configuredIDs string) error {
	aggregateURL = strings.TrimSpace(aggregateURL)
	apiKey = strings.TrimSpace(apiKey)
	if aggregateURL == "" || apiKey == "" {
		return nil
	}
	marker := "/indexers/all/"
	if !strings.Contains(aggregateURL, marker) {
		return fmt.Errorf("Jackett aggregate URL must contain %q", marker)
	}

	ids := make([]string, 0)
	seenIDs := make(map[string]bool)
	for _, value := range strings.Split(configuredIDs, ",") {
		id := strings.ToLower(strings.TrimSpace(value))
		if id == "" || seenIDs[id] {
			continue
		}
		_, supported := jackettIndexerNames[id]
		if !supported {
			return fmt.Errorf("unsupported managed Jackett indexer %q", id)
		}
		seenIDs[id] = true
		ids = append(ids, id)
	}
	if len(ids) == 0 {
		return errors.New("at least one managed Jackett indexer is required")
	}

	indexers, err := service.ListIndexers(ctx)
	if err != nil {
		return err
	}
	for _, id := range ids {
		baseURL := strings.Replace(aggregateURL, marker, "/indexers/"+id+"/", 1)
		command := app.SaveIndexerCommand{
			Name: jackettIndexerNames[id], Type: app.IndexerTypeTorznab, BaseURL: baseURL, APIKey: apiKey, Enabled: enabled,
		}
		var existingID string
		for _, indexer := range indexers {
			if indexer.Name == command.Name || jackettIndexerID(indexer.BaseURL) == id {
				existingID = indexer.ID
				break
			}
		}
		if existingID == "" {
			created, createErr := service.CreateIndexer(ctx, command)
			if createErr != nil {
				return createErr
			}
			indexers = append(indexers, created)
			continue
		}
		if _, err := service.UpdateIndexer(ctx, existingID, command); err != nil {
			return err
		}
	}

	// The aggregate feed waits inside Jackett for every source, so one broken
	// source delays all successful results. Remove only the entry managed by
	// older KodiYT versions after the individual feeds are ready.
	for _, indexer := range indexers {
		if indexer.Name == legacyJackettIndexerName {
			if err := service.DeleteIndexer(ctx, indexer.ID); err != nil {
				return err
			}
		}
	}
	return nil
}

func jackettIndexerID(baseURL string) string {
	parsed, err := url.Parse(strings.TrimSpace(baseURL))
	if err != nil {
		return ""
	}
	const prefix = "/api/v2.0/indexers/"
	position := strings.Index(parsed.Path, prefix)
	if position < 0 {
		return ""
	}
	remainder := parsed.Path[position+len(prefix):]
	id, _, found := strings.Cut(remainder, "/")
	if !found || id == "all" {
		return ""
	}
	return strings.ToLower(id)
}

func bootstrapJackettIndexer(ctx context.Context, service *app.Service, baseURL, apiKey string, enabled bool) error {
	baseURL = strings.TrimSpace(baseURL)
	apiKey = strings.TrimSpace(apiKey)
	if baseURL == "" || apiKey == "" {
		return nil
	}
	command := app.SaveIndexerCommand{
		Name: legacyJackettIndexerName, Type: app.IndexerTypeTorznab, BaseURL: baseURL, APIKey: apiKey, Enabled: enabled,
	}
	indexers, err := service.ListIndexers(ctx)
	if err != nil {
		return err
	}
	for _, indexer := range indexers {
		if indexer.Name == legacyJackettIndexerName {
			_, err := service.UpdateIndexer(ctx, indexer.ID, command)
			return err
		}
	}
	_, err = service.CreateIndexer(ctx, command)
	return err
}

func acquisitionHandler(service *app.Service, gate vpn.Gate, engine torrentQueue) jobs.Handler {
	return func(jobContext context.Context, job app.Job) jobs.Result {
		var payload struct {
			RequestID   string `json:"requestId"`
			CandidateID string `json:"candidateId"`
		}
		if err := json.Unmarshal(job.Payload, &payload); err != nil {
			return jobs.Fail(fmt.Errorf("decode acquisition job: %w", err))
		}
		reason := "VPN controller is not configured; acquisition is safely paused"
		if gate == nil || !gate.Open() {
			if gate != nil && gate.Snapshot().Reason != "" {
				reason = gate.Snapshot().Reason
			}
			if _, err := service.MarkRequestAwaitingVPN(jobContext, payload.RequestID, reason); err != nil {
				return jobs.Fail(err)
			}
			return jobs.Wait(reason, 15*time.Minute)
		}
		if engine == nil {
			return jobs.Fail(errors.New("torrent engine is not configured"))
		}
		_, err := engine.Queue(jobContext, payload.RequestID, payload.CandidateID)
		if errors.Is(err, torrentengine.ErrVPNGateClosed) {
			reason = "VPN gate closed before torrent startup completed"
			if snapshot := gate.Snapshot(); snapshot.Reason != "" {
				reason = snapshot.Reason
			}
			if _, markErr := service.MarkRequestAwaitingVPN(jobContext, payload.RequestID, reason); markErr != nil {
				return jobs.Fail(markErr)
			}
			return jobs.Wait(reason, 15*time.Minute)
		}
		if err != nil {
			if job.Attempts >= job.MaxAttempts {
				if markErr := service.FailTorrentAcquisition(jobContext, payload.RequestID, err.Error()); markErr != nil {
					return jobs.Fail(errors.Join(err, markErr))
				}
			}
			return jobs.Fail(err)
		}
		return jobs.Result{}
	}
}

func envBool(name string) bool {
	switch strings.ToLower(strings.TrimSpace(os.Getenv(name))) {
	case "1", "true", "yes", "on":
		return true
	default:
		return false
	}
}

func envBoolDefault(name string, fallback bool) bool {
	if _, exists := os.LookupEnv(name); !exists {
		return fallback
	}
	return envBool(name)
}

func envDuration(name string, fallback time.Duration) time.Duration {
	value := strings.TrimSpace(os.Getenv(name))
	if value == "" {
		return fallback
	}
	parsed, err := time.ParseDuration(value)
	if err != nil || parsed < 0 {
		slog.Warn("invalid duration environment value; using default", "name", name, "value", value, "default", fallback)
		return fallback
	}
	return parsed
}

func envInt64(name string, fallback int64) int64 {
	value := strings.TrimSpace(os.Getenv(name))
	if value == "" {
		return fallback
	}
	parsed, err := strconv.ParseInt(value, 10, 64)
	if err != nil || parsed < 0 {
		slog.Warn("invalid integer environment value; using default", "name", name, "value", value, "default", fallback)
		return fallback
	}
	return parsed
}

func env(name, fallback string) string {
	if value := os.Getenv(name); value != "" {
		return value
	}
	return fallback
}
