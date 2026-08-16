// Package torznab implements the Torznab release-search protocol.
package torznab

import (
	"bytes"
	"context"
	"encoding/base32"
	"encoding/hex"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/indexers"
)

const defaultMaxResponseBytes int64 = 8 << 20

var ErrInvalidResponse = errors.New("invalid Torznab response")

// Config contains all external dependencies and credentials used by Client.
type Config struct {
	Name             string
	BaseURL          string
	APIKey           string
	HTTPClient       *http.Client
	MaxResponseBytes int64
}

// Client searches one Torznab endpoint.
type Client struct {
	name             string
	baseURL          *url.URL
	apiKey           string
	httpClient       *http.Client
	maxResponseBytes int64
}

// HTTPStatusError reports a non-success response while limiting how much of
// an untrusted response body is retained.
type HTTPStatusError struct {
	StatusCode int
	Status     string
	Body       string
}

func (err *HTTPStatusError) Error() string {
	if err.Body == "" {
		return fmt.Sprintf("Torznab request failed: %s", err.Status)
	}
	return fmt.Sprintf("Torznab request failed: %s: %s", err.Status, err.Body)
}

// ProviderError is an error document returned by a Torznab endpoint.
type ProviderError struct {
	Code        string
	Description string
}

func (err *ProviderError) Error() string {
	if err.Code == "" {
		return "Torznab provider error: " + err.Description
	}
	return fmt.Sprintf("Torznab provider error %s: %s", err.Code, err.Description)
}

func New(config Config) (*Client, error) {
	parsed, err := url.Parse(strings.TrimSpace(config.BaseURL))
	if err != nil {
		return nil, fmt.Errorf("parse Torznab base URL: %w", err)
	}
	if !safeHTTPURL(parsed) || parsed.RawQuery != "" || parsed.Fragment != "" {
		return nil, errors.New("Torznab base URL must be an absolute HTTP(S) URL without credentials, query or fragment")
	}
	name := strings.TrimSpace(config.Name)
	if name == "" {
		name = parsed.Host
	}
	httpClient := config.HTTPClient
	if httpClient == nil {
		httpClient = &http.Client{Timeout: 30 * time.Second}
	}
	maxBytes := config.MaxResponseBytes
	if maxBytes == 0 {
		maxBytes = defaultMaxResponseBytes
	}
	if maxBytes < 1 {
		return nil, errors.New("Torznab maximum response size must be positive")
	}
	return &Client{
		name:             name,
		baseURL:          parsed,
		apiKey:           strings.TrimSpace(config.APIKey),
		httpClient:       httpClient,
		maxResponseBytes: maxBytes,
	}, nil
}

func (client *Client) Search(ctx context.Context, query indexers.Query) ([]indexers.Release, error) {
	if err := query.Validate(); err != nil {
		return nil, err
	}
	requestURL := *client.baseURL
	parameters := requestURL.Query()
	parameters.Set("t", searchType(query.MediaType))
	parameters.Set("extended", "1")
	if client.apiKey != "" {
		parameters.Set("apikey", client.apiKey)
	}
	if title := strings.TrimSpace(query.Title); title != "" {
		parameters.Set("q", title)
	}
	if query.Year > 0 {
		parameters.Set("year", strconv.Itoa(query.Year))
	}
	if query.Season != nil {
		parameters.Set("season", strconv.Itoa(*query.Season))
	}
	if query.Episode != nil {
		parameters.Set("ep", strconv.Itoa(*query.Episode))
	}
	if len(query.Categories) > 0 {
		categories := make([]string, 0, len(query.Categories))
		for _, category := range query.Categories {
			if category > 0 {
				categories = append(categories, strconv.Itoa(category))
			}
		}
		if len(categories) > 0 {
			parameters.Set("cat", strings.Join(categories, ","))
		}
	}
	if query.Limit > 0 {
		parameters.Set("limit", strconv.Itoa(query.Limit))
	}
	if query.Offset > 0 {
		parameters.Set("offset", strconv.Itoa(query.Offset))
	}
	for namespace, parameter := range map[string]string{
		"imdb": "imdbid", "tmdb": "tmdbid", "tvdb": "tvdbid", "tvmaze": "tvmazeid", "trakt": "traktid",
	} {
		if value := externalID(query.ExternalIDs, namespace); value != "" {
			parameters.Set(parameter, value)
		}
	}
	requestURL.RawQuery = parameters.Encode()

	request, err := http.NewRequestWithContext(ctx, http.MethodGet, requestURL.String(), nil)
	if err != nil {
		return nil, fmt.Errorf("create Torznab request: %w", err)
	}
	request.Header.Set("Accept", "application/rss+xml, application/xml, text/xml")
	request.Header.Set("User-Agent", "KodiYT-Remote/1")
	response, err := client.httpClient.Do(request)
	if err != nil {
		return nil, fmt.Errorf("search Torznab indexer %q: %w", client.name, err)
	}
	defer response.Body.Close()
	if response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		body, _ := io.ReadAll(io.LimitReader(response.Body, 1024))
		statusErr := &HTTPStatusError{
			StatusCode: response.StatusCode,
			Status:     response.Status,
			Body:       strings.TrimSpace(string(body)),
		}
		if unsupportedExternalID(statusErr, query.ExternalIDs) {
			fallback := query
			fallback.ExternalIDs = nil
			return client.Search(ctx, fallback)
		}
		return nil, statusErr
	}
	if strings.Contains(strings.ToLower(response.Header.Get("Content-Type")), "text/html") {
		return nil, fmt.Errorf("%w: unexpected HTML content type", ErrInvalidResponse)
	}
	body, err := readBounded(response.Body, client.maxResponseBytes)
	if err != nil {
		return nil, err
	}
	return client.parse(body)
}

