package torrentengine

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/anacrolix/torrent/metainfo"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/vpn"
)

var ErrVPNGateClosed = errors.New("VPN gate is closed")

const maxMetainfoBytes = 16 << 20

type downloadStore interface {
	GetDownload(context.Context, string) (app.Download, error)
	ListResumableDownloads(context.Context) ([]app.Download, error)
}

type Option func(*Supervisor)

func WithRuntimeFactory(factory runtimeFactory) Option {
	return func(supervisor *Supervisor) { supervisor.runtimeFactory = factory }
}

func WithMonitorInterval(interval time.Duration) Option {
	return func(supervisor *Supervisor) { supervisor.monitorInterval = interval }
}

func WithMetadataTimeout(timeout time.Duration) Option {
	return func(supervisor *Supervisor) { supervisor.metadataTimeout = timeout }
}

func WithStallTimeout(timeout time.Duration) Option {
	return func(supervisor *Supervisor) { supervisor.stallTimeout = timeout }
}

func WithHTTPClient(client *http.Client) Option {
	return func(supervisor *Supervisor) { supervisor.httpClient = client }
}

func WithSeedDuration(duration time.Duration) Option {
	return func(supervisor *Supervisor) { supervisor.seedDuration = duration }
}

func WithMinimumFreeBytes(bytes int64) Option {
	return func(supervisor *Supervisor) { supervisor.minimumFreeBytes = bytes }
}

type Supervisor struct {
	parent          context.Context
	store           downloadStore
	workflow        workflow
	gate            vpn.Gate
	networkIsolated bool
	dataDir         string

	runtimeFactory   runtimeFactory
	httpClient       *http.Client
	monitorInterval  time.Duration
	metadataTimeout  time.Duration
	stallTimeout     time.Duration
	seedDuration     time.Duration
	minimumFreeBytes int64
	now              func() time.Time

	attachMu   sync.Mutex
	mu         sync.Mutex
	runtime    runtimeClient
	runContext context.Context
	cancel     context.CancelFunc
	done       chan struct{}
	runID      uint64
	closed     bool
	managed    map[string]*managedTorrent
}

type managedTorrent struct {
	mu                 sync.Mutex
	download           app.Download
	torrent            runtimeTorrent
	selected           map[string]bool
	selectionStarted   bool
	lastStats          runtimeStats
	lastSample         time.Time
	lastCompletedBytes int64
	lastProgressAt     time.Time
	attachedAt         time.Time
}

func New(parent context.Context, store downloadStore, workflow workflow, gate vpn.Gate, networkIsolated bool, dataDir string, options ...Option) (*Supervisor, error) {
	if parent == nil || store == nil || workflow == nil || gate == nil {
		return nil, errors.New("torrent supervisor dependencies are required")
	}
	dataDir = strings.TrimSpace(dataDir)
	if dataDir == "" {
		return nil, errors.New("torrent data directory is required")
	}
	supervisor := &Supervisor{
		parent: parent, store: store, workflow: workflow, gate: gate, networkIsolated: networkIsolated, dataDir: dataDir,
		runtimeFactory: newAnacrolixRuntime, monitorInterval: time.Second,
		metadataTimeout: 10 * time.Minute, stallTimeout: 20 * time.Minute,
		now: time.Now, managed: make(map[string]*managedTorrent),
		httpClient: &http.Client{Timeout: 30 * time.Second},
	}
	supervisor.httpClient.CheckRedirect = sameOriginRedirect
	for _, option := range options {
		option(supervisor)
	}
	if supervisor.runtimeFactory == nil || supervisor.httpClient == nil {
		return nil, errors.New("torrent runtime and HTTP client are required")
	}
	if supervisor.httpClient.CheckRedirect == nil {
		supervisor.httpClient.CheckRedirect = sameOriginRedirect
	}
	return supervisor, nil
}

// SetGate is called for every VPN gate transition. It reads the gate again so
// asynchronously delivered callbacks cannot apply a stale transition.
func (supervisor *Supervisor) SetGate(_ bool) {
	if supervisor.vpnReady() {
		go func() {
			if err := supervisor.ensureRunning(); err != nil && !errors.Is(err, ErrVPNGateClosed) &&
				!errors.Is(err, context.Canceled) {
				slog.Error("start torrent runtime", "error", err)
			}
		}()
		return
	}
	supervisor.stop(true)
}

