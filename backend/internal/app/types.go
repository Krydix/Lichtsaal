package app

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/scoring"
)

type MediaType string

const (
	MediaTypeMovie MediaType = "movie"
	MediaTypeTV    MediaType = "tv"
)

type MediaRef struct {
	Source string    `json:"source"`
	Type   MediaType `json:"type"`
	ID     string    `json:"id"`
}

func (r MediaRef) Validate() error {
	if strings.TrimSpace(r.Source) == "" || strings.TrimSpace(r.ID) == "" {
		return errors.New("media source and id are required")
	}
	if r.Type != MediaTypeMovie && r.Type != MediaTypeTV {
		return fmt.Errorf("unsupported media type %q", r.Type)
	}
	return nil
}

type RequestScopeKind string

const (
	ScopeMovie   RequestScopeKind = "movie"
	ScopeShow    RequestScopeKind = "show"
	ScopeSeason  RequestScopeKind = "season"
	ScopeEpisode RequestScopeKind = "episode"
)

type RequestScope struct {
	Kind    RequestScopeKind `json:"kind"`
	Season  *int             `json:"season,omitempty"`
	Episode *int             `json:"episode,omitempty"`
}

func (s RequestScope) Validate(mediaType MediaType) error {
	switch s.Kind {
	case ScopeMovie:
		if mediaType != MediaTypeMovie {
			return errors.New("movie scope requires movie media")
		}
	case ScopeShow:
		return errors.New("full-show requests are not supported yet; request a season or episode")
	case ScopeSeason:
		if mediaType != MediaTypeTV || s.Season == nil || *s.Season < 0 {
			return errors.New("season scope requires TV media and a non-negative season")
		}
	case ScopeEpisode:
		if mediaType != MediaTypeTV || s.Season == nil || s.Episode == nil || *s.Season < 0 || *s.Episode < 1 {
			return errors.New("episode scope requires TV media, a non-negative season, and a positive episode")
		}
	default:
		return fmt.Errorf("unsupported request scope %q", s.Kind)
	}
	return nil
}

type RequestStatus string

const (
	RequestStatusRequested        RequestStatus = "requested"
	RequestStatusSearching        RequestStatus = "searching"
	RequestStatusReleaseSelected  RequestStatus = "release_selected"
	RequestStatusAwaitingVPN      RequestStatus = "awaiting_vpn"
	RequestStatusFetchingMetadata RequestStatus = "fetching_metadata"
	RequestStatusDownloading      RequestStatus = "downloading"
	RequestStatusVerifying        RequestStatus = "verifying"
	RequestStatusImporting        RequestStatus = "importing"
	RequestStatusKodiScanning     RequestStatus = "kodi_scanning"
	RequestStatusSeeding          RequestStatus = "seeding"
	RequestStatusAvailable        RequestStatus = "available"
	RequestStatusFailed           RequestStatus = "failed"
	RequestStatusCancelled        RequestStatus = "cancelled"
)

func (status RequestStatus) IsTerminal() bool {
	return status == RequestStatusAvailable || status == RequestStatusFailed || status == RequestStatusCancelled
}

func (status RequestStatus) IsActive() bool {
	switch status {
	case RequestStatusRequested, RequestStatusSearching, RequestStatusReleaseSelected,
		RequestStatusAwaitingVPN, RequestStatusFetchingMetadata, RequestStatusDownloading,
		RequestStatusVerifying, RequestStatusImporting, RequestStatusKodiScanning, RequestStatusSeeding:
		return true
	default:
		return false
	}
}

