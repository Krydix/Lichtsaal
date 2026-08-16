package kodiscanning

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type fakeStore struct{}

func (fakeStore) ListKodiScanCandidates(context.Context) ([]app.MediaImport, error) { return nil, nil }

type fakeWorkflow struct {
	task        app.KodiScanTask
	rescheduled app.KodiScan
	completed   app.KodiScan
	failed      app.KodiScan
}

func (*fakeWorkflow) EnsureKodiScan(context.Context, app.MediaImport) (app.KodiScan, error) {
	return app.KodiScan{}, nil
}
func (*fakeWorkflow) ClaimKodiScan(context.Context, string, time.Duration) (app.KodiScan, error) {
	return app.KodiScan{}, app.ErrNotFound
}
func (workflow *fakeWorkflow) KodiScanTask(context.Context, app.KodiScan) (app.KodiScanTask, error) {
	return workflow.task, nil
}
func (workflow *fakeWorkflow) RescheduleKodiScan(_ context.Context, scan app.KodiScan, _, _ string, _ time.Duration) error {
	workflow.rescheduled = scan
	return nil
}
func (workflow *fakeWorkflow) CompleteKodiScan(_ context.Context, scan app.KodiScan, _, _ string, _ int64) error {
	workflow.completed = scan
	return nil
}
func (workflow *fakeWorkflow) FailKodiScan(_ context.Context, scan app.KodiScan, _, _ string) error {
	workflow.failed = scan
	return nil
}
func (*fakeWorkflow) ReconcileCompletedKodiScans(context.Context) error { return nil }

type fakeKodi struct {
	triggered int
	result    LookupResult
	err       error
}

func (kodi *fakeKodi) TriggerScan(context.Context) error {
	kodi.triggered++
	return kodi.err
}
func (kodi *fakeKodi) Lookup(context.Context, app.KodiScanTask) (LookupResult, error) {
	return kodi.result, kodi.err
}

func TestProcessorTriggersThenReconcilesKodiAvailability(t *testing.T) {
	workflow := &fakeWorkflow{task: app.KodiScanTask{RelativePaths: []string{"Movies/Film/Film.mkv"}}}
	kodi := &fakeKodi{result: LookupResult{Available: true, ItemType: "movie", ItemID: 42}}
	processor, err := New(fakeStore{}, workflow, kodi)
	if err != nil {
		t.Fatal(err)
	}

	scan := app.KodiScan{ID: "scan", Attempts: 1}
	processor.processClaimed(context.Background(), scan)
	if kodi.triggered != 1 || workflow.rescheduled.ScanStartedAt == nil {
		t.Fatalf("triggered = %d, rescheduled = %#v", kodi.triggered, workflow.rescheduled)
	}

	scan.ScanStartedAt = workflow.rescheduled.ScanStartedAt
	scan.Attempts = 2
	processor.processClaimed(context.Background(), scan)
	if workflow.completed.ID != scan.ID {
		t.Fatalf("completed = %#v", workflow.completed)
	}
}

func TestProcessorFailsAfterBoundedReconciliationAttempts(t *testing.T) {
	workflow := &fakeWorkflow{task: app.KodiScanTask{RelativePaths: []string{"TV Shows/Show/Season 01/Show - S01E01.mkv"}}}
	kodi := &fakeKodi{err: errors.New("Kodi offline")}
	processor, err := New(fakeStore{}, workflow, kodi)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	processor.processClaimed(context.Background(), app.KodiScan{ID: "scan", Attempts: maxAttempts, ScanStartedAt: &now})
	if workflow.failed.ID != "scan" || workflow.rescheduled.ID != "" {
		t.Fatalf("failed = %#v, rescheduled = %#v", workflow.failed, workflow.rescheduled)
	}
}