func (supervisor *Supervisor) Queue(ctx context.Context, requestID, candidateID string) (app.Download, error) {
	if !supervisor.vpnReady() {
		return app.Download{}, ErrVPNGateClosed
	}
	download, candidate, err := supervisor.workflow.PrepareTorrentAcquisition(ctx, requestID, candidateID)
	if err != nil {
		return app.Download{}, err
	}
	if err := supervisor.checkDiskSpace(candidate.Size); err != nil {
		return download, err
	}
	if err := supervisor.ensureRunning(); err != nil {
		return download, err
	}
	if err := supervisor.attach(download); err != nil {
		download.Error = err.Error()
		_ = supervisor.workflow.SaveDownloadProgress(ctx, download, nil)
		return download, err
	}
	return supervisor.store.GetDownload(ctx, download.ID)
}

func (supervisor *Supervisor) checkDiskSpace(payloadBytes int64) error {
	if supervisor.minimumFreeBytes <= 0 || payloadBytes <= 0 {
		return nil
	}
	if err := ensurePrivateDirectory(supervisor.dataDir); err != nil {
		return err
	}
	var stats syscall.Statfs_t
	if err := syscall.Statfs(supervisor.dataDir, &stats); err != nil {
		return fmt.Errorf("inspect torrent filesystem capacity: %w", err)
	}
	available := int64(stats.Bavail) * int64(stats.Bsize)
	required := payloadBytes + supervisor.minimumFreeBytes
	if available < required {
		return fmt.Errorf("insufficient torrent disk space: need %d bytes including reserve, have %d", required, available)
	}
	return nil
}

func (supervisor *Supervisor) Close() {
	supervisor.mu.Lock()
	supervisor.closed = true
	supervisor.mu.Unlock()
	supervisor.stop(false)
}

func (supervisor *Supervisor) ensureRunning() error {
	if !supervisor.vpnReady() {
		return ErrVPNGateClosed
	}
	if err := supervisor.parent.Err(); err != nil {
		return err
	}
	supervisor.mu.Lock()
	if supervisor.closed {
		supervisor.mu.Unlock()
		return context.Canceled
	}
	if supervisor.runtime != nil {
		supervisor.mu.Unlock()
		return nil
	}
	supervisor.mu.Unlock()
	if err := ensurePrivateDirectory(supervisor.dataDir); err != nil {
		return err
	}
	runtime, err := supervisor.runtimeFactory(supervisor.dataDir)
	if err != nil {
		return fmt.Errorf("create anacrolix torrent client: %w", err)
	}
	if !supervisor.vpnReady() {
		_ = runtime.Close()
		return ErrVPNGateClosed
	}
	runContext, cancel := context.WithCancel(supervisor.parent)
	supervisor.mu.Lock()
	if supervisor.closed || supervisor.runtime != nil || !supervisor.vpnReady() {
		supervisor.mu.Unlock()
		cancel()
		_ = runtime.Close()
		if !supervisor.vpnReady() {
			return ErrVPNGateClosed
		}
		return nil
	}
	supervisor.runID++
	runID := supervisor.runID
	done := make(chan struct{})
	supervisor.runtime = runtime
	supervisor.runContext = runContext
	supervisor.cancel = cancel
	supervisor.done = done
	supervisor.managed = make(map[string]*managedTorrent)
	supervisor.mu.Unlock()
	go supervisor.run(runContext, runID, done)
	return nil
}

func (supervisor *Supervisor) run(ctx context.Context, runID uint64, done chan struct{}) {
	defer close(done)
	monitor := time.NewTicker(supervisor.monitorInterval)
	restore := time.NewTicker(30 * time.Second)
	defer monitor.Stop()
	defer restore.Stop()
	supervisor.restore(ctx, runID)
	for {
		select {
		case <-ctx.Done():
			return
		case <-monitor.C:
			supervisor.refresh(ctx, runID)
		case <-restore.C:
			supervisor.restore(ctx, runID)
		}
	}
}

