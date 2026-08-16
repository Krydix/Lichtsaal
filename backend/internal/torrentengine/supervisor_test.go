package torrentengine

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"sync"
	"testing"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/vpn"
)

type supervisorGate struct {
	mu   sync.RWMutex
	open bool
}

func (gate *supervisorGate) set(open bool) { gate.mu.Lock(); gate.open = open; gate.mu.Unlock() }
func (gate *supervisorGate) Open() bool    { gate.mu.RLock(); defer gate.mu.RUnlock(); return gate.open }
func (gate *supervisorGate) Snapshot() vpn.GateSnapshot {
	return vpn.GateSnapshot{Open: gate.Open()}
}
func (gate *supervisorGate) Wait(ctx context.Context) error {
	for !gate.Open() {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(time.Millisecond):
		}
	}
	return nil
}

type supervisorStore struct {
	mu       sync.Mutex
	download app.Download
}

func (store *supervisorStore) GetDownload(_ context.Context, id string) (app.Download, error) {
	store.mu.Lock()
	defer store.mu.Unlock()
	if store.download.ID != id {
		return app.Download{}, app.ErrNotFound
	}
	return cloneDownload(store.download), nil
}

func (store *supervisorStore) ListResumableDownloads(context.Context) ([]app.Download, error) {
	store.mu.Lock()
	defer store.mu.Unlock()
	if store.download.ID == "" || !store.download.State.IsResumable() {
		return nil, nil
	}
	return []app.Download{cloneDownload(store.download)}, nil
}

func (store *supervisorStore) put(download app.Download, files []app.DownloadFile) {
	store.mu.Lock()
	if files != nil {
		download.Files = append([]app.DownloadFile(nil), files...)
	}
	store.download = cloneDownload(download)
	store.mu.Unlock()
}

func cloneDownload(download app.Download) app.Download {
	download.Files = append([]app.DownloadFile(nil), download.Files...)
	download.Metainfo = append([]byte(nil), download.Metainfo...)
	return download
}

type supervisorWorkflow struct {
	store    *supervisorStore
	request  app.MediaRequest
	source   app.ReleaseCandidate
	prepared int
}

func (workflow *supervisorWorkflow) PrepareTorrentAcquisition(context.Context, string, string) (download, releaseCandidate, error) {
	workflow.prepared++
	value := app.Download{
		ID: "download", RequestID: workflow.request.ID, CandidateID: workflow.source.ID,
		Engine: "anacrolix", State: app.DownloadStateFetchingMetadata, AddedAt: time.Now(), UpdatedAt: time.Now(),
	}
	workflow.store.put(value, nil)
	return value, workflow.source, nil
}
func (workflow *supervisorWorkflow) TorrentSource(context.Context, string) (releaseCandidate, error) {
	return workflow.source, nil
}
func (workflow *supervisorWorkflow) GetRequest(context.Context, string) (mediaRequest, error) {
	return workflow.request, nil
}
func (workflow *supervisorWorkflow) SaveDownloadProgress(_ context.Context, value download, files []downloadFile) error {
	workflow.store.put(value, files)
	return nil
}
func (workflow *supervisorWorkflow) MarkDownloadState(_ context.Context, value download, files []downloadFile, state downloadState, reason string) error {
	value.State = state
	value.Error = reason
	workflow.store.put(value, files)
	return nil
}

type supervisorRuntime struct {
	mu      sync.Mutex
	closed  bool
	torrent *supervisorTorrent
}

func (runtime *supervisorRuntime) AddMagnet(string) (runtimeTorrent, error) {
	return runtime.torrent, nil
}
func (runtime *supervisorRuntime) AddMetainfo([]byte) (runtimeTorrent, error) {
	return runtime.torrent, nil
}
func (runtime *supervisorRuntime) Close() error {
	runtime.mu.Lock()
	runtime.closed = true
	runtime.mu.Unlock()
	return nil
}
func (runtime *supervisorRuntime) isClosed() bool {
	runtime.mu.Lock()
	defer runtime.mu.Unlock()
	return runtime.closed
}

type supervisorTorrent struct {
	file    *selectionFile
	dropped bool
}

func (torrent *supervisorTorrent) Ready() bool               { return true }
func (torrent *supervisorTorrent) InfoHash() string          { return "0123456789abcdef" }
func (torrent *supervisorTorrent) Name() string              { return "Arrival.2016" }
func (torrent *supervisorTorrent) Metainfo() ([]byte, error) { return []byte("metainfo"), nil }
func (torrent *supervisorTorrent) Files() []runtimeFile      { return []runtimeFile{torrent.file} }
func (torrent *supervisorTorrent) Stats() runtimeStats {
	return runtimeStats{ActivePeers: 2, ConnectedSeeders: 1}
}
func (torrent *supervisorTorrent) Drop() { torrent.dropped = true }

