package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/catalog/tmdb"
)

type Server struct {
	service         *app.Service
	catalogSettings CatalogSettings
	mux             *http.ServeMux
}

type CatalogSettings interface {
	Status(context.Context) (tmdb.ConfigurationStatus, error)
	Configure(context.Context, string) (tmdb.ConfigurationStatus, error)
	Validate(context.Context) error
	Remove(context.Context) (tmdb.ConfigurationStatus, error)
}

func New(service *app.Service, settings ...CatalogSettings) *Server {
	server := &Server{service: service, mux: http.NewServeMux()}
	if len(settings) > 0 {
		server.catalogSettings = settings[0]
	}
	server.routes()
	return server
}

func (s *Server) Handler() http.Handler {
	return requestMetadata(recoverPanic(s.mux))
}

func (s *Server) routes() {
	s.mux.HandleFunc("GET /healthz", s.health)
	s.mux.HandleFunc("GET /api/media/v1/catalog/search", s.searchCatalog)
	s.mux.HandleFunc("GET /api/media/v1/catalog/discover", s.discoverCatalog)
	s.mux.HandleFunc("GET /api/media/v1/catalog/tv/{id}/seasons/{number}", s.catalogSeason)
	s.mux.HandleFunc("GET /api/media/v1/catalog/{type}/{id}", s.catalogDetails)
	s.mux.HandleFunc("GET /api/media/v1/settings/tmdb", s.tmdbStatus)
	s.mux.HandleFunc("PUT /api/media/v1/settings/tmdb", s.configureTMDB)
	s.mux.HandleFunc("POST /api/media/v1/settings/tmdb/test", s.testTMDB)
	s.mux.HandleFunc("DELETE /api/media/v1/settings/tmdb", s.removeTMDB)
	s.mux.HandleFunc("POST /api/media/v1/requests", s.createRequest)
	s.mux.HandleFunc("GET /api/media/v1/requests", s.listRequests)
	s.mux.HandleFunc("GET /api/media/v1/requests/{id}", s.getRequest)
	s.mux.HandleFunc("DELETE /api/media/v1/requests/{id}", s.cancelRequest)
	s.mux.HandleFunc("GET /api/media/v1/events", s.events)
}

func (s *Server) tmdbStatus(response http.ResponseWriter, request *http.Request) {
	response.Header().Set("Cache-Control", "no-store")
	if s.catalogSettings == nil {
		writeJSON(response, http.StatusOK, tmdb.ConfigurationStatus{Source: "none"})
		return
	}
	status, err := s.catalogSettings.Status(request.Context())
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, status)
}

func (s *Server) configureTMDB(response http.ResponseWriter, request *http.Request) {
	response.Header().Set("Cache-Control", "no-store")
	if s.catalogSettings == nil {
		writeError(response, app.ErrNotConfigured)
		return
	}
	var command struct {
		Token string `json:"token"`
	}
	if err := decodeJSON(request, &command); err != nil {
		writeError(response, err)
		return
	}
	status, err := s.catalogSettings.Configure(request.Context(), command.Token)
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, status)
}

func (s *Server) testTMDB(response http.ResponseWriter, request *http.Request) {
	response.Header().Set("Cache-Control", "no-store")
	if s.catalogSettings == nil {
		writeError(response, app.ErrNotConfigured)
		return
	}
	if err := s.catalogSettings.Validate(request.Context()); err != nil {
		writeError(response, err)
		return
	}
	status, err := s.catalogSettings.Status(request.Context())
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, status)
}

func (s *Server) removeTMDB(response http.ResponseWriter, request *http.Request) {
	response.Header().Set("Cache-Control", "no-store")
	if s.catalogSettings == nil {
		writeError(response, app.ErrNotConfigured)
		return
	}
	status, err := s.catalogSettings.Remove(request.Context())
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, status)
}

func (s *Server) health(response http.ResponseWriter, _ *http.Request) {
	writeJSON(response, http.StatusOK, map[string]any{
		"status":  "ok",
		"service": "kodiyt-media",
		"time":    time.Now().UTC(),
	})
}

