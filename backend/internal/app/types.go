package app

import (
	"errors"
	"fmt"
	"strings"
	"time"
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
		if mediaType != MediaTypeTV {
			return errors.New("show scope requires TV media")
		}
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
	RequestStatusRequested   RequestStatus = "requested"
	RequestStatusSearching   RequestStatus = "searching"
	RequestStatusDownloading RequestStatus = "downloading"
	RequestStatusImporting   RequestStatus = "importing"
	RequestStatusAvailable   RequestStatus = "available"
	RequestStatusFailed      RequestStatus = "failed"
	RequestStatusCancelled   RequestStatus = "cancelled"
)

func (status RequestStatus) IsTerminal() bool {
	return status == RequestStatusAvailable || status == RequestStatusFailed || status == RequestStatusCancelled
}

func (status RequestStatus) IsActive() bool {
	return status == RequestStatusRequested || status == RequestStatusSearching || status == RequestStatusDownloading || status == RequestStatusImporting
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
			RequestStatusDownloading: true,
			RequestStatusCancelled:   true,
			RequestStatusFailed:      true,
		},
		RequestStatusDownloading: {
			RequestStatusImporting: true,
			RequestStatusCancelled: true,
			RequestStatusFailed:    true,
		},
		RequestStatusImporting: {
			RequestStatusAvailable: true,
			RequestStatusFailed:    true,
		},
	}
	return allowed[status][next]
}

type MediaRequest struct {
	ID             string        `json:"id"`
	Media          MediaRef      `json:"media"`
	Title          string        `json:"title"`
	Scope          RequestScope  `json:"scope"`
	QualityProfile string        `json:"qualityProfile"`
	Status         RequestStatus `json:"status"`
	RequestedBy    string        `json:"requestedBy"`
	IdempotencyKey string        `json:"idempotencyKey,omitempty"`
	CorrelationID  string        `json:"correlationId,omitempty"`
	Error          string        `json:"error,omitempty"`
	CreatedAt      time.Time     `json:"createdAt"`
	UpdatedAt      time.Time     `json:"updatedAt"`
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
	Number   int    `json:"number"`
	Name     string `json:"name"`
	Overview string `json:"overview,omitempty"`
	AirDate  string `json:"airDate,omitempty"`
	StillURL string `json:"stillUrl,omitempty"`
}

type CatalogSeasonDetails struct {
	Media     MediaRef         `json:"media"`
	Number    int              `json:"number"`
	Name      string           `json:"name"`
	Overview  string           `json:"overview,omitempty"`
	PosterURL string           `json:"posterUrl,omitempty"`
	Episodes  []CatalogEpisode `json:"episodes"`
}
