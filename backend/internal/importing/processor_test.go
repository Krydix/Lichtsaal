package importing

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
	storepkg "github.com/christiantrieb/kodiyt-remote/backend/internal/platform/sqlite"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
)

type fixtureSearcher struct {
	parsed releases.Release
}

func (fixtureSearcher) ValidateIndexer(app.IndexerConfiguration) error              { return nil }
func (fixtureSearcher) TestIndexer(context.Context, app.IndexerConfiguration) error { return nil }
func (searcher fixtureSearcher) Search(_ context.Context, configurations []app.IndexerConfiguration, query app.ReleaseSearchQuery) (app.ReleaseSearchResult, error) {
	return app.ReleaseSearchResult{Items: []app.ReleaseCandidate{{
		IndexerID: configurations[0].ID, IndexerName: configurations[0].Name,
		Title: query.Request.Title, DownloadURL: "magnet:?xt=urn:btih:fixture",
		Parsed: searcher.parsed, Decision: scoring.Decision{Accepted: true, Score: 100},
	}}}, nil
}

type importFixture struct {
	ctx         context.Context
	store       *storepkg.Store
	service     *app.Service
	download    app.Download
	source      string
	libraryRoot string
	content     []byte
}

func newMovieFixture(t *testing.T) importFixture {
	t.Helper()
	ctx := context.Background()
	root := t.TempDir()
	store, err := storepkg.Open(ctx, filepath.Join(root, "media.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	service := app.NewService(store, nil, events.NewBus(), app.WithReleaseSearcher(fixtureSearcher{parsed: releases.Release{
		Title: "Arrival", Kind: releases.KindMovie, Year: 2016, Resolution: "1080p", Source: "web-dl",
	}}))
	_, err = service.CreateIndexer(ctx, app.SaveIndexerCommand{
		Name: "Fixture", Type: "torznab", BaseURL: "https://indexer.invalid/api", Enabled: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	mediaRequest, err := service.CreateRequest(ctx, app.CreateRequestCommand{
		Media: app.MediaRef{Source: "tmdb", Type: app.MediaTypeMovie, ID: "329865"}, Title: "Arrival",
		Scope: app.RequestScope{Kind: app.ScopeMovie}, QualityProfile: "1080p", RequestedBy: "user:test",
	})
	if err != nil {
		t.Fatal(err)
	}
	search, err := service.SearchRequestReleases(ctx, mediaRequest.ID, "user:test", "")
	if err != nil {
		t.Fatal(err)
	}
	selection, err := service.SelectReleaseCandidate(ctx, mediaRequest.ID, search.Items[0].ID, "user:test", "")
	if err != nil {
		t.Fatal(err)
	}
	download, _, err := service.PrepareTorrentAcquisition(ctx, mediaRequest.ID, selection.Candidate.ID)
	if err != nil {
		t.Fatal(err)
	}
	download.InfoHash = strings.Repeat("a", 40)
	download.DownloadPath = filepath.Join(root, "torrents", download.InfoHash)
	relative := "Arrival.2016/Arrival.2016.1080p.WEB-DL.mkv"
	source := filepath.Join(download.DownloadPath, filepath.FromSlash(relative))
	if err := os.MkdirAll(filepath.Dir(source), 0o700); err != nil {
		t.Fatal(err)
	}
	content := []byte("local torrent payload fixture")
	if err := os.WriteFile(source, content, 0o600); err != nil {
		t.Fatal(err)
	}
	files := []app.DownloadFile{{
		ID: "payload-file", DownloadID: download.ID, Path: relative, Length: int64(len(content)),
		CompletedBytes: int64(len(content)), Selected: true,
	}}
	download.TotalBytes, download.CompletedBytes = int64(len(content)), int64(len(content))
	if err := service.MarkDownloadState(ctx, download, files, app.DownloadStateDownloading, ""); err != nil {
		t.Fatal(err)
	}
	if err := service.MarkDownloadState(ctx, download, files, app.DownloadStateCompleted, ""); err != nil {
		t.Fatal(err)
	}
	download, err = service.GetDownload(ctx, download.ID)
	if err != nil {
		t.Fatal(err)
	}
	return importFixture{ctx: ctx, store: store, service: service, download: download, source: source,
		libraryRoot: filepath.Join(root, "library"), content: content}
}

func TestProcessorVerifiesAndHardlinksWithoutChangingSeedPayload(t *testing.T) {
	fixture := newMovieFixture(t)
	pending, err := fixture.store.ListImportableDownloads(fixture.ctx)
	if err != nil || len(pending) != 1 || pending[0].ID != fixture.download.ID {
		t.Fatalf("importable downloads = %#v, error = %v", pending, err)
	}
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot)
	if err != nil {
		t.Fatal(err)
	}
	if err := processor.Process(fixture.ctx, fixture.download.ID); err != nil {
		t.Fatal(err)
	}
	imports, err := fixture.service.ListMediaImports(fixture.ctx, fixture.download.RequestID, 10)
	if err != nil || len(imports) != 1 {
		t.Fatalf("imports = %#v, error = %v", imports, err)
	}
	mediaImport := imports[0]
	if mediaImport.State != app.ImportStateCompleted || len(mediaImport.Files) != 1 ||
		!mediaImport.Files[0].Verified || !mediaImport.Files[0].Linked {
		t.Fatalf("media import = %#v", mediaImport)
	}
	wantedRelative := "Movies/Arrival (2016) {tmdb=329865}/Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv"
	if mediaImport.Files[0].RelativePath != wantedRelative || len(mediaImport.Files[0].SHA256) != 64 {
		t.Fatalf("import file = %#v", mediaImport.Files[0])
	}
	destination := filepath.Join(fixture.libraryRoot, filepath.FromSlash(wantedRelative))
	sourceInfo, err := os.Stat(fixture.source)
	if err != nil {
		t.Fatal(err)
	}
	destinationInfo, err := os.Stat(destination)
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(sourceInfo, destinationInfo) {
		t.Fatal("library file does not share the seed payload inode")
	}
	seedContent, err := os.ReadFile(fixture.source)
	if err != nil || string(seedContent) != string(fixture.content) {
		t.Fatalf("seed payload changed: %q, error = %v", seedContent, err)
	}
	mediaRequest, err := fixture.service.GetRequest(fixture.ctx, fixture.download.RequestID)
	if err != nil || mediaRequest.Status != app.RequestStatusKodiScanning {
		t.Fatalf("request = %#v, error = %v", mediaRequest, err)
	}
	public, _ := json.Marshal(mediaImport)
	if strings.Contains(string(public), fixture.source) || strings.Contains(string(public), fixture.libraryRoot) {
		t.Fatalf("public import exposed host paths: %s", public)
	}
	if err := processor.Process(fixture.ctx, fixture.download.ID); err != nil {
		t.Fatalf("restart reconciliation failed: %v", err)
	}
	fixture.download.UploadRate = 1024
	if err := fixture.service.SaveDownloadProgress(fixture.ctx, fixture.download, fixture.download.Files); err != nil {
		t.Fatalf("completed seeding progress conflicted with import references: %v", err)
	}
	mediaImport, err = fixture.service.GetMediaImport(fixture.ctx, mediaImport.ID)
	if err != nil || mediaImport.State != app.ImportStateCompleted || len(mediaImport.Files) != 1 {
		t.Fatalf("seeding refresh changed import = %#v, error = %v", mediaImport, err)
	}
	pending, err = fixture.store.ListImportableDownloads(fixture.ctx)
	if err != nil || len(pending) != 0 {
		t.Fatalf("completed import remained pending: %#v, error = %v", pending, err)
	}
	restartedInfo, err := os.Stat(destination)
	if err != nil || !os.SameFile(sourceInfo, restartedInfo) {
		t.Fatalf("restart changed hardlink identity: %v", err)
	}
}