func TestSupervisorFailsClosedAndPausesOnGateLoss(t *testing.T) {
	gate := &supervisorGate{}
	store := &supervisorStore{}
	workflow := &supervisorWorkflow{
		store:   store,
		request: app.MediaRequest{ID: "request", Scope: app.RequestScope{Kind: app.ScopeMovie}},
		source:  app.ReleaseCandidate{ID: "candidate", DownloadURL: "magnet:?xt=urn:btih:fixture"},
	}
	file := &selectionFile{path: "Arrival.2016.mkv", length: 1_000, completed: 250}
	runtime := &supervisorRuntime{torrent: &supervisorTorrent{file: file}}
	factoryCalls := 0
	supervisor, err := New(context.Background(), store, workflow, gate, true, t.TempDir(),
		WithRuntimeFactory(func(string) (runtimeClient, error) {
			factoryCalls++
			return runtime, nil
		}),
		WithMonitorInterval(time.Hour))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(supervisor.Close)

	if _, err := supervisor.Queue(context.Background(), "request", "candidate"); !errors.Is(err, ErrVPNGateClosed) {
		t.Fatalf("closed-gate queue error = %v", err)
	}
	if factoryCalls != 0 || workflow.prepared != 0 {
		t.Fatalf("closed gate created runtime or intent: factory=%d prepare=%d", factoryCalls, workflow.prepared)
	}

	gate.set(true)
	queued, err := supervisor.Queue(context.Background(), "request", "candidate")
	if err != nil {
		t.Fatal(err)
	}
	if factoryCalls != 1 || file.downloads != 1 || queued.State != app.DownloadStateDownloading || queued.CompletedBytes != 250 {
		t.Fatalf("queued = %#v, factory=%d, downloads=%d", queued, factoryCalls, file.downloads)
	}

	gate.set(false)
	supervisor.SetGate(false)
	paused, err := store.GetDownload(context.Background(), "download")
	if err != nil {
		t.Fatal(err)
	}
	if !runtime.isClosed() || paused.State != app.DownloadStatePausedVPN || paused.DownloadRate != 0 || paused.UploadRate != 0 {
		t.Fatalf("runtime closed=%v, paused=%#v", runtime.isClosed(), paused)
	}
}

func TestSupervisorRejectsOpenGateWithoutNetworkIsolation(t *testing.T) {
	gate := &supervisorGate{open: true}
	store := &supervisorStore{}
	workflow := &supervisorWorkflow{
		store:   store,
		request: app.MediaRequest{ID: "request", Scope: app.RequestScope{Kind: app.ScopeMovie}},
		source:  app.ReleaseCandidate{ID: "candidate", DownloadURL: "magnet:?xt=urn:btih:fixture"},
	}
	factoryCalls := 0
	supervisor, err := New(context.Background(), store, workflow, gate, false, t.TempDir(),
		WithRuntimeFactory(func(string) (runtimeClient, error) {
			factoryCalls++
			return &supervisorRuntime{}, nil
		}))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(supervisor.Close)

	if _, err := supervisor.Queue(context.Background(), "request", "candidate"); !errors.Is(err, ErrVPNGateClosed) {
		t.Fatalf("unisolated queue error = %v", err)
	}
	if factoryCalls != 0 || workflow.prepared != 0 {
		t.Fatalf("unisolated supervisor created runtime or intent: factory=%d prepare=%d", factoryCalls, workflow.prepared)
	}
}

func TestUpdateManagedRestartsPersistedFileSelection(t *testing.T) {
	now := time.Date(2026, time.August, 16, 12, 0, 0, 0, time.UTC)
	gate := &supervisorGate{open: true}
	file := &selectionFile{path: "Arrival.2016.mkv", length: 1_000, completed: 250}
	runtime := &supervisorRuntime{torrent: &supervisorTorrent{file: file}}
	download := app.Download{
		ID: "download", RequestID: "request", CandidateID: "candidate",
		State: app.DownloadStateDownloading, Metainfo: []byte("metainfo"), CompletedBytes: 250,
		Files: []app.DownloadFile{{Path: file.path, Length: file.length, CompletedBytes: file.completed, Selected: true}},
	}
	store := &supervisorStore{}
	store.put(download, download.Files)
	workflow := &supervisorWorkflow{
		store: store, request: app.MediaRequest{ID: "request", Scope: app.RequestScope{Kind: app.ScopeMovie}},
		source: app.ReleaseCandidate{ID: "candidate"},
	}
	managed := &managedTorrent{
		download: download, torrent: runtime.torrent, selected: selectedFromDownload(download),
		lastSample: now, lastCompletedBytes: download.CompletedBytes, lastProgressAt: now, attachedAt: now,
	}
	supervisor := &Supervisor{
		store: store, workflow: workflow, gate: gate, networkIsolated: true,
		runtime: runtime, runID: 1, managed: map[string]*managedTorrent{download.ID: managed},
		now: func() time.Time { return now }, stallTimeout: 20 * time.Minute,
	}

	if err := supervisor.updateManaged(context.Background(), 1, managed); err != nil {
		t.Fatal(err)
	}
	if file.downloads != 1 {
		t.Fatalf("persisted selected file download calls = %d, want 1", file.downloads)
	}
	if err := supervisor.updateManaged(context.Background(), 1, managed); err != nil {
		t.Fatal(err)
	}
	if file.downloads != 1 {
		t.Fatalf("selected file priority was reapplied on every refresh: calls=%d", file.downloads)
	}
}