func (s *Server) searchCatalog(response http.ResponseWriter, request *http.Request) {
	mediaType := app.MediaType(request.URL.Query().Get("type"))
	if mediaType == "" {
		mediaType = app.MediaTypeMovie
	}
	items, err := s.service.SearchCatalog(request.Context(), request.URL.Query().Get("q"), mediaType, parseLimit(request, 24))
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, map[string]any{"items": items})
}

func (s *Server) discoverCatalog(response http.ResponseWriter, request *http.Request) {
	mediaType, err := requiredMediaType(request.URL.Query().Get("type"))
	if err != nil {
		writeError(response, err)
		return
	}
	items, err := s.service.DiscoverCatalog(request.Context(), mediaType, parseLimit(request, 24))
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, map[string]any{"items": items})
}

func (s *Server) catalogDetails(response http.ResponseWriter, request *http.Request) {
	mediaType, err := requiredMediaType(request.PathValue("type"))
	if err != nil {
		writeError(response, err)
		return
	}
	id, err := positivePathInteger(request.PathValue("id"), "catalog id", false)
	if err != nil {
		writeError(response, err)
		return
	}
	details, err := s.service.CatalogDetails(request.Context(), mediaType, strconv.Itoa(id))
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, details)
}

func (s *Server) catalogSeason(response http.ResponseWriter, request *http.Request) {
	id, err := positivePathInteger(request.PathValue("id"), "catalog id", false)
	if err != nil {
		writeError(response, err)
		return
	}
	season, err := positivePathInteger(request.PathValue("number"), "season", true)
	if err != nil {
		writeError(response, err)
		return
	}
	details, err := s.service.CatalogSeason(request.Context(), strconv.Itoa(id), season)
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, details)
}

func (s *Server) createRequest(response http.ResponseWriter, request *http.Request) {
	var command app.CreateRequestCommand
	if err := decodeJSON(request, &command); err != nil {
		writeError(response, err)
		return
	}
	command.IdempotencyKey = request.Header.Get("Idempotency-Key")
	command.CorrelationID = correlationID(request.Context())
	created, err := s.service.CreateRequest(request.Context(), command)
	if err != nil {
		writeError(response, err)
		return
	}
	response.Header().Set("Location", "/api/media/v1/requests/"+created.ID)
	writeJSON(response, http.StatusCreated, created)
}

func (s *Server) getRequest(response http.ResponseWriter, request *http.Request) {
	mediaRequest, err := s.service.GetRequest(request.Context(), request.PathValue("id"))
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, mediaRequest)
}

func (s *Server) listRequests(response http.ResponseWriter, request *http.Request) {
	requests, err := s.service.ListRequests(request.Context(), parseLimit(request, 100))
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, map[string]any{"items": requests})
}

func (s *Server) cancelRequest(response http.ResponseWriter, request *http.Request) {
	actorID := strings.TrimSpace(request.Header.Get("X-Actor-ID"))
	if actorID == "" {
		actorID = "user:local"
	}
	cancelled, err := s.service.CancelRequest(
		request.Context(), request.PathValue("id"), actorID, correlationID(request.Context()),
	)
	if err != nil {
		writeError(response, err)
		return
	}
	writeJSON(response, http.StatusOK, cancelled)
}

func (s *Server) events(response http.ResponseWriter, request *http.Request) {
	flusher, ok := response.(http.Flusher)
	if !ok {
		writeJSON(response, http.StatusNotImplemented, map[string]string{"error": "streaming unsupported"})
		return
	}
	after := int64(0)
	if value := request.Header.Get("Last-Event-ID"); value != "" {
		after, _ = strconv.ParseInt(value, 10, 64)
	}
	if value := request.URL.Query().Get("after"); value != "" {
		after, _ = strconv.ParseInt(value, 10, 64)
	}

	response.Header().Set("Content-Type", "text/event-stream")
	response.Header().Set("Cache-Control", "no-cache")
	response.Header().Set("Connection", "keep-alive")
	response.WriteHeader(http.StatusOK)

	live, cancel := s.service.Bus().Subscribe(64)
	defer cancel()
	replay, err := s.service.ListEvents(request.Context(), after, 1000)
	if err != nil {
		return
	}
	for _, event := range replay {
		if err := writeSSE(response, event.Sequence, event.Type, event); err != nil {
			return
		}
		after = event.Sequence
	}
	flusher.Flush()

	keepalive := time.NewTicker(20 * time.Second)
	defer keepalive.Stop()
	for {
		select {
		case <-request.Context().Done():
			return
		case event, open := <-live:
			if !open {
				return
			}
			if event.Sequence <= after {
				continue
			}
			if err := writeSSE(response, event.Sequence, event.Type, event); err != nil {
				return
			}
			after = event.Sequence
			flusher.Flush()
		case <-keepalive.C:
			if _, err := io.WriteString(response, ": keepalive\n\n"); err != nil {
				return
			}
			flusher.Flush()
		}
	}
}

