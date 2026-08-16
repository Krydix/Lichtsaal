package app

import (
	"context"
	"errors"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

var (
	ErrNotFound      = errors.New("not found")
	ErrNotConfigured = errors.New("not configured")
	ErrConflict      = errors.New("conflict")
)

type Store interface {
	CreateRequest(context.Context, MediaRequest, events.Event) (MediaRequest, events.Event, error)
	UpdateRequest(context.Context, MediaRequest, RequestStatus, events.Event) (events.Event, error)
	GetRequest(context.Context, string) (MediaRequest, error)
	ListActiveRequests(context.Context) ([]MediaRequest, error)
	ListRequests(context.Context, int) ([]MediaRequest, error)
	ListEvents(context.Context, int64, int) ([]events.Event, error)
	CreateIndexer(context.Context, IndexerConfiguration) (IndexerConfiguration, error)
	UpdateIndexer(context.Context, IndexerConfiguration) (IndexerConfiguration, error)
	GetIndexer(context.Context, string) (IndexerConfiguration, error)
	ListIndexers(context.Context) ([]IndexerConfiguration, error)
	DeleteIndexer(context.Context, string) error
	SaveReleaseSearch(context.Context, ReleaseSearchResult, events.Event) (events.Event, error)
	LatestReleaseSearch(context.Context, string) (ReleaseSearchResult, error)
	GetReleaseCandidate(context.Context, string) (ReleaseCandidate, error)
	SelectReleaseAndEnqueue(context.Context, MediaRequest, Job, events.Event) (Job, events.Event, error)
	GetJob(context.Context, string) (Job, error)
	ListJobs(context.Context, string, int) ([]Job, error)
	ClaimJob(context.Context, string, time.Time, time.Time) (Job, error)
	UpdateJob(context.Context, Job, string, events.Event) (events.Event, error)
	WakeJobs(context.Context, string, time.Time) error
	CreateDownload(context.Context, Download) (Download, error)
	UpdateDownload(context.Context, Download, []DownloadFile) error
	GetDownload(context.Context, string) (Download, error)
	GetDownloadForRequest(context.Context, string) (Download, error)
	ListDownloads(context.Context, string, int) ([]Download, error)
	ListResumableDownloads(context.Context) ([]Download, error)
	CreateMediaImport(context.Context, MediaImport) (MediaImport, error)
	UpdateMediaImport(context.Context, MediaImport, []ImportFile) error
	GetMediaImport(context.Context, string) (MediaImport, error)
	GetMediaImportForDownload(context.Context, string) (MediaImport, error)
	ListMediaImports(context.Context, string, int) ([]MediaImport, error)
	ListImportableDownloads(context.Context) ([]Download, error)
	CreateKodiScan(context.Context, KodiScan, events.Event) (KodiScan, events.Event, error)
	ClaimKodiScan(context.Context, string, time.Time, time.Time) (KodiScan, error)
	UpdateKodiScan(context.Context, KodiScan, string, events.Event) (events.Event, error)
	GetKodiScan(context.Context, string) (KodiScan, error)
	ListKodiScans(context.Context, string, int) ([]KodiScan, error)
	ListKodiScanCandidates(context.Context) ([]MediaImport, error)
	ListKodiScansForReconciliation(context.Context) ([]KodiScan, error)
	Close() error
}

type Catalog interface {
	Search(context.Context, string, MediaType, int) ([]CatalogResult, error)
	Discover(context.Context, MediaType, int) ([]CatalogResult, error)
	Details(context.Context, MediaType, string) (CatalogDetails, error)
	Season(context.Context, string, int) (CatalogSeasonDetails, error)
}

type ReleaseSearcher interface {
	ValidateIndexer(IndexerConfiguration) error
	TestIndexer(context.Context, IndexerConfiguration) error
	Search(context.Context, []IndexerConfiguration, ReleaseSearchQuery) (ReleaseSearchResult, error)
}