func (status RequestStatus) CanTransitionTo(next RequestStatus) bool {
	if status == next {
		return true
	}
	allowed := map[RequestStatus]map[RequestStatus]bool{
		RequestStatusRequested: {
			RequestStatusSearching: true,
			RequestStatusCancelled: true,
			RequestStatusFailed:    true,
		},
		RequestStatusSearching: {
			RequestStatusReleaseSelected: true,
			RequestStatusCancelled:       true,
			RequestStatusFailed:          true,
		},
		RequestStatusReleaseSelected: {
			RequestStatusAwaitingVPN: true,
			RequestStatusCancelled:   true,
			RequestStatusFailed:      true,
		},
		RequestStatusAwaitingVPN: {
			RequestStatusFetchingMetadata: true,
			RequestStatusDownloading:      true,
			RequestStatusCancelled:        true,
			RequestStatusFailed:           true,
		},
		RequestStatusFetchingMetadata: {
			RequestStatusDownloading: true,
			RequestStatusAwaitingVPN: true,
			RequestStatusCancelled:   true,
			RequestStatusFailed:      true,
		},
		RequestStatusDownloading: {
			RequestStatusVerifying:   true,
			RequestStatusAwaitingVPN: true,
			RequestStatusCancelled:   true,
			RequestStatusFailed:      true,
		},
		RequestStatusVerifying: {
			RequestStatusImporting: true,
			RequestStatusCancelled: true,
			RequestStatusFailed:    true,
		},
		RequestStatusImporting: {
			RequestStatusKodiScanning: true,
			RequestStatusCancelled:    true,
			RequestStatusFailed:       true,
		},
		RequestStatusKodiScanning: {
			RequestStatusSeeding:   true,
			RequestStatusAvailable: true,
			RequestStatusFailed:    true,
		},
		RequestStatusSeeding: {
			RequestStatusAvailable: true,
			RequestStatusFailed:    true,
		},
	}
	return allowed[status][next]
}

type MediaRequest struct {
	ID                string        `json:"id"`
	Media             MediaRef      `json:"media"`
	Title             string        `json:"title"`
	Scope             RequestScope  `json:"scope"`
	QualityProfile    string        `json:"qualityProfile"`
	Status            RequestStatus `json:"status"`
	RequestedBy       string        `json:"requestedBy"`
	IdempotencyKey    string        `json:"idempotencyKey,omitempty"`
	CorrelationID     string        `json:"correlationId,omitempty"`
	SelectedReleaseID string        `json:"selectedReleaseId,omitempty"`
	Error             string        `json:"error,omitempty"`
	CreatedAt         time.Time     `json:"createdAt"`
	UpdatedAt         time.Time     `json:"updatedAt"`
}

type CreateRequestCommand struct {
	Media          MediaRef     `json:"media"`
	Title          string       `json:"title"`
	Scope          RequestScope `json:"scope"`
	QualityProfile string       `json:"qualityProfile"`
	RequestedBy    string       `json:"requestedBy"`
	IdempotencyKey string       `json:"-"`
	CorrelationID  string       `json:"-"`
}

func (c CreateRequestCommand) Validate() error {
	if err := c.Media.Validate(); err != nil {
		return err
	}
	if err := c.Scope.Validate(c.Media.Type); err != nil {
		return err
	}
	if strings.TrimSpace(c.Title) == "" {
		return errors.New("title is required")
	}
	if strings.TrimSpace(c.QualityProfile) == "" {
		return errors.New("quality profile is required")
	}
	if strings.TrimSpace(c.RequestedBy) == "" {
		return errors.New("requestedBy is required")
	}
	return nil
}

type CatalogResult struct {
	Media     MediaRef `json:"media"`
	Title     string   `json:"title"`
	Year      int      `json:"year,omitempty"`
	Overview  string   `json:"overview,omitempty"`
	PosterURL string   `json:"posterUrl,omitempty"`
	InLibrary bool     `json:"inLibrary"`
	RequestID string   `json:"requestId,omitempty"`
}

type CatalogSeason struct {
	Number       int    `json:"number"`
	Name         string `json:"name"`
	EpisodeCount int    `json:"episodeCount"`
	AirDate      string `json:"airDate,omitempty"`
	PosterURL    string `json:"posterUrl,omitempty"`
	InLibrary    bool   `json:"inLibrary"`
}