func TestUpdateManagedFailsTorrentAfterNoProgressTimeout(t *testing.T) {
	now := time.Date(2026, time.August, 16, 12, 0, 0, 0, time.UTC)
	gate := &supervisorGate{open: true}
	file := &selectionFile{path: "Arrival.2016.mkv", length: 1_000}
	runtime := &supervisorRuntime{torrent: &supervisorTorrent{file: file}}
	download := app.Download{
		ID: "download", RequestID: "request", CandidateID: "candidate",
		State: app.DownloadStateDownloading, Metainfo: []byte("metainfo"),
		Files: []app.DownloadFile{{Path: file.path, Length: file.length, Selected: true}},
	}
	store := &supervisorStore{}
	store.put(download, download.Files)
	workflow := &supervisorWorkflow{
		store: store, request: app.MediaRequest{ID: "request", Scope: app.RequestScope{Kind: app.ScopeMovie}},
		source: app.ReleaseCandidate{ID: "candidate"},
	}
	managed := &managedTorrent{
		download: download, torrent: runtime.torrent, selected: selectedFromDownload(download),
		lastSample: now, lastProgressAt: now, attachedAt: now,
	}
	supervisor := &Supervisor{
		store: store, workflow: workflow, gate: gate, networkIsolated: true,
		runtime: runtime, runID: 1, managed: map[string]*managedTorrent{download.ID: managed},
		now: func() time.Time { return now }, stallTimeout: 20 * time.Minute,
	}

	now = now.Add(20 * time.Minute)
	if err := supervisor.updateManaged(context.Background(), 1, managed); err != nil {
		t.Fatal(err)
	}
	failed, err := store.GetDownload(context.Background(), download.ID)
	if err != nil {
		t.Fatal(err)
	}
	if failed.State != app.DownloadStateFailed || failed.Error == "" || !runtime.torrent.dropped {
		t.Fatalf("stalled download = %#v, dropped=%v", failed, runtime.torrent.dropped)
	}
}

func TestInitialProgressAtPreservesZeroByteStartAcrossRestart(t *testing.T) {
	now := time.Date(2026, time.August, 16, 12, 30, 0, 0, time.UTC)
	started := now.Add(-30 * time.Minute)
	if got := initialProgressAt(app.Download{StartedAt: &started}, now); !got.Equal(started) {
		t.Fatalf("zero-byte initial progress time = %s, want %s", got, started)
	}
	if got := initialProgressAt(app.Download{StartedAt: &started, CompletedBytes: 1}, now); !got.Equal(now) {
		t.Fatalf("partially downloaded initial progress time = %s, want %s", got, now)
	}
}

func TestCompletedTorrentSeedingExpiresByPolicy(t *testing.T) {
	now := time.Date(2026, time.August, 16, 12, 0, 0, 0, time.UTC)
	completed := now.Add(-2 * time.Hour)
	supervisor := &Supervisor{seedDuration: time.Hour, now: func() time.Time { return now }}
	if !supervisor.seedingExpired(app.Download{State: app.DownloadStateCompleted, CompletedAt: &completed}) {
		t.Fatal("completed torrent should stop after the configured seed duration")
	}
	supervisor.seedDuration = 0
	if supervisor.seedingExpired(app.Download{State: app.DownloadStateCompleted, CompletedAt: &completed}) {
		t.Fatal("zero seed duration should keep unlimited seeding")
	}
}

func TestTorrentSourceRedirectsStayOnOrigin(t *testing.T) {
	origin, _ := url.Parse("https://indexer.test/download?passkey=secret")
	same, _ := http.NewRequest(http.MethodGet, "https://indexer.test/torrent", nil)
	same.Header.Set("Referer", origin.String())
	if err := sameOriginRedirect(same, []*http.Request{{URL: origin}}); err != nil {
		t.Fatalf("same-origin redirect rejected: %v", err)
	}
	if same.Header.Get("Referer") != "" {
		t.Fatal("redirect retained credential-bearing referer")
	}
	cross, _ := http.NewRequest(http.MethodGet, "https://other.test/torrent", nil)
	if err := sameOriginRedirect(cross, []*http.Request{{URL: origin}}); err == nil {
		t.Fatal("cross-origin redirect was accepted")
	}
}
