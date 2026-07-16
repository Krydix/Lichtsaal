package tmdb

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

const (
	defaultBaseURL  = "https://api.themoviedb.org/3"
	defaultImageURL = "https://image.tmdb.org/t/p/w500"
)

type Client struct {
	token    string
	language string
	baseURL  string
	imageURL string
	http     *http.Client
}

type Option func(*Client)

func WithBaseURL(value string) Option {
	return func(client *Client) { client.baseURL = strings.TrimRight(value, "/") }
}

func WithImageURL(value string) Option {
	return func(client *Client) { client.imageURL = strings.TrimRight(value, "/") }
}

func WithHTTPClient(value *http.Client) Option {
	return func(client *Client) { client.http = value }
}

func New(token, language string, options ...Option) *Client {
	client := &Client{
		token:    strings.TrimSpace(token),
		language: strings.TrimSpace(language),
		baseURL:  defaultBaseURL,
		imageURL: defaultImageURL,
		http:     &http.Client{Timeout: 15 * time.Second},
	}
	if client.language == "" {
		client.language = "en-US"
	}
	for _, option := range options {
		option(client)
	}
	return client
}

type searchResponse struct {
	Page         int            `json:"page"`
	TotalPages   int            `json:"total_pages"`
	SearchResult []searchResult `json:"results"`
}

type searchResult struct {
	ID           int64  `json:"id"`
	Title        string `json:"title"`
	Name         string `json:"name"`
	Overview     string `json:"overview"`
	PosterPath   string `json:"poster_path"`
	ReleaseDate  string `json:"release_date"`
	FirstAirDate string `json:"first_air_date"`
}

type detailsResponse struct {
	ID             int64            `json:"id"`
	Title          string           `json:"title"`
	Name           string           `json:"name"`
	Overview       string           `json:"overview"`
	PosterPath     string           `json:"poster_path"`
	BackdropPath   string           `json:"backdrop_path"`
	ReleaseDate    string           `json:"release_date"`
	FirstAirDate   string           `json:"first_air_date"`
	Runtime        int              `json:"runtime"`
	EpisodeRuntime []int            `json:"episode_run_time"`
	Genres         []genreResponse  `json:"genres"`
	Seasons        []seasonResponse `json:"seasons"`
}

type genreResponse struct {
	Name string `json:"name"`
}

type seasonResponse struct {
	AirDate      string `json:"air_date"`
	EpisodeCount int    `json:"episode_count"`
	Name         string `json:"name"`
	PosterPath   string `json:"poster_path"`
	SeasonNumber int    `json:"season_number"`
}

type seasonDetailsResponse struct {
	Name         string            `json:"name"`
	Overview     string            `json:"overview"`
	PosterPath   string            `json:"poster_path"`
	SeasonNumber int               `json:"season_number"`
	Episodes     []episodeResponse `json:"episodes"`
}

type episodeResponse struct {
	AirDate       string `json:"air_date"`
	EpisodeNumber int    `json:"episode_number"`
	Name          string `json:"name"`
	Overview      string `json:"overview"`
	StillPath     string `json:"still_path"`
}

func (client *Client) Search(ctx context.Context, query string, mediaType app.MediaType, limit int) ([]app.CatalogResult, error) {
	if client.token == "" {
		return nil, app.ErrNotConfigured
	}
	if mediaType != app.MediaTypeMovie && mediaType != app.MediaTypeTV {
		return nil, fmt.Errorf("unsupported media type %q", mediaType)
	}
	if limit < 1 {
		return []app.CatalogResult{}, nil
	}

	endpoint := "movie"
	if mediaType == app.MediaTypeTV {
		endpoint = "tv"
	}
	results := make([]app.CatalogResult, 0, limit)
	for page := 1; len(results) < limit; page++ {
		response, err := client.searchPage(ctx, endpoint, strings.TrimSpace(query), page)
		if err != nil {
			return nil, err
		}
		for _, item := range response.SearchResult {
			results = append(results, client.catalogResult(item, mediaType))
			if len(results) == limit {
				break
			}
		}
		if response.Page >= response.TotalPages || len(response.SearchResult) == 0 {
			break
		}
	}
	return results, nil
}

