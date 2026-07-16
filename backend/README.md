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
- `POST /api/media/v1/requests`
- `GET /api/media/v1/requests`
- `GET /api/media/v1/requests/{id}`
- `GET /api/media/v1/events` (server-sent events with durable replay)

Set `TMDB_API_TOKEN` to a TMDB API read-access token to enable movie and TV catalog search. `TMDB_LANGUAGE` defaults to `en-US`. Without a token, the catalog endpoint intentionally returns `503 not_configured` while request persistence and the other endpoints remain available.
