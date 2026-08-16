package kodiscanning

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

// Keep external Kodi outages recoverable for a full day before failing visibly.
const maxAttempts = 8_640

type store interface {
	ListKodiScanCandidates(context.Context) ([]app.MediaImport, error)
}

type workflow interface {
	EnsureKodiScan(context.Context, app.MediaImport) (app.KodiScan, error)
	ClaimKodiScan(context.Context, string, time.Duration) (app.KodiScan, error)
	KodiScanTask(context.Context, app.KodiScan) (app.KodiScanTask, error)
	RescheduleKodiScan(context.Context, app.KodiScan, string, string, time.Duration) error
	CompleteKodiScan(context.Context, app.KodiScan, string, string, int64) error
	FailKodiScan(context.Context, app.KodiScan, string, string) error
	ReconcileCompletedKodiScans(context.Context) error
}

type kodi interface {
	TriggerScan(context.Context) error
	Lookup(context.Context, app.KodiScanTask) (LookupResult, error)
}

type LookupResult struct {
	Available bool   `json:"available"`
	ItemType  string `json:"itemType"`
	ItemID    int64  `json:"itemId"`
}

type Processor struct {
	store    store
	workflow workflow
	kodi     kodi
	workerID string
	interval time.Duration
	retry    time.Duration
	lease    time.Duration
}

func New(store store, workflow workflow, kodi kodi) (*Processor, error) {
	if store == nil || workflow == nil || kodi == nil {
		return nil, errors.New("Kodi scanner dependencies are required")
	}
	return &Processor{
		store: store, workflow: workflow, kodi: kodi,
		workerID: "kodi-worker:" + fmt.Sprintf("%d", time.Now().UnixNano()),
		interval: time.Second, retry: 10 * time.Second, lease: 30 * time.Second,
	}, nil
}

func (processor *Processor) Run(ctx context.Context) {
	processor.process(ctx)
	ticker := time.NewTicker(processor.interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			processor.process(ctx)
		}
	}
}

func (processor *Processor) process(ctx context.Context) {
	if err := processor.ensureQueued(ctx); err != nil && !errors.Is(err, context.Canceled) {
		slog.Error("queue Kodi library scan", "error", err)
	}
	if err := processor.workflow.ReconcileCompletedKodiScans(ctx); err != nil && !errors.Is(err, context.Canceled) {
		slog.Error("reconcile completed Kodi scan", "error", err)
	}
	scan, err := processor.workflow.ClaimKodiScan(ctx, processor.workerID, processor.lease)
	if errors.Is(err, app.ErrNotFound) || errors.Is(err, context.Canceled) {
		return
	}
	if err != nil {
		slog.Error("claim Kodi scan", "error", err)
		return
	}
	processor.processClaimed(ctx, scan)
}

func (processor *Processor) ensureQueued(ctx context.Context) error {
	imports, err := processor.store.ListKodiScanCandidates(ctx)
	if err != nil {
		return err
	}
	for _, mediaImport := range imports {
		if _, err := processor.workflow.EnsureKodiScan(ctx, mediaImport); err != nil {
			return err
		}
	}
	return nil
}

func (processor *Processor) processClaimed(ctx context.Context, scan app.KodiScan) {
	task, err := processor.workflow.KodiScanTask(ctx, scan)
	if err != nil {
		processor.finishFailure(ctx, scan, err)
		return
	}
	if scan.ScanStartedAt == nil {
		if err := processor.kodi.TriggerScan(ctx); err != nil {
			processor.finishFailure(ctx, scan, fmt.Errorf("trigger Kodi library scan: %w", err))
			return
		}
		now := time.Now().UTC()
		scan.ScanStartedAt = &now
		if err := processor.workflow.RescheduleKodiScan(ctx, scan, processor.workerID,
			"Kodi library scan requested; waiting for the imported item", processor.retry); err != nil {
			slog.Error("reschedule Kodi scan reconciliation", "scan", scan.ID, "error", err)
		}
		return
	}
	result, err := processor.kodi.Lookup(ctx, task)
	if err != nil {
		processor.finishFailure(ctx, scan, fmt.Errorf("check Kodi library: %w", err))
		return
	}
	if result.Available {
		if err := processor.workflow.CompleteKodiScan(ctx, scan, processor.workerID, result.ItemType, result.ItemID); err != nil {
			slog.Error("complete Kodi scan", "scan", scan.ID, "error", err)
		}
		return
	}
	processor.finishFailure(ctx, scan, errors.New("imported media is not visible in Kodi yet"))
}

func (processor *Processor) finishFailure(ctx context.Context, scan app.KodiScan, failure error) {
	var err error
	if scan.Attempts >= maxAttempts {
		err = processor.workflow.FailKodiScan(ctx, scan, processor.workerID,
			fmt.Sprintf("Kodi did not index the import after %d attempts: %v", scan.Attempts, failure))
	} else {
		err = processor.workflow.RescheduleKodiScan(ctx, scan, processor.workerID, failure.Error(), processor.retry)
	}
	if err != nil && !errors.Is(err, context.Canceled) {
		slog.Error("update Kodi scan attempt", "scan", scan.ID, "error", err)
	}
}

type Gateway struct {
	baseURL string
	client  *http.Client
}

func NewGateway(baseURL string) (*Gateway, error) {
	parsed, err := url.Parse(strings.TrimRight(strings.TrimSpace(baseURL), "/"))
	if err != nil || parsed.Scheme == "" || parsed.Host == "" {
		return nil, errors.New("Kodi gateway URL must be an absolute HTTP(S) URL")
	}
	return &Gateway{baseURL: parsed.String(), client: &http.Client{Timeout: 10 * time.Second}}, nil
}

func (gateway *Gateway) TriggerScan(ctx context.Context) error {
	return gateway.post(ctx, "/api/kodi/scan", map[string]any{}, nil)
}

func (gateway *Gateway) Lookup(ctx context.Context, task app.KodiScanTask) (LookupResult, error) {
	var result LookupResult
	err := gateway.post(ctx, "/api/kodi/availability", task, &result)
	return result, err
}

func (gateway *Gateway) post(ctx context.Context, path string, payload, destination any) error {
	encoded, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, gateway.baseURL+path, bytes.NewReader(encoded))
	if err != nil {
		return err
	}
	request.Header.Set("Content-Type", "application/json")
	response, err := gateway.client.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		return fmt.Errorf("Kodi gateway returned HTTP %d", response.StatusCode)
	}
	if destination != nil {
		if err := json.NewDecoder(response.Body).Decode(destination); err != nil {
			return err
		}
	}
	return nil
}