type CatalogDetails struct {
	Media          MediaRef        `json:"media"`
	Title          string          `json:"title"`
	Year           int             `json:"year,omitempty"`
	Overview       string          `json:"overview,omitempty"`
	PosterURL      string          `json:"posterUrl,omitempty"`
	BackdropURL    string          `json:"backdropUrl,omitempty"`
	InLibrary      bool            `json:"inLibrary"`
	Genres         []string        `json:"genres"`
	ReleaseDate    string          `json:"releaseDate,omitempty"`
	RuntimeMinutes int             `json:"runtimeMinutes,omitempty"`
	Seasons        []CatalogSeason `json:"seasons"`
}

type CatalogEpisode struct {
	Number    int    `json:"number"`
	Name      string `json:"name"`
	Overview  string `json:"overview,omitempty"`
	AirDate   string `json:"airDate,omitempty"`
	StillURL  string `json:"stillUrl,omitempty"`
	InLibrary bool   `json:"inLibrary"`
	RequestID string `json:"requestId,omitempty"`
}

type CatalogSeasonDetails struct {
	Media     MediaRef         `json:"media"`
	Number    int              `json:"number"`
	Name      string           `json:"name"`
	Overview  string           `json:"overview,omitempty"`
	PosterURL string           `json:"posterUrl,omitempty"`
	Episodes  []CatalogEpisode `json:"episodes"`
}

const IndexerTypeTorznab = "torznab"

// IndexerConfiguration is the redacted application representation of one
// release provider. APIKey is available to outbound adapters and persistence,
// but is deliberately excluded from every JSON response.
type IndexerConfiguration struct {
	ID        string    `json:"id"`
	Name      string    `json:"name"`
	Type      string    `json:"type"`
	BaseURL   string    `json:"baseUrl"`
	APIKey    string    `json:"-"`
	HasAPIKey bool      `json:"hasApiKey"`
	Enabled   bool      `json:"enabled"`
	CreatedAt time.Time `json:"createdAt"`
	UpdatedAt time.Time `json:"updatedAt"`
}

type SaveIndexerCommand struct {
	Name        string `json:"name"`
	Type        string `json:"type"`
	BaseURL     string `json:"baseUrl"`
	APIKey      string `json:"apiKey"`
	ClearAPIKey bool   `json:"clearApiKey"`
	Enabled     bool   `json:"enabled"`
}

func (command SaveIndexerCommand) Validate() error {
	if strings.TrimSpace(command.Name) == "" {
		return errors.New("indexer name is required")
	}
	if strings.TrimSpace(command.Type) != IndexerTypeTorznab {
		return fmt.Errorf("unsupported indexer type %q", command.Type)
	}
	if strings.TrimSpace(command.BaseURL) == "" {
		return errors.New("indexer baseUrl is required")
	}
	return nil
}

type IndexerHealth struct {
	ID        string    `json:"id"`
	Healthy   bool      `json:"healthy"`
	Error     string    `json:"error,omitempty"`
	CheckedAt time.Time `json:"checkedAt"`
}

type ReleaseSearchQuery struct {
	Request MediaRequest
	Year    int
}

type IndexerSearchStatus struct {
	IndexerID   string `json:"indexerId"`
	IndexerName string `json:"indexerName"`
	ResultCount int    `json:"resultCount"`
	Error       string `json:"error,omitempty"`
}

// ReleaseCandidate exposes the decision trace but never the provider's
// download URL. That URL remains server-side until an explicit candidate is
// selected by a later download command.
type ReleaseCandidate struct {
	ID          string           `json:"id"`
	SearchID    string           `json:"searchId"`
	RequestID   string           `json:"requestId"`
	IndexerID   string           `json:"indexerId"`
	IndexerName string           `json:"indexerName"`
	ProviderID  string           `json:"providerId,omitempty"`
	GUID        string           `json:"guid,omitempty"`
	Title       string           `json:"title"`
	InfoHash    string           `json:"infoHash,omitempty"`
	Size        int64            `json:"size"`
	Seeders     int              `json:"seeders"`
	Peers       int              `json:"peers"`
	PublishedAt time.Time        `json:"publishedAt,omitempty"`
	Parsed      releases.Release `json:"parsed"`
	Decision    scoring.Decision `json:"decision"`
	CreatedAt   time.Time        `json:"createdAt"`

	Link        string `json:"-"`
	DownloadURL string `json:"-"`
}

