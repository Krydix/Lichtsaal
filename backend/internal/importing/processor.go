package importing

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"path"
	"path/filepath"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type importStore interface {
	ListImportableDownloads(context.Context) ([]app.Download, error)
	GetMediaImport(context.Context, string) (app.MediaImport, error)
}

type workflow interface {
	PrepareMediaImport(context.Context, string, string) (app.MediaImport, app.Download, app.MediaRequest, app.ReleaseCandidate, error)
	SaveMediaImport(context.Context, app.MediaImport, []app.ImportFile) error
	MarkMediaImportState(context.Context, app.MediaImport, []app.ImportFile, app.ImportState, string) error
	GetRequest(context.Context, string) (app.MediaRequest, error)
}

type Option func(*Processor)

func WithInterval(interval time.Duration) Option {
	return func(processor *Processor) { processor.interval = interval }
}

func WithLinker(link func(string, string) error) Option {
	return func(processor *Processor) { processor.link = link }
}

func WithLibraryFolders(moviesFolder, seriesFolder string) Option {
	return func(processor *Processor) {
		processor.moviesFolder = moviesFolder
		processor.seriesFolder = seriesFolder
	}
}

type Processor struct {
	store        importStore
	workflow     workflow
	libraryRoot  string
	moviesFolder string
	seriesFolder string
	interval     time.Duration
	link         func(string, string) error
}

func New(store importStore, workflow workflow, libraryRoot string, options ...Option) (*Processor, error) {
	if store == nil || workflow == nil {
		return nil, errors.New("media importer dependencies are required")
	}
	libraryRoot = strings.TrimSpace(libraryRoot)
	if libraryRoot == "" {
		return nil, errors.New("library root is required")
	}
	absoluteRoot, err := filepath.Abs(libraryRoot)
	if err != nil {
		return nil, err
	}
	processor := &Processor{
		store: store, workflow: workflow, libraryRoot: absoluteRoot,
		moviesFolder: "Movies", seriesFolder: "TV Shows", interval: time.Second, link: os.Link,
	}
	for _, option := range options {
		option(processor)
	}
	if processor.interval <= 0 || processor.link == nil {
		return nil, errors.New("media importer interval and linker are required")
	}
	processor.moviesFolder, err = cleanLibraryFolder(processor.moviesFolder)
	if err != nil {
		return nil, fmt.Errorf("movies library folder: %w", err)
	}
	processor.seriesFolder, err = cleanLibraryFolder(processor.seriesFolder)
	if err != nil {
		return nil, fmt.Errorf("series library folder: %w", err)
	}
	return processor, nil
}

func cleanLibraryFolder(value string) (string, error) {
	value = strings.TrimSpace(strings.ReplaceAll(value, "\\", "/"))
	cleaned := path.Clean(value)
	if cleaned == "." || path.IsAbs(cleaned) || cleaned == ".." || strings.HasPrefix(cleaned, "../") {
		return "", errors.New("must be a safe relative path below the media root")
	}
	return cleaned, nil
}

func (processor *Processor) Run(ctx context.Context) {
	processor.processPending(ctx)
	ticker := time.NewTicker(processor.interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			processor.processPending(ctx)
		}
	}
}

func (processor *Processor) processPending(ctx context.Context) {
	downloads, err := processor.store.ListImportableDownloads(ctx)
	if err != nil {
		if !errors.Is(err, context.Canceled) {
			slog.Error("list importable downloads", "error", err)
		}
		return
	}
	for _, download := range downloads {
		if err := processor.Process(ctx, download.ID); err != nil && !errors.Is(err, context.Canceled) &&
			!errors.Is(err, app.ErrConflict) {
			slog.Error("import completed torrent", "download", download.ID, "error", err)
		}
	}
}