func (client *Client) Discover(ctx context.Context, mediaType app.MediaType, limit int) ([]app.CatalogResult, error) {
	if client.token == "" {
		return nil, app.ErrNotConfigured
	}
	endpoint, err := mediaEndpoint(mediaType)
	if err != nil {
		return nil, err
	}
	if limit < 1 {
		return []app.CatalogResult{}, nil
	}

	results := make([]app.CatalogResult, 0, limit)
	for page := 1; len(results) < limit; page++ {
		parameters := url.Values{}
		parameters.Set("include_adult", "false")
		parameters.Set("include_video", "false")
		parameters.Set("language", client.language)
		parameters.Set("page", strconv.Itoa(page))
		parameters.Set("sort_by", "popularity.desc")
		var payload searchResponse
		if err := client.getJSON(ctx, "/discover/"+endpoint, parameters, "discover TMDB", &payload); err != nil {
			return nil, err
		}
		for _, item := range payload.SearchResult {
			results = append(results, client.catalogResult(item, mediaType))
			if len(results) == limit {
				break
			}
		}
		if payload.Page >= payload.TotalPages || len(payload.SearchResult) == 0 {
			break
		}
	}
	return results, nil
}

func (client *Client) Details(ctx context.Context, mediaType app.MediaType, id string) (app.CatalogDetails, error) {
	if client.token == "" {
		return app.CatalogDetails{}, app.ErrNotConfigured
	}
	endpoint, err := mediaEndpoint(mediaType)
	if err != nil {
		return app.CatalogDetails{}, err
	}
	id, err = catalogID(id)
	if err != nil {
		return app.CatalogDetails{}, err
	}
	parameters := url.Values{"language": []string{client.language}}
	var payload detailsResponse
	if err := client.getJSON(ctx, "/"+endpoint+"/"+id, parameters, "get TMDB details", &payload); err != nil {
		return app.CatalogDetails{}, err
	}

	title, date, runtime := payload.Title, payload.ReleaseDate, payload.Runtime
	if mediaType == app.MediaTypeTV {
		title, date, runtime = payload.Name, payload.FirstAirDate, firstPositive(payload.EpisodeRuntime)
	}
	details := app.CatalogDetails{
		Media:          app.MediaRef{Source: "tmdb", Type: mediaType, ID: strconv.FormatInt(payload.ID, 10)},
		Title:          title,
		Year:           year(date),
		Overview:       payload.Overview,
		PosterURL:      client.image(payload.PosterPath),
		BackdropURL:    client.image(payload.BackdropPath),
		Genres:         make([]string, 0, len(payload.Genres)),
		ReleaseDate:    date,
		RuntimeMinutes: runtime,
		Seasons:        make([]app.CatalogSeason, 0, len(payload.Seasons)),
	}
	for _, genre := range payload.Genres {
		if name := strings.TrimSpace(genre.Name); name != "" {
			details.Genres = append(details.Genres, name)
		}
	}
	for _, season := range payload.Seasons {
		details.Seasons = append(details.Seasons, app.CatalogSeason{
			Number: season.SeasonNumber, Name: season.Name, EpisodeCount: season.EpisodeCount,
			AirDate: season.AirDate, PosterURL: client.image(season.PosterPath),
		})
	}
	return details, nil
}

func (client *Client) Season(ctx context.Context, id string, season int) (app.CatalogSeasonDetails, error) {
	if client.token == "" {
		return app.CatalogSeasonDetails{}, app.ErrNotConfigured
	}
	id, err := catalogID(id)
	if err != nil {
		return app.CatalogSeasonDetails{}, err
	}
	if season < 0 {
		return app.CatalogSeasonDetails{}, fmt.Errorf("season must be non-negative")
	}
	parameters := url.Values{"language": []string{client.language}}
	var payload seasonDetailsResponse
	path := "/tv/" + id + "/season/" + strconv.Itoa(season)
	if err := client.getJSON(ctx, path, parameters, "get TMDB season", &payload); err != nil {
		return app.CatalogSeasonDetails{}, err
	}
	details := app.CatalogSeasonDetails{
		Media:  app.MediaRef{Source: "tmdb", Type: app.MediaTypeTV, ID: id},
		Number: payload.SeasonNumber, Name: payload.Name, Overview: payload.Overview,
		PosterURL: client.image(payload.PosterPath), Episodes: make([]app.CatalogEpisode, 0, len(payload.Episodes)),
	}
	for _, episode := range payload.Episodes {
		details.Episodes = append(details.Episodes, app.CatalogEpisode{
			Number: episode.EpisodeNumber, Name: episode.Name, Overview: episode.Overview,
			AirDate: episode.AirDate, StillURL: client.image(episode.StillPath),
		})
	}
	return details, nil
}

