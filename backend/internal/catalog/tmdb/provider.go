package tmdb

import (
	"context"
	"strings"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

const tokenSetting = "catalog.tmdb.token"

type CredentialStore interface {
	Setting(context.Context, string) (string, error)
	SetSetting(context.Context, string, string) error
}

type ConfigurationStatus struct {
	Configured bool   `json:"configured"`
	Managed    bool   `json:"managed"`
	Source     string `json:"source"`
}

// Provider supports runtime configuration without exposing a stored token to
// API consumers. An environment token always wins and cannot be changed by UI.
type Provider struct {
	store       CredentialStore
	environment string
	language    string
	options     []Option
}

func NewProvider(store CredentialStore, environmentToken, language string, options ...Option) *Provider {
	return &Provider{
		store:       store,
		environment: strings.TrimSpace(environmentToken),
		language:    language,
		options:     options,
	}
}

func (provider *Provider) Search(ctx context.Context, query string, mediaType app.MediaType, limit int) ([]app.CatalogResult, error) {
	token, err := provider.token(ctx)
	if err != nil {
		return nil, err
	}
	return New(token, provider.language, provider.options...).Search(ctx, query, mediaType, limit)
}

func (provider *Provider) Discover(ctx context.Context, mediaType app.MediaType, limit int) ([]app.CatalogResult, error) {
	token, err := provider.token(ctx)
	if err != nil {
		return nil, err
	}
	return New(token, provider.language, provider.options...).Discover(ctx, mediaType, limit)
}

func (provider *Provider) Details(ctx context.Context, mediaType app.MediaType, id string) (app.CatalogDetails, error) {
	token, err := provider.token(ctx)
	if err != nil {
		return app.CatalogDetails{}, err
	}
	return New(token, provider.language, provider.options...).Details(ctx, mediaType, id)
}

func (provider *Provider) Season(ctx context.Context, id string, season int) (app.CatalogSeasonDetails, error) {
	token, err := provider.token(ctx)
	if err != nil {
		return app.CatalogSeasonDetails{}, err
	}
	return New(token, provider.language, provider.options...).Season(ctx, id, season)
}

func (provider *Provider) Status(ctx context.Context) (ConfigurationStatus, error) {
	if provider.environment != "" {
		return ConfigurationStatus{Configured: true, Managed: true, Source: "environment"}, nil
	}
	token, err := provider.storedToken(ctx)
	if err != nil {
		return ConfigurationStatus{}, err
	}
	status := ConfigurationStatus{Configured: token != "", Source: "none"}
	if status.Configured {
		status.Source = "settings"
	}
	return status, nil
}

func (provider *Provider) Configure(ctx context.Context, token string) (ConfigurationStatus, error) {
	if provider.environment != "" {
		return ConfigurationStatus{}, app.ErrConflict
	}
	token = strings.TrimSpace(token)
	if token == "" {
		return ConfigurationStatus{}, app.ErrNotConfigured
	}
	if err := New(token, provider.language, provider.options...).Validate(ctx); err != nil {
		return ConfigurationStatus{}, err
	}
	if err := provider.store.SetSetting(ctx, tokenSetting, token); err != nil {
		return ConfigurationStatus{}, err
	}
	return provider.Status(ctx)
}

func (provider *Provider) Validate(ctx context.Context) error {
	token, err := provider.token(ctx)
	if err != nil {
		return err
	}
	return New(token, provider.language, provider.options...).Validate(ctx)
}

func (provider *Provider) Remove(ctx context.Context) (ConfigurationStatus, error) {
	if provider.environment != "" {
		return ConfigurationStatus{}, app.ErrConflict
	}
	if err := provider.store.SetSetting(ctx, tokenSetting, ""); err != nil {
		return ConfigurationStatus{}, err
	}
	return provider.Status(ctx)
}

func (provider *Provider) token(ctx context.Context) (string, error) {
	if provider.environment != "" {
		return provider.environment, nil
	}
	token, err := provider.storedToken(ctx)
	if err != nil {
		return "", err
	}
	if token == "" {
		return "", app.ErrNotConfigured
	}
	return token, nil
}

func (provider *Provider) storedToken(ctx context.Context) (string, error) {
	if provider.store == nil {
		return "", nil
	}
	token, err := provider.store.Setting(ctx, tokenSetting)
	return strings.TrimSpace(token), err
}
