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
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, client.baseURL+"/search/"+endpoint+"?"+parameters.Encode(), nil)
	if err != nil {
		return searchResponse{}, err
	}
	client.authorize(request)

	response, err := client.http.Do(request)
	if err != nil {
		return searchResponse{}, fmt.Errorf("search TMDB: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		body, _ := io.ReadAll(io.LimitReader(response.Body, 1024))
		return searchResponse{}, fmt.Errorf("search TMDB: status %d: %s", response.StatusCode, strings.TrimSpace(string(body)))
	}
	var payload searchResponse
	if err := json.NewDecoder(response.Body).Decode(&payload); err != nil {
		return searchResponse{}, fmt.Errorf("decode TMDB response: %w", err)
	}
	return payload, nil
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
	posterURL := ""
	if item.PosterPath != "" {
		posterURL = client.imageURL + "/" + strings.TrimLeft(item.PosterPath, "/")
	}
	return app.CatalogResult{
		Media:     app.MediaRef{Source: "tmdb", Type: mediaType, ID: strconv.FormatInt(item.ID, 10)},
		Title:     title,
		Year:      year(date),
		Overview:  item.Overview,
		PosterURL: posterURL,
	}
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