func (client *Client) Validate(ctx context.Context) error {
	if client.token == "" {
		return app.ErrNotConfigured
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, client.baseURL+"/authentication", nil)
	if err != nil {
		return err
	}
	client.authorize(request)
	response, err := client.http.Do(request)
	if err != nil {
		return fmt.Errorf("validate TMDB token: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		return fmt.Errorf("TMDB rejected the API read access token (status %d)", response.StatusCode)
	}
	return nil
}

func (client *Client) searchPage(ctx context.Context, endpoint, query string, page int) (searchResponse, error) {
	parameters := url.Values{}
	parameters.Set("query", query)
	parameters.Set("include_adult", "false")
	parameters.Set("language", client.language)
	parameters.Set("page", strconv.Itoa(page))
	var payload searchResponse
	if err := client.getJSON(ctx, "/search/"+endpoint, parameters, "search TMDB", &payload); err != nil {
		return searchResponse{}, err
	}
	return payload, nil
}

func (client *Client) getJSON(ctx context.Context, path string, parameters url.Values, action string, destination any) error {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, client.baseURL+path+"?"+parameters.Encode(), nil)
	if err != nil {
		return err
	}
	client.authorize(request)
	response, err := client.http.Do(request)
	if err != nil {
		return fmt.Errorf("%s: %w", action, err)
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound {
		return app.ErrNotFound
	}
	if response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		body, _ := io.ReadAll(io.LimitReader(response.Body, 1024))
		return fmt.Errorf("%s: status %d: %s", action, response.StatusCode, strings.TrimSpace(string(body)))
	}
	if err := json.NewDecoder(response.Body).Decode(destination); err != nil {
		return fmt.Errorf("decode TMDB response: %w", err)
	}
	return nil
}

func (client *Client) authorize(request *http.Request) {
	request.Header.Set("Authorization", "Bearer "+client.token)
	request.Header.Set("Accept", "application/json")
	request.Header.Set("User-Agent", "KodiYT-Remote/1")
}

func (client *Client) catalogResult(item searchResult, mediaType app.MediaType) app.CatalogResult {
	title, date := item.Title, item.ReleaseDate
	if mediaType == app.MediaTypeTV {
		title, date = item.Name, item.FirstAirDate
	}
	return app.CatalogResult{
		Media:     app.MediaRef{Source: "tmdb", Type: mediaType, ID: strconv.FormatInt(item.ID, 10)},
		Title:     title,
		Year:      year(date),
		Overview:  item.Overview,
		PosterURL: client.image(item.PosterPath),
	}
}

func (client *Client) image(path string) string {
	if strings.TrimSpace(path) == "" {
		return ""
	}
	return client.imageURL + "/" + strings.TrimLeft(path, "/")
}

func mediaEndpoint(mediaType app.MediaType) (string, error) {
	switch mediaType {
	case app.MediaTypeMovie:
		return "movie", nil
	case app.MediaTypeTV:
		return "tv", nil
	default:
		return "", fmt.Errorf("unsupported media type %q", mediaType)
	}
}

func catalogID(id string) (string, error) {
	id = strings.TrimSpace(id)
	value, err := strconv.ParseInt(id, 10, 64)
	if err != nil || value < 1 {
		return "", fmt.Errorf("catalog id must be a positive integer")
	}
	return strconv.FormatInt(value, 10), nil
}

func firstPositive(values []int) int {
	for _, value := range values {
		if value > 0 {
			return value
		}
	}
	return 0
}

func year(date string) int {
	if len(date) < 4 {
		return 0
	}
	value, err := strconv.Atoi(date[:4])
	if err != nil {
		return 0
	}
	return value
}