type ReleaseSearchResult struct {
	ID        string                `json:"id"`
	RequestID string                `json:"requestId"`
	Items     []ReleaseCandidate    `json:"items"`
	Indexers  []IndexerSearchStatus `json:"indexers"`
	CreatedAt time.Time             `json:"createdAt"`
}

type JobStatus string

const (
	JobStatusPending   JobStatus = "pending"
	JobStatusRunning   JobStatus = "running"
	JobStatusWaiting   JobStatus = "waiting"
	JobStatusSucceeded JobStatus = "succeeded"
	JobStatusFailed    JobStatus = "failed"
	JobStatusCancelled JobStatus = "cancelled"
)

const JobTypeAcquireRelease = "acquire_release"

// Job is a durable unit of background work. Payloads contain identifiers only;
// provider download URLs remain encrypted in the release candidate store.
type Job struct {
	ID             string          `json:"id"`
	Type           string          `json:"type"`
	AggregateID    string          `json:"aggregateId"`
	DedupKey       string          `json:"dedupKey"`
	Payload        json.RawMessage `json:"payload,omitempty"`
	Status         JobStatus       `json:"status"`
	Priority       int             `json:"priority"`
	Attempts       int             `json:"attempts"`
	MaxAttempts    int             `json:"maxAttempts"`
	AvailableAt    time.Time       `json:"availableAt"`
	LeaseOwner     string          `json:"leaseOwner,omitempty"`
	LeaseExpiresAt *time.Time      `json:"leaseExpiresAt,omitempty"`
	LastError      string          `json:"lastError,omitempty"`
	CreatedAt      time.Time       `json:"createdAt"`
	StartedAt      *time.Time      `json:"startedAt,omitempty"`
	FinishedAt     *time.Time      `json:"finishedAt,omitempty"`
	UpdatedAt      time.Time       `json:"updatedAt"`
}

type ReleaseSelection struct {
	Request   MediaRequest     `json:"request"`
	Candidate ReleaseCandidate `json:"candidate"`
	Job       Job              `json:"job"`
}

type DownloadState string

const (
	DownloadStateFetchingMetadata DownloadState = "fetching_metadata"
	DownloadStateDownloading      DownloadState = "downloading"
	DownloadStatePausedVPN        DownloadState = "paused_vpn"
	DownloadStateCompleted        DownloadState = "completed"
	DownloadStateSeedStopped      DownloadState = "seed_stopped"
	DownloadStateFailed           DownloadState = "failed"
	DownloadStateCancelled        DownloadState = "cancelled"
)

func (state DownloadState) IsResumable() bool {
	switch state {
	case DownloadStateFetchingMetadata, DownloadStateDownloading, DownloadStatePausedVPN, DownloadStateCompleted:
		return true
	default:
		return false
	}
}

// Download is the durable intent and latest observed state of one torrent.
// Provider URLs, metainfo, and host filesystem paths are intentionally not
// serialized into the API representation.
type Download struct {
	ID             string         `json:"id"`
	RequestID      string         `json:"requestId"`
	CandidateID    string         `json:"candidateId"`
	Engine         string         `json:"engine"`
	State          DownloadState  `json:"state"`
	InfoHash       string         `json:"infoHash,omitempty"`
	Name           string         `json:"name,omitempty"`
	TotalBytes     int64          `json:"totalBytes"`
	CompletedBytes int64          `json:"completedBytes"`
	Progress       float64        `json:"progress"`
	DownloadRate   int64          `json:"downloadRate"`
	UploadRate     int64          `json:"uploadRate"`
	Peers          int            `json:"peers"`
	Seeders        int            `json:"seeders"`
	Error          string         `json:"error,omitempty"`
	Files          []DownloadFile `json:"files"`
	AddedAt        time.Time      `json:"addedAt"`
	StartedAt      *time.Time     `json:"startedAt,omitempty"`
	CompletedAt    *time.Time     `json:"completedAt,omitempty"`
	UpdatedAt      time.Time      `json:"updatedAt"`

	DownloadPath string `json:"-"`
	Metainfo     []byte `json:"-"`
}

