# KodiYT media backend

This directory contains the Go application core for media discovery, requests, downloads, importing, and future MCP adapters. The existing Node server remains the public gateway while the migration is in progress.

Run locally:

```sh
cd backend
go run ./cmd/media-server
```

The server listens on `127.0.0.1:8096` by default and stores SQLite state below `.local-data/media`. Override these with `KODIYT_MEDIA_ADDRESS` and `KODIYT_MEDIA_DATA_DIR`.

Current endpoints:

- `GET /healthz`
- `GET /api/media/v1/catalog/search`
- `GET|PUT|DELETE /api/media/v1/settings/tmdb`
- `POST /api/media/v1/settings/tmdb/test`
- `POST /api/media/v1/requests`
- `GET /api/media/v1/requests`
- `GET /api/media/v1/requests/{id}`
- `GET /api/media/v1/events` (server-sent events with durable replay)

Configure a TMDB API read-access token from the application's Settings page to enable movie and TV catalog search. The backend validates it before storing it in SQLite, never returns it through the API, and marks all credential responses `Cache-Control: no-store`. `TMDB_API_TOKEN` remains available as a deployment-managed override; when present, UI replacement and removal are disabled. `TMDB_LANGUAGE` defaults to `en-US`.

Without a token, the catalog endpoint intentionally returns `503 not_configured` while request persistence and the other endpoints remain available.