func (supervisor *Supervisor) restore(ctx context.Context, runID uint64) {
	downloads, err := supervisor.store.ListResumableDownloads(ctx)
	if err != nil {
		if !errors.Is(err, context.Canceled) {
			slog.Error("restore torrent downloads", "error", err)
		}
		return
	}
	for _, download := range downloads {
		if !supervisor.isCurrent(runID) {
			return
		}
		if supervisor.seedingExpired(download) {
			download.DownloadRate = 0
			download.UploadRate = 0
			download.Peers = 0
			download.Seeders = 0
			if err := supervisor.workflow.MarkDownloadState(ctx, download, download.Files,
				app.DownloadStateSeedStopped, ""); err != nil && !errors.Is(err, app.ErrConflict) {
				slog.Error("stop expired torrent seeding", "download", download.ID, "error", err)
			}
			continue
		}
		if err := supervisor.attach(download); err != nil && !errors.Is(err, ErrVPNGateClosed) &&
			!errors.Is(err, context.Canceled) {
			download.Error = err.Error()
			_ = supervisor.workflow.SaveDownloadProgress(ctx, download, nil)
		}
	}
}

func (supervisor *Supervisor) attach(download app.Download) error {
	supervisor.attachMu.Lock()
	defer supervisor.attachMu.Unlock()
	supervisor.mu.Lock()
	if managed := supervisor.managed[download.ID]; managed != nil {
		supervisor.mu.Unlock()
		return nil
	}
	runtime := supervisor.runtime
	runID := supervisor.runID
	networkContext := supervisor.runContext
	if supervisor.cancel == nil || runtime == nil || !supervisor.vpnReady() {
		supervisor.mu.Unlock()
		return ErrVPNGateClosed
	}
	supervisor.mu.Unlock()

	source, err := supervisor.workflow.TorrentSource(networkContext, download.CandidateID)
	if err != nil {
		return err
	}
	if download.InfoHash == "" {
		download.InfoHash = strings.ToLower(strings.TrimSpace(source.InfoHash))
	}
	var handle runtimeTorrent
	switch {
	case len(download.Metainfo) > 0:
		handle, err = runtime.AddMetainfo(download.Metainfo)
	case strings.HasPrefix(strings.ToLower(strings.TrimSpace(source.DownloadURL)), "magnet:"):
		handle, err = runtime.AddMagnet(source.DownloadURL)
	default:
		var info *metainfo.MetaInfo
		download.Metainfo, info, err = supervisor.fetchMetainfo(networkContext, source.DownloadURL)
		if err == nil {
			download.InfoHash = info.HashInfoBytes().HexString()
			download.UpdatedAt = supervisor.now().UTC()
			err = supervisor.workflow.SaveDownloadProgress(networkContext, download, nil)
		}
		if err == nil {
			handle, err = runtime.AddMetainfo(download.Metainfo)
		}
	}
	if err != nil {
		return errors.New("torrent metadata could not be attached")
	}
	now := supervisor.now()
	lastProgressAt := initialProgressAt(download, now)
	managed := &managedTorrent{
		download: download, torrent: handle, selected: selectedFromDownload(download),
		lastStats: handle.Stats(), lastSample: now, lastCompletedBytes: download.CompletedBytes,
		lastProgressAt: lastProgressAt, attachedAt: now,
	}
	supervisor.mu.Lock()
	if supervisor.runID != runID || supervisor.runtime != runtime || !supervisor.vpnReady() {
		supervisor.mu.Unlock()
		handle.Drop()
		return ErrVPNGateClosed
	}
	supervisor.managed[download.ID] = managed
	supervisor.mu.Unlock()
	return supervisor.updateManaged(networkContext, runID, managed)
}