func (processor *Processor) Process(ctx context.Context, downloadID string) error {
	mediaImport, download, mediaRequest, candidate, err := processor.workflow.PrepareMediaImport(ctx, downloadID, processor.libraryRoot)
	if err != nil {
		return err
	}
	if mediaImport.State == app.ImportStateCompleted {
		return processor.workflow.MarkMediaImportState(ctx, mediaImport, mediaImport.Files, app.ImportStateCompleted, "")
	}
	if mediaImport.State == app.ImportStateCancelled || mediaImport.State == app.ImportStateFailed {
		return nil
	}
	if mediaImport.State == app.ImportStateVerifying {
		files, planErr := processor.verifyAndPlan(ctx, mediaImport, download, mediaRequest, candidate)
		if planErr != nil {
			return processor.fail(ctx, mediaImport, nil, planErr)
		}
		mediaImport.State = app.ImportStateImporting
		mediaImport.Error = ""
		if err := processor.workflow.MarkMediaImportState(ctx, mediaImport, files, app.ImportStateImporting, ""); err != nil {
			return err
		}
		mediaImport.Files = files
		mediaRequest.Status = app.RequestStatusImporting
	}
	if mediaRequest.Status == app.RequestStatusVerifying {
		if err := processor.workflow.MarkMediaImportState(ctx, mediaImport, mediaImport.Files, app.ImportStateImporting, ""); err != nil {
			return err
		}
	}
	if len(mediaImport.Files) == 0 {
		return processor.fail(ctx, mediaImport, nil, errors.New("import plan has no files"))
	}
	if err := processor.validatePlan(mediaImport, download); err != nil {
		return processor.fail(ctx, mediaImport, mediaImport.Files, err)
	}
	if err := processor.linkPlannedFiles(ctx, mediaImport); err != nil {
		if errors.Is(err, context.Canceled) || errors.Is(err, app.ErrConflict) {
			return err
		}
		return processor.fail(ctx, mediaImport, mediaImport.Files, err)
	}
	return processor.workflow.MarkMediaImportState(ctx, mediaImport, mediaImport.Files, app.ImportStateCompleted, "")
}

func (processor *Processor) validatePlan(mediaImport app.MediaImport, download app.Download) error {
	root, err := filepath.Abs(mediaImport.LibraryRoot)
	if err != nil || filepath.Clean(root) != filepath.Clean(processor.libraryRoot) {
		return errors.New("persisted import library root no longer matches the configured library root")
	}
	downloadFiles := make(map[string]app.DownloadFile, len(download.Files))
	for _, file := range download.Files {
		downloadFiles[file.ID] = file
	}
	for _, file := range mediaImport.Files {
		if file.ImportID != mediaImport.ID || !file.Verified || file.TransferMode != "hardlink" || len(file.SHA256) != 64 ||
			!safeRelativePath(file.RelativePath) {
			return fmt.Errorf("persisted import plan for %q is invalid", file.RelativePath)
		}
		downloadFile, ok := downloadFiles[file.DownloadFileID]
		if !ok || !downloadFile.Selected || downloadFile.Length != file.Length || downloadFile.CompletedBytes != downloadFile.Length {
			return fmt.Errorf("persisted import source for %q no longer matches the selected download", file.RelativePath)
		}
		source, err := safePayloadPath(download.DownloadPath, downloadFile.Path)
		if err != nil || filepath.Clean(source) != filepath.Clean(file.SourcePath) {
			return fmt.Errorf("persisted import source for %q is invalid", file.RelativePath)
		}
		destination := filepath.Join(root, filepath.FromSlash(file.RelativePath))
		if filepath.Clean(destination) != filepath.Clean(file.DestinationPath) {
			return fmt.Errorf("persisted import destination for %q is invalid", file.RelativePath)
		}
	}
	return nil
}