type DownloadFile struct {
	ID             string `json:"id"`
	DownloadID     string `json:"downloadId"`
	Path           string `json:"path"`
	Length         int64  `json:"length"`
	CompletedBytes int64  `json:"completedBytes"`
	Selected       bool   `json:"selected"`
}

type ImportState string

const (
	ImportStateVerifying ImportState = "verifying"
	ImportStateImporting ImportState = "importing"
	ImportStateCompleted ImportState = "completed"
	ImportStateFailed    ImportState = "failed"
	ImportStateCancelled ImportState = "cancelled"
)

func (state ImportState) IsResumable() bool {
	return state == ImportStateVerifying || state == ImportStateImporting
}

// MediaImport is a durable verification and library-link operation. Absolute
// host paths stay private; API clients only receive Kodi-relative paths.
type MediaImport struct {
	ID          string       `json:"id"`
	RequestID   string       `json:"requestId"`
	DownloadID  string       `json:"downloadId"`
	State       ImportState  `json:"state"`
	Mode        string       `json:"mode"`
	Error       string       `json:"error,omitempty"`
	Files       []ImportFile `json:"files"`
	CreatedAt   time.Time    `json:"createdAt"`
	CompletedAt *time.Time   `json:"completedAt,omitempty"`
	UpdatedAt   time.Time    `json:"updatedAt"`

	LibraryRoot string `json:"-"`
}

type ImportFile struct {
	ID             string `json:"id"`
	ImportID       string `json:"importId"`
	DownloadFileID string `json:"downloadFileId"`
	RelativePath   string `json:"relativePath"`
	Length         int64  `json:"length"`
	SHA256         string `json:"sha256"`
	Verified       bool   `json:"verified"`
	Linked         bool   `json:"linked"`
	TransferMode   string `json:"transferMode"`

	SourcePath      string `json:"-"`
	DestinationPath string `json:"-"`
}

type KodiScanState string

const (
	KodiScanStatePending     KodiScanState = "pending"
	KodiScanStateRunning     KodiScanState = "running"
	KodiScanStateReconciling KodiScanState = "reconciling"
	KodiScanStateCompleted   KodiScanState = "completed"
	KodiScanStateFailed      KodiScanState = "failed"
	KodiScanStateCancelled   KodiScanState = "cancelled"
)

type KodiScan struct {
	ID             string        `json:"id"`
	RequestID      string        `json:"requestId"`
	ImportID       string        `json:"importId"`
	State          KodiScanState `json:"state"`
	Attempts       int           `json:"attempts"`
	AvailableAt    time.Time     `json:"availableAt"`
	LastError      string        `json:"lastError,omitempty"`
	KodiItemType   string        `json:"kodiItemType,omitempty"`
	KodiItemID     int64         `json:"kodiItemId,omitempty"`
	CreatedAt      time.Time     `json:"createdAt"`
	ScanStartedAt  *time.Time    `json:"scanStartedAt,omitempty"`
	LeaseExpiresAt *time.Time    `json:"leaseExpiresAt,omitempty"`
	CompletedAt    *time.Time    `json:"completedAt,omitempty"`
	UpdatedAt      time.Time     `json:"updatedAt"`

	LeaseOwner string `json:"-"`
}

type KodiScanTask struct {
	Scan          KodiScan     `json:"scan"`
	Media         MediaRef     `json:"media"`
	Title         string       `json:"title"`
	Scope         RequestScope `json:"scope"`
	RelativePaths []string     `json:"relativePaths"`
}