func unsupportedExternalID(err *HTTPStatusError, externalIDs map[string]string) bool {
	if err == nil || len(externalIDs) == 0 || err.StatusCode != http.StatusBadRequest {
		return false
	}
	body := strings.ToLower(err.Body)
	if !strings.Contains(body, `code="203"`) && !strings.Contains(body, `code='203'`) {
		return false
	}
	for namespace, parameter := range map[string]string{
		"imdb": "imdbid", "tmdb": "tmdbid", "tvdb": "tvdbid", "tvmaze": "tvmazeid", "trakt": "traktid",
	} {
		if externalID(externalIDs, namespace) != "" && strings.Contains(body, parameter) {
			return true
		}
	}
	return false
}

// Test verifies credentials and protocol compatibility using the lightweight
// Torznab capabilities document instead of performing a real media search.
func (client *Client) Test(ctx context.Context) error {
	requestURL := *client.baseURL
	parameters := requestURL.Query()
	parameters.Set("t", "caps")
	if client.apiKey != "" {
		parameters.Set("apikey", client.apiKey)
	}
	requestURL.RawQuery = parameters.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, requestURL.String(), nil)
	if err != nil {
		return fmt.Errorf("create Torznab capabilities request: %w", err)
	}
	request.Header.Set("Accept", "application/xml, text/xml")
	request.Header.Set("User-Agent", "KodiYT-Remote/1")
	response, err := client.httpClient.Do(request)
	if err != nil {
		return fmt.Errorf("test Torznab indexer %q: %w", client.name, err)
	}
	defer response.Body.Close()
	if response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		body, _ := io.ReadAll(io.LimitReader(response.Body, 1024))
		return &HTTPStatusError{StatusCode: response.StatusCode, Status: response.Status, Body: strings.TrimSpace(string(body))}
	}
	body, err := readBounded(response.Body, client.maxResponseBytes)
	if err != nil {
		return err
	}
	trimmed := bytes.TrimSpace(body)
	lower := bytes.ToLower(trimmed)
	if len(trimmed) == 0 || bytes.Contains(lower, []byte("<!doctype")) || bytes.Contains(lower, []byte("<html")) {
		return fmt.Errorf("%w: invalid capabilities document", ErrInvalidResponse)
	}
	var document struct{ XMLName xml.Name }
	if err := xml.Unmarshal(trimmed, &document); err != nil {
		return fmt.Errorf("%w: decode capabilities XML: %v", ErrInvalidResponse, err)
	}
	if document.XMLName.Local == "error" {
		var providerError xmlError
		if err := xml.Unmarshal(trimmed, &providerError); err == nil {
			return &ProviderError{Code: providerError.Code, Description: providerError.Description}
		}
	}
	if document.XMLName.Local != "caps" {
		return fmt.Errorf("%w: expected caps root, got %q", ErrInvalidResponse, document.XMLName.Local)
	}
	return nil
}