func TestProcessorFailsExplicitlyAcrossFilesystems(t *testing.T) {
	fixture := newMovieFixture(t)
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot, WithLinker(func(string, string) error {
		return syscall.EXDEV
	}))
	if err != nil {
		t.Fatal(err)
	}
	err = processor.Process(fixture.ctx, fixture.download.ID)
	if err == nil || !strings.Contains(err.Error(), "different filesystems") {
		t.Fatalf("cross-device error = %v", err)
	}
	imports, _ := fixture.service.ListMediaImports(fixture.ctx, fixture.download.RequestID, 10)
	if len(imports) != 1 || imports[0].State != app.ImportStateFailed {
		t.Fatalf("imports = %#v", imports)
	}
	mediaRequest, _ := fixture.service.GetRequest(fixture.ctx, fixture.download.RequestID)
	if mediaRequest.Status != app.RequestStatusFailed {
		t.Fatalf("request status = %q", mediaRequest.Status)
	}
}

func TestProcessorNeverOverwritesLibraryCollision(t *testing.T) {
	fixture := newMovieFixture(t)
	destination := filepath.Join(fixture.libraryRoot, "Movies", "Arrival (2016) {tmdb=329865}",
		"Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv")
	if err := os.MkdirAll(filepath.Dir(destination), 0o750); err != nil {
		t.Fatal(err)
	}
	foreign := []byte("existing library file")
	if err := os.WriteFile(destination, foreign, 0o600); err != nil {
		t.Fatal(err)
	}
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot)
	if err != nil {
		t.Fatal(err)
	}
	err = processor.Process(fixture.ctx, fixture.download.ID)
	if err == nil || !strings.Contains(err.Error(), "library collision") {
		t.Fatalf("collision error = %v", err)
	}
	content, readErr := os.ReadFile(destination)
	if readErr != nil || string(content) != string(foreign) {
		t.Fatalf("collision target changed: %q, error = %v", content, readErr)
	}
	seed, readErr := os.ReadFile(fixture.source)
	if readErr != nil || string(seed) != string(fixture.content) {
		t.Fatalf("seed changed after collision: %q, error = %v", seed, readErr)
	}
}