func (supervisor *Supervisor) refresh(ctx context.Context, runID uint64) {
	supervisor.mu.Lock()
	if supervisor.runID != runID {
		supervisor.mu.Unlock()
		return
	}
	managed := make([]*managedTorrent, 0, len(supervisor.managed))
	for _, torrent := range supervisor.managed {
		managed = append(managed, torrent)
	}
	supervisor.mu.Unlock()
	for _, torrent := range managed {
		torrent.mu.Lock()
		downloadID := torrent.download.ID
		torrent.mu.Unlock()
		if err := supervisor.updateManaged(ctx, runID, torrent); err != nil &&
			!errors.Is(err, context.Canceled) && !errors.Is(err, app.ErrNotFound) {
			slog.Error("update torrent download", "download", downloadID, "error", err)
		}
	}
}

func (supervisor *Supervisor) updateManaged(ctx context.Context, runID uint64, managed *managedTorrent) error {
	managed.mu.Lock()
	defer managed.mu.Unlock()
	if !supervisor.isCurrent(runID) {
		return context.Canceled
	}
	latest, err := supervisor.store.GetDownload(ctx, managed.download.ID)
	if err != nil {
		return err
	}
	managed.download = latest
	if !latest.State.IsResumable() {
		managed.torrent.Drop()
		supervisor.removeManaged(runID, latest.ID)
		return nil
	}
	if !managed.torrent.Ready() {
		if supervisor.now().Sub(managed.attachedAt) >= supervisor.metadataTimeout {
			latest.DownloadRate = 0
			latest.UploadRate = 0
			reason := "torrent metadata was not found before the timeout"
			if err := supervisor.workflow.MarkDownloadState(ctx, latest, nil, app.DownloadStateFailed, reason); err != nil {
				return err
			}
			managed.torrent.Drop()
			supervisor.removeManaged(runID, latest.ID)
		}
		return nil
	}
	request, err := supervisor.workflow.GetRequest(ctx, latest.RequestID)
	if err != nil {
		return err
	}
	if request.Status == app.RequestStatusCancelled {
		managed.torrent.Drop()
		supervisor.removeManaged(runID, latest.ID)
		return nil
	}
	if supervisor.seedingExpired(latest) {
		latest.DownloadRate = 0
		latest.UploadRate = 0
		latest.Peers = 0
		latest.Seeders = 0
		if err := supervisor.workflow.MarkDownloadState(ctx, latest, latest.Files, app.DownloadStateSeedStopped, ""); err != nil {
			return err
		}
		managed.torrent.Drop()
		supervisor.removeManaged(runID, latest.ID)
		return nil
	}
	runtimeFiles := managed.torrent.Files()
	if !selectionMatchesRuntime(managed.selected, runtimeFiles) {
		managed.selected, latest.Files, err = wantedFiles(latest.ID, request, runtimeFiles)
		if err != nil {
			return supervisor.workflow.MarkDownloadState(ctx, latest, nil, app.DownloadStateFailed, err.Error())
		}
	}
	// Download priorities belong to the runtime handle, not to persisted state.
	// Reapply them once whenever a torrent is attached, including after a
	// backend restart or a VPN-gate restart.
	if !managed.selectionStarted {
		for _, file := range runtimeFiles {
			if managed.selected[file.Path()] {
				file.Download()
			}
		}
		managed.selectionStarted = true
	}
	if len(latest.Metainfo) == 0 {
		latest.Metainfo, err = managed.torrent.Metainfo()
		if err != nil {
			return err
		}
	}
	latest.InfoHash = managed.torrent.InfoHash()
	latest.Name = managed.torrent.Name()
	latest.DownloadPath = filepath.Join(supervisor.dataDir, latest.InfoHash)
	latest.Files, latest.TotalBytes, latest.CompletedBytes = snapshotFiles(latest.ID, runtimeFiles, managed.selected)
	stats := managed.torrent.Stats()
	now := supervisor.now()
	seconds := now.Sub(managed.lastSample).Seconds()
	if seconds > 0 {
		latest.DownloadRate = nonnegativeRate(stats.BytesRead-managed.lastStats.BytesRead, seconds)
		latest.UploadRate = nonnegativeRate(stats.BytesWritten-managed.lastStats.BytesWritten, seconds)
	}
	managed.lastStats = stats
	managed.lastSample = now
	latest.Peers = stats.ActivePeers
	latest.Seeders = stats.ConnectedSeeders
	latest.Error = ""
	if latest.CompletedBytes > managed.lastCompletedBytes {
		managed.lastProgressAt = now
	}
	managed.lastCompletedBytes = latest.CompletedBytes
	complete := latest.TotalBytes > 0 && latest.CompletedBytes >= latest.TotalBytes
	if !complete && latest.TotalBytes > 0 && supervisor.stallTimeout > 0 &&
		now.Sub(managed.lastProgressAt) >= supervisor.stallTimeout {
		latest.DownloadRate = 0
		latest.UploadRate = 0
		reason := fmt.Sprintf("torrent received no data for %s; its reported peers may be unavailable", supervisor.stallTimeout)
		err = supervisor.workflow.MarkDownloadState(ctx, latest, latest.Files, app.DownloadStateFailed, reason)
		if err == nil {
			managed.download = latest
			managed.torrent.Drop()
			supervisor.removeManaged(runID, latest.ID)
		}
		return err
	}
	switch {
	case complete && latest.State != app.DownloadStateCompleted:
		err = supervisor.workflow.MarkDownloadState(ctx, latest, latest.Files, app.DownloadStateCompleted, "")
	case latest.State == app.DownloadStateCompleted:
		err = supervisor.workflow.SaveDownloadProgress(ctx, latest, latest.Files)
	case latest.State != app.DownloadStateDownloading:
		err = supervisor.workflow.MarkDownloadState(ctx, latest, latest.Files, app.DownloadStateDownloading, "")
	default:
		err = supervisor.workflow.SaveDownloadProgress(ctx, latest, latest.Files)
	}
	managed.download = latest
	return err
}