func (client *Client) parse(body []byte) ([]indexers.Release, error) {
	trimmed := bytes.TrimSpace(body)
	if len(trimmed) == 0 {
		return nil, fmt.Errorf("%w: empty document", ErrInvalidResponse)
	}
	lower := bytes.ToLower(trimmed)
	if bytes.Contains(lower, []byte("<!doctype")) || bytes.Contains(lower, []byte("<html")) {
		return nil, fmt.Errorf("%w: HTML or DTD documents are not accepted", ErrInvalidResponse)
	}
	var providerError xmlError
	if err := xml.Unmarshal(trimmed, &providerError); err == nil && providerError.XMLName.Local == "error" {
		return nil, &ProviderError{Code: providerError.Code, Description: providerError.Description}
	}
	var feed rss
	if err := xml.Unmarshal(trimmed, &feed); err != nil {
		return nil, fmt.Errorf("%w: decode XML: %v", ErrInvalidResponse, err)
	}
	if feed.XMLName.Local != "rss" {
		return nil, fmt.Errorf("%w: expected rss root, got %q", ErrInvalidResponse, feed.XMLName.Local)
	}
	results := make([]indexers.Release, 0, len(feed.Channel.Items))
	for position, item := range feed.Channel.Items {
		release, err := client.release(item)
		if err != nil {
			return nil, fmt.Errorf("%w: item %d: %v", ErrInvalidResponse, position+1, err)
		}
		results = append(results, release)
	}
	return results, nil
}

func (client *Client) release(item xmlItem) (indexers.Release, error) {
	title := strings.TrimSpace(item.Title)
	if title == "" {
		return indexers.Release{}, errors.New("title is required")
	}
	attributes := make(map[string][]string)
	for _, attribute := range item.Attributes {
		name := strings.ToLower(strings.TrimSpace(attribute.Name))
		if name == "" {
			continue
		}
		attributes[name] = append(attributes[name], strings.TrimSpace(attribute.Value))
	}

	// Although Torznab commonly uses an HTTP(S) details URL here, some
	// indexers return the magnet URI directly in the link element.
	link, err := client.resolveURL(item.Link, true)
	if err != nil {
		return indexers.Release{}, fmt.Errorf("link: %w", err)
	}
	guid := strings.TrimSpace(item.GUID.Value)
	guidURL, err := client.resolveURL(guid, true)
	if err != nil && looksLikeURL(guid) {
		return indexers.Release{}, fmt.Errorf("guid: %w", err)
	}
	downloadURL := ""
	for _, enclosure := range item.Enclosures {
		resolved, resolveErr := client.resolveURL(enclosure.URL, true)
		if resolveErr != nil {
			return indexers.Release{}, fmt.Errorf("enclosure: %w", resolveErr)
		}
		if resolved != "" {
			downloadURL = resolved
			break
		}
	}
	if downloadURL == "" && strings.HasPrefix(strings.ToLower(guidURL), "magnet:") {
		downloadURL = guidURL
	}
	if downloadURL == "" {
		downloadURL = link
	}
	if downloadURL == "" && guidURL != "" {
		downloadURL = guidURL
	}

	infoHash := normalizeInfoHash(firstAttribute(attributes, "infohash"))
	if infoHash == "" {
		infoHash = infoHashFromMagnet(downloadURL)
	}
	if downloadURL == "" && infoHash != "" {
		downloadURL = "magnet:?xt=urn:btih:" + infoHash
	}
	if downloadURL == "" {
		return indexers.Release{}, errors.New("download URL or infohash is required")
	}

	size := parseInt64(strings.TrimSpace(item.Size))
	if size == 0 {
		size = parseInt64(firstAttribute(attributes, "size"))
	}
	seeders := parseInt(firstAttribute(attributes, "seeders"))
	peers := parseInt(firstAttribute(attributes, "peers"))
	if peers == 0 {
		peers = seeders + parseInt(firstAttribute(attributes, "leechers"))
	}
	publishedAt, err := parseTime(item.PubDate)
	if err != nil {
		return indexers.Release{}, err
	}
	categories := parseCategories(item.Categories, attributes["category"])
	id := guid
	if id == "" {
		id = infoHash
	}
	if id == "" {
		id = downloadURL
	}
	return indexers.Release{
		Indexer: client.name, ID: id, Title: title, GUID: guid, Link: link,
		DownloadURL: downloadURL, InfoHash: infoHash, Size: size, Seeders: seeders,
		Peers: peers, PublishedAt: publishedAt, Categories: categories, Attributes: attributes,
	}, nil
}

func (client *Client) resolveURL(raw string, allowMagnet bool) (string, error) {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return "", nil
	}
	parsed, err := url.Parse(raw)
	if err != nil {
		return "", errors.New("malformed URL")
	}
	if parsed.Scheme == "" {
		parsed = client.baseURL.ResolveReference(parsed)
	}
	if allowMagnet && strings.EqualFold(parsed.Scheme, "magnet") {
		if parsed.Opaque == "" && parsed.RawQuery == "" {
			return "", errors.New("empty magnet URI")
		}
		return parsed.String(), nil
	}
	if !safeHTTPURL(parsed) {
		return "", errors.New("only absolute HTTP(S) URLs without credentials are accepted")
	}
	return parsed.String(), nil
}