func (processor *Processor) verifyAndPlan(ctx context.Context, mediaImport app.MediaImport, download app.Download, mediaRequest app.MediaRequest, candidate app.ReleaseCandidate) ([]app.ImportFile, error) {
	selected := make([]app.DownloadFile, 0)
	for _, file := range download.Files {
		if file.Selected {
			if file.Length <= 0 || file.CompletedBytes != file.Length {
				return nil, fmt.Errorf("selected payload %q is incomplete", file.Path)
			}
			selected = append(selected, file)
		}
	}
	if len(selected) == 0 {
		return nil, errors.New("download has no selected payload files")
	}
	relativePaths, err := libraryRelativePaths(
		mediaRequest, candidate, selected, processor.moviesFolder, processor.seriesFolder,
	)
	if err != nil {
		return nil, err
	}
	result := make([]app.ImportFile, 0, len(selected))
	for _, file := range selected {
		source, err := safePayloadPath(download.DownloadPath, file.Path)
		if err != nil {
			return nil, err
		}
		checksum, err := fileSHA256(ctx, source, file.Length)
		if err != nil {
			return nil, fmt.Errorf("verify %q: %w", file.Path, err)
		}
		relative := relativePaths[file.ID]
		destination := filepath.Join(mediaImport.LibraryRoot, filepath.FromSlash(relative))
		identifier := sha256.Sum256([]byte(mediaImport.ID + "\x00" + file.ID))
		result = append(result, app.ImportFile{
			ID: fmt.Sprintf("%x", identifier[:16]), ImportID: mediaImport.ID, DownloadFileID: file.ID,
			RelativePath: relative, SourcePath: source, DestinationPath: destination,
			Length: file.Length, SHA256: checksum, Verified: true, TransferMode: "hardlink",
		})
	}
	return result, nil
}

func (processor *Processor) linkPlannedFiles(ctx context.Context, mediaImport app.MediaImport) error {
	stageRelative := filepath.Join(".kodiyt-import-staging", mediaImport.ID)
	stageRoot, err := ensureDirectory(mediaImport.LibraryRoot, stageRelative)
	if err != nil {
		return err
	}
	defer os.RemoveAll(stageRoot)
	for _, file := range mediaImport.Files {
		if err := processor.checkActive(ctx, mediaImport.RequestID); err != nil {
			return err
		}
		checksum, err := fileSHA256(ctx, file.SourcePath, file.Length)
		if err != nil || checksum != file.SHA256 {
			if err == nil {
				err = errors.New("payload checksum changed after verification")
			}
			return fmt.Errorf("revalidate %q: %w", file.RelativePath, err)
		}
		stagePath := filepath.Join(stageRoot, filepath.FromSlash(file.RelativePath))
		if _, err := ensureDirectory(stageRoot, filepath.Dir(filepath.FromSlash(file.RelativePath))); err != nil {
			return err
		}
		if _, err := ensureHardlink(file.SourcePath, stagePath, processor.link); err != nil {
			return fmt.Errorf("stage %q: %w", file.RelativePath, err)
		}
	}

	created := make([]string, 0, len(mediaImport.Files))
	for index := range mediaImport.Files {
		file := &mediaImport.Files[index]
		if err := processor.checkActive(ctx, mediaImport.RequestID); err != nil {
			removeCreatedLinks(created)
			return err
		}
		if _, err := ensureDirectory(mediaImport.LibraryRoot, filepath.Dir(filepath.FromSlash(file.RelativePath))); err != nil {
			removeCreatedLinks(created)
			return err
		}
		stagePath := filepath.Join(stageRoot, filepath.FromSlash(file.RelativePath))
		wasCreated, err := ensureHardlink(stagePath, file.DestinationPath, processor.link)
		if err != nil {
			removeCreatedLinks(created)
			return fmt.Errorf("import %q: %w", file.RelativePath, err)
		}
		if wasCreated {
			created = append(created, file.DestinationPath)
		}
		file.Linked = true
		if err := processor.workflow.SaveMediaImport(ctx, mediaImport, mediaImport.Files); err != nil {
			removeCreatedLinks(created)
			return err
		}
	}
	return nil
}

func (processor *Processor) checkActive(ctx context.Context, requestID string) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	mediaRequest, err := processor.workflow.GetRequest(ctx, requestID)
	if err != nil {
		return err
	}
	if mediaRequest.Status == app.RequestStatusCancelled {
		return fmt.Errorf("%w: request was cancelled", app.ErrConflict)
	}
	if mediaRequest.Status != app.RequestStatusImporting {
		return fmt.Errorf("%w: request left importing state", app.ErrConflict)
	}
	return nil
}

func (processor *Processor) fail(ctx context.Context, mediaImport app.MediaImport, files []app.ImportFile, failure error) error {
	if markErr := processor.workflow.MarkMediaImportState(ctx, mediaImport, files, app.ImportStateFailed, failure.Error()); markErr != nil {
		if errors.Is(markErr, app.ErrConflict) {
			return markErr
		}
		return errors.Join(failure, markErr)
	}
	return failure
}