func (supervisor *Supervisor) seedingExpired(download app.Download) bool {
	return download.State == app.DownloadStateCompleted && download.CompletedAt != nil && supervisor.seedDuration > 0 &&
		!supervisor.now().Before(download.CompletedAt.Add(supervisor.seedDuration))
}

func (supervisor *Supervisor) stop(persistPaused bool) {
	supervisor.mu.Lock()
	runtime, cancel, done := supervisor.runtime, supervisor.cancel, supervisor.done
	managed := make([]*managedTorrent, 0, len(supervisor.managed))
	for _, torrent := range supervisor.managed {
		managed = append(managed, torrent)
	}
	supervisor.runID++
	supervisor.runtime = nil
	supervisor.runContext = nil
	supervisor.cancel = nil
	supervisor.done = nil
	supervisor.managed = make(map[string]*managedTorrent)
	supervisor.mu.Unlock()
	if cancel != nil {
		cancel()
	}
	if runtime != nil {
		_ = runtime.Close()
	}
	if done != nil {
		select {
		case <-done:
		case <-time.After(5 * time.Second):
		}
	}
	if !persistPaused || supervisor.parent.Err() != nil {
		return
	}
	ctx, cancelPersist := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancelPersist()
	for _, torrent := range managed {
		torrent.mu.Lock()
		download := torrent.download
		torrent.mu.Unlock()
		if download.State != app.DownloadStateFetchingMetadata && download.State != app.DownloadStateDownloading {
			continue
		}
		download.DownloadRate = 0
		download.UploadRate = 0
		if err := supervisor.workflow.MarkDownloadState(ctx, download, download.Files,
			app.DownloadStatePausedVPN, "VPN gate closed; torrent networking stopped"); err != nil &&
			!errors.Is(err, app.ErrConflict) {
			slog.Error("pause torrent after VPN gate closed", "download", download.ID, "error", err)
		}
	}
}