func writeSSE(response io.Writer, id int64, eventType string, payload any) error {
	data, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	_, err = fmt.Fprintf(response, "id: %d\nevent: %s\ndata: %s\n\n", id, eventType, data)
	return err
}

func decodeJSON(request *http.Request, destination any) error {
	decoder := json.NewDecoder(io.LimitReader(request.Body, 1<<20))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(destination); err != nil {
		return fmt.Errorf("invalid JSON: %w", err)
	}
	if err := decoder.Decode(&struct{}{}); !errors.Is(err, io.EOF) {
		return errors.New("request body must contain one JSON value")
	}
	return nil
}

func writeJSON(response http.ResponseWriter, status int, value any) {
	response.Header().Set("Content-Type", "application/json")
	response.Header().Set("X-Content-Type-Options", "nosniff")
	response.WriteHeader(status)
	_ = json.NewEncoder(response).Encode(value)
}

func writeError(response http.ResponseWriter, err error) {
	status := http.StatusBadRequest
	code := "invalid_request"
	switch {
	case errors.Is(err, app.ErrNotFound):
		status, code = http.StatusNotFound, "not_found"
	case errors.Is(err, app.ErrNotConfigured):
		status, code = http.StatusServiceUnavailable, "not_configured"
	case errors.Is(err, app.ErrConflict):
		status, code = http.StatusConflict, "conflict"
	}
	writeJSON(response, status, map[string]any{"error": map[string]string{"code": code, "message": err.Error()}})
}

func parseLimit(request *http.Request, fallback int) int {
	value, err := strconv.Atoi(request.URL.Query().Get("limit"))
	if err != nil || value < 1 {
		return fallback
	}
	return value
}

func requiredMediaType(value string) (app.MediaType, error) {
	mediaType := app.MediaType(strings.TrimSpace(value))
	if mediaType != app.MediaTypeMovie && mediaType != app.MediaTypeTV {
		return "", fmt.Errorf("type must be movie or tv")
	}
	return mediaType, nil
}

func positivePathInteger(value, name string, allowZero bool) (int, error) {
	parsed, err := strconv.Atoi(strings.TrimSpace(value))
	if err != nil || parsed < 0 || (!allowZero && parsed == 0) {
		if allowZero {
			return 0, fmt.Errorf("%s must be a non-negative integer", name)
		}
		return 0, fmt.Errorf("%s must be a positive integer", name)
	}
	return parsed, nil
}

type contextKey string

const correlationIDKey contextKey = "correlation-id"

func requestMetadata(next http.Handler) http.Handler {
	return http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		id := strings.TrimSpace(request.Header.Get("X-Correlation-ID"))
		if id == "" {
			id = strconv.FormatInt(time.Now().UnixNano(), 36)
		}
		response.Header().Set("X-Correlation-ID", id)
		next.ServeHTTP(response, request.WithContext(context.WithValue(request.Context(), correlationIDKey, id)))
	})
}

func correlationID(ctx context.Context) string {
	value, _ := ctx.Value(correlationIDKey).(string)
	return value
}

func recoverPanic(next http.Handler) http.Handler {
	return http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		defer func() {
			if recovered := recover(); recovered != nil {
				writeJSON(response, http.StatusInternalServerError, map[string]any{
					"error": map[string]string{"code": "internal_error", "message": "internal server error"},
				})
			}
		}()
		next.ServeHTTP(response, request)
	})
}