func TestProcessorCancelsBeforePublishingStagedFile(t *testing.T) {
	fixture := newMovieFixture(t)
	var once sync.Once
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot, WithLinker(func(source, destination string) error {
		err := os.Link(source, destination)
		once.Do(func() {
			_, _ = fixture.service.CancelRequest(context.Background(), fixture.download.RequestID, "user:test", "")
		})
		return err
	}))
	if err != nil {
		t.Fatal(err)
	}
	err = processor.Process(fixture.ctx, fixture.download.ID)
	if !errors.Is(err, app.ErrConflict) {
		t.Fatalf("cancel error = %v", err)
	}
	mediaRequest, _ := fixture.service.GetRequest(fixture.ctx, fixture.download.RequestID)
	if mediaRequest.Status != app.RequestStatusCancelled {
		t.Fatalf("request status = %q", mediaRequest.Status)
	}
	imports, _ := fixture.service.ListMediaImports(fixture.ctx, fixture.download.RequestID, 10)
	if len(imports) != 1 || imports[0].State != app.ImportStateCancelled {
		t.Fatalf("imports = %#v", imports)
	}
	finalPath := filepath.Join(fixture.libraryRoot, "Movies", "Arrival (2016) {tmdb=329865}",
		"Arrival (2016) {tmdb=329865} [1080p WEB-DL].mkv")
	if _, err := os.Stat(finalPath); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("cancelled import published a library file: %v", err)
	}
}

func TestLibraryNamingRejectsDuplicateEpisodeFilesAndSanitizesTitles(t *testing.T) {
	season := 1
	request := app.MediaRequest{
		Media: app.MediaRef{Type: app.MediaTypeTV, ID: "42"}, Title: `CON: A / Show?`,
		Scope: app.RequestScope{Kind: app.ScopeSeason, Season: &season},
	}
	candidate := app.ReleaseCandidate{Parsed: releases.Release{Year: 2024, Resolution: "2160p"}}
	files := []app.DownloadFile{
		{ID: "one", Path: "Show.S01E02.2160p.mkv"},
		{ID: "two", Path: "Show.S01E02.REPACK.2160p.mkv"},
	}
	if _, err := libraryRelativePaths(request, candidate, files, "movies", "series"); err == nil || !strings.Contains(err.Error(), "occurs in both") {
		t.Fatalf("duplicate episode error = %v", err)
	}
	paths, err := libraryRelativePaths(request, candidate, files[:1], "movies", "series")
	if err != nil {
		t.Fatal(err)
	}
	if strings.ContainsAny(paths["one"], `<>:"\\|?*`) || !strings.Contains(paths["one"], "Season 01") ||
		!strings.Contains(paths["one"], "S01E02") {
		t.Fatalf("unsafe or incomplete TV path = %q", paths["one"])
	}
}

func TestProcessorValidatesConfiguredLibraryFolders(t *testing.T) {
	fixture := newMovieFixture(t)
	if _, err := New(fixture.store, fixture.service, fixture.libraryRoot,
		WithLibraryFolders("../movies", "series")); err == nil || !strings.Contains(err.Error(), "safe relative path") {
		t.Fatalf("unsafe library folder error = %v", err)
	}
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot,
		WithLibraryFolders("movies", "series"))
	if err != nil {
		t.Fatal(err)
	}
	if err := processor.Process(fixture.ctx, fixture.download.ID); err != nil {
		t.Fatal(err)
	}
	imports, err := fixture.service.ListMediaImports(fixture.ctx, fixture.download.RequestID, 10)
	if err != nil || len(imports) != 1 || len(imports[0].Files) != 1 ||
		!strings.HasPrefix(imports[0].Files[0].RelativePath, "movies/") {
		t.Fatalf("configured-folder import = %#v, error = %v", imports, err)
	}
}

func TestProcessorRejectsSymlinkPayload(t *testing.T) {
	fixture := newMovieFixture(t)
	target := filepath.Join(filepath.Dir(fixture.source), "real.mkv")
	if err := os.Rename(fixture.source, target); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, fixture.source); err != nil {
		t.Fatal(err)
	}
	processor, err := New(fixture.store, fixture.service, fixture.libraryRoot)
	if err != nil {
		t.Fatal(err)
	}
	err = processor.Process(fixture.ctx, fixture.download.ID)
	if err == nil || !strings.Contains(err.Error(), "not a regular file") {
		t.Fatalf("symlink payload error = %v", err)
	}
}