func (supervisor *Supervisor) fetchMetainfo(ctx context.Context, source string) ([]byte, *metainfo.MetaInfo, error) {
	parsed, err := url.Parse(strings.TrimSpace(source))
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || parsed.Host == "" {
		return nil, nil, errors.New("torrent source must be a magnet or HTTP(S) URL")
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, parsed.String(), nil)
	if err != nil {
		return nil, nil, err
	}
	request.Header.Set("Accept", "application/x-bittorrent, application/octet-stream;q=0.9")
	response, err := supervisor.httpClient.Do(request)
	if err != nil {
		return nil, nil, errors.New("fetch torrent metainfo request failed")
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 64<<10))
		return nil, nil, fmt.Errorf("torrent source returned HTTP %d", response.StatusCode)
	}
	value, err := io.ReadAll(io.LimitReader(response.Body, maxMetainfoBytes+1))
	if err != nil {
		return nil, nil, err
	}
	if len(value) > maxMetainfoBytes {
		return nil, nil, fmt.Errorf("torrent metainfo exceeds %d bytes", maxMetainfoBytes)
	}
	info, err := metainfo.Load(bytes.NewReader(value))
	if err != nil {
		return nil, nil, fmt.Errorf("decode torrent metainfo: %w", err)
	}
	return value, info, nil
}

func sameOriginRedirect(request *http.Request, via []*http.Request) error {
	if len(via) > 3 {
		return errors.New("too many torrent-source redirects")
	}
	origin := via[0].URL
	if request.URL.Scheme != origin.Scheme || !strings.EqualFold(request.URL.Host, origin.Host) {
		return errors.New("torrent-source redirect changed origin")
	}
	request.Header.Del("Referer")
	return nil
}

func (supervisor *Supervisor) isCurrent(runID uint64) bool {
	supervisor.mu.Lock()
	defer supervisor.mu.Unlock()
	return supervisor.runID == runID && supervisor.runtime != nil && supervisor.vpnReady()
}

// vpnReady deliberately requires two independent conditions: the live VPN
// health gate and deployment attestation that this process shares Gluetun's
// network namespace. Neither condition alone is sufficient to create or keep
// a torrent client running.
func (supervisor *Supervisor) vpnReady() bool {
	return supervisor.networkIsolated && supervisor.gate.Open()
}

func (supervisor *Supervisor) removeManaged(runID uint64, id string) {
	supervisor.mu.Lock()
	if supervisor.runID == runID {
		delete(supervisor.managed, id)
	}
	supervisor.mu.Unlock()
}

func selectedFromDownload(download app.Download) map[string]bool {
	selected := make(map[string]bool)
	for _, file := range download.Files {
		if file.Selected {
			selected[file.Path] = true
		}
	}
	return selected
}

func initialProgressAt(download app.Download, now time.Time) time.Time {
	// A zero-byte download has never made payload progress. Preserve its
	// original start time across runtime restarts so restarting the service
	// cannot indefinitely postpone the no-progress timeout.
	if download.CompletedBytes == 0 && download.StartedAt != nil && download.StartedAt.Before(now) {
		return *download.StartedAt
	}
	return now
}

func selectionMatchesRuntime(selected map[string]bool, files []runtimeFile) bool {
	if len(selected) == 0 {
		return false
	}
	available := make(map[string]bool, len(files))
	for _, file := range files {
		available[file.Path()] = true
	}
	for path := range selected {
		if !available[path] {
			return false
		}
	}
	return true
}

func snapshotFiles(downloadID string, files []runtimeFile, selected map[string]bool) ([]app.DownloadFile, int64, int64) {
	result := make([]app.DownloadFile, 0, len(files))
	var total, completed int64
	for _, file := range files {
		fileCompleted := file.BytesCompleted()
		isSelected := selected[file.Path()]
		result = append(result, app.DownloadFile{
			ID: stableFileID(downloadID, file.Path()), DownloadID: downloadID, Path: file.Path(),
			Length: file.Length(), CompletedBytes: fileCompleted, Selected: isSelected,
		})
		if isSelected {
			total += file.Length()
			if fileCompleted > file.Length() {
				fileCompleted = file.Length()
			}
			completed += fileCompleted
		}
	}
	return result, total, completed
}

func nonnegativeRate(delta int64, seconds float64) int64 {
	if delta <= 0 || seconds <= 0 {
		return 0
	}
	return int64(float64(delta) / seconds)
}

func ensurePrivateDirectory(path string) error {
	if err := os.MkdirAll(path, 0o700); err != nil {
		return fmt.Errorf("create torrent data directory: %w", err)
	}
	return os.Chmod(path, 0o700)
}