func safeHTTPURL(value *url.URL) bool {
	return value != nil && value.IsAbs() && value.Host != "" && value.User == nil &&
		(strings.EqualFold(value.Scheme, "http") || strings.EqualFold(value.Scheme, "https"))
}

func searchType(mediaType indexers.MediaType) string {
	if mediaType == indexers.MediaTypeTV {
		return "tvsearch"
	}
	return "movie"
}

func externalID(ids map[string]string, namespace string) string {
	for key, value := range ids {
		if strings.EqualFold(strings.TrimSpace(key), namespace) {
			return strings.TrimSpace(value)
		}
	}
	return ""
}

func readBounded(reader io.Reader, maximum int64) ([]byte, error) {
	body, err := io.ReadAll(io.LimitReader(reader, maximum+1))
	if err != nil {
		return nil, fmt.Errorf("read Torznab response: %w", err)
	}
	if int64(len(body)) > maximum {
		return nil, fmt.Errorf("%w: document exceeds %d bytes", ErrInvalidResponse, maximum)
	}
	return body, nil
}

func firstAttribute(attributes map[string][]string, name string) string {
	values := attributes[name]
	if len(values) == 0 {
		return ""
	}
	return values[0]
}

func normalizeInfoHash(value string) string {
	value = strings.TrimSpace(value)
	if len(value) == 40 || len(value) == 64 {
		if _, err := hex.DecodeString(value); err == nil {
			return strings.ToUpper(value)
		}
	}
	if len(value) == 32 {
		if _, err := base32.StdEncoding.WithPadding(base32.NoPadding).DecodeString(strings.ToUpper(value)); err == nil {
			return strings.ToUpper(value)
		}
	}
	return ""
}

func infoHashFromMagnet(value string) string {
	parsed, err := url.Parse(value)
	if err != nil || !strings.EqualFold(parsed.Scheme, "magnet") {
		return ""
	}
	for _, exactTopic := range parsed.Query()["xt"] {
		const prefix = "urn:btih:"
		if len(exactTopic) >= len(prefix) && strings.EqualFold(exactTopic[:len(prefix)], prefix) {
			return normalizeInfoHash(exactTopic[len(prefix):])
		}
	}
	return ""
}

func parseInt(value string) int {
	parsed, _ := strconv.Atoi(strings.TrimSpace(value))
	if parsed < 0 {
		return 0
	}
	return parsed
}

func parseInt64(value string) int64 {
	parsed, _ := strconv.ParseInt(strings.TrimSpace(value), 10, 64)
	if parsed < 0 {
		return 0
	}
	return parsed
}

func parseTime(value string) (time.Time, error) {
	value = strings.TrimSpace(value)
	if value == "" {
		return time.Time{}, nil
	}
	for _, layout := range []string{time.RFC1123Z, time.RFC1123, time.RFC822Z, time.RFC822, time.RFC3339} {
		if parsed, err := time.Parse(layout, value); err == nil {
			return parsed, nil
		}
	}
	return time.Time{}, fmt.Errorf("invalid publication date %q", value)
}

func parseCategories(itemValues, attributeValues []string) []int {
	seen := make(map[int]bool)
	result := make([]int, 0, len(itemValues)+len(attributeValues))
	for _, value := range append(itemValues, attributeValues...) {
		category := parseInt(value)
		if category > 0 && !seen[category] {
			seen[category] = true
			result = append(result, category)
		}
	}
	return result
}

func looksLikeURL(value string) bool {
	value = strings.TrimSpace(value)
	return strings.Contains(value, "://") || strings.HasPrefix(strings.ToLower(value), "magnet:")
}

type rss struct {
	XMLName xml.Name   `xml:"rss"`
	Channel xmlChannel `xml:"channel"`
}

type xmlChannel struct {
	Items []xmlItem `xml:"item"`
}

type xmlItem struct {
	Title      string         `xml:"title"`
	GUID       xmlGUID        `xml:"guid"`
	Link       string         `xml:"link"`
	PubDate    string         `xml:"pubDate"`
	Size       string         `xml:"size"`
	Categories []string       `xml:"category"`
	Enclosures []xmlEnclosure `xml:"enclosure"`
	Attributes []xmlAttribute `xml:"attr"`
}

type xmlGUID struct {
	Value string `xml:",chardata"`
}

type xmlEnclosure struct {
	URL string `xml:"url,attr"`
}

type xmlAttribute struct {
	Name  string `xml:"name,attr"`
	Value string `xml:"value,attr"`
}

type xmlError struct {
	XMLName     xml.Name
	Code        string `xml:"code,attr"`
	Description string `xml:"description,attr"`
}
