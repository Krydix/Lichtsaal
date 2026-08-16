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
- `GET /api/media/v1/catalog/discover?type=movie|tv&limit=24`
- `GET /api/media/v1/catalog/{type}/{id}`
- `GET /api/media/v1/catalog/tv/{id}/seasons/{number}`
- `GET|PUT|DELETE /api/media/v1/settings/tmdb`
- `POST /api/media/v1/settings/tmdb/test`
- `GET|PUT|DELETE /api/media/v1/settings/vpn`
- `POST /api/media/v1/settings/vpn/test`
- `GET|POST /api/media/v1/settings/indexers`
- `PUT|DELETE /api/media/v1/settings/indexers/{id}`
- `POST /api/media/v1/settings/indexers/{id}/test`
- `POST /api/media/v1/requests`
- `GET /api/media/v1/requests`
- `GET /api/media/v1/requests/{id}`
- `POST /api/media/v1/requests/{id}/releases/search`
- `GET /api/media/v1/requests/{id}/releases`
- `POST /api/media/v1/requests/{id}/releases/{candidateId}/select`
- `GET /api/media/v1/jobs?requestId={id}`
- `GET /api/media/v1/jobs/{id}`
- `GET /api/media/v1/downloads?requestId={id}`
- `GET /api/media/v1/downloads/{id}`
- `GET /api/media/v1/imports?requestId={id}`
- `GET /api/media/v1/imports/{id}`
- `GET /api/media/v1/kodi-scans?requestId={id}`
- `GET /api/media/v1/events` (server-sent events with durable replay)

Configure a TMDB API read-access token from the application's Settings page to enable movie and TV catalog search, discovery, title details, seasons, and episodes. The backend maps provider responses into the provider-neutral API contract; TMDB-specific JSON never reaches clients. Search and discovery results include an active `requestId` while the exact media item is anywhere in the nonterminal request pipeline, so clients can avoid duplicate requests. Exact retries for the same movie, season, or episode scope return the active request instead of inserting another one.

The backend validates the token before storing it in SQLite, never returns it through the API, and marks all credential responses `Cache-Control: no-store`. `TMDB_API_TOKEN` remains available as a deployment-managed override; when present, UI replacement and removal are disabled. `TMDB_LANGUAGE` defaults to `en-US`.

The container starts briefly as root only to repair ownership inside its dedicated `/data` volume after upgrades from older images. It then immediately executes the backend as UID/GID `1000:1000`; media-library ownership outside `/data` is never changed by the entrypoint.

Without a token, the catalog endpoint intentionally returns `503 not_configured` while request persistence and the other endpoints remain available.

Torznab-compatible indexers can be added from Settings. Configuration responses are redacted and provider API keys are never returned to clients or included in release-search events. SQLite stores encrypted values for TMDB tokens, indexer API keys, and credential-bearing release URLs. The 32-byte key is created beside the database as `media.db.key` with mode `0600`; back up that file together with the database because encrypted settings cannot be recovered without it. Existing plaintext settings are read for migration and encrypted on their next write.

The Compose appliance mounts Jackett's config volume read-only into the backend. A small Jackett image extension atomically sets `FlareSolverrUrl` in `ServerConfig.json` before Jackett starts, using `http://127.0.0.1:8191` in VPN mode. It also seeds the credential-free `1337x` and `therarbg` definitions when their configuration files are absent. It bootstraps the configuration once on a fresh volume and never overwrites an existing Jackett indexer or any other Jackett setting. The backend then discovers Jackett's generated API key and reconciles separate managed Torznab entries for `JACKETT_INDEXER_IDS`. Separate feeds let a fast source return results without waiting for a failing source inside Jackett's aggregate endpoint. The legacy managed aggregate entry is removed after the individual entries are ready. All three services share Gluetun's network namespace in VPN mode.

The Test action requests only the Torznab capabilities document. A manual release search queries all enabled indexers concurrently, parses release names, applies the request quality profile and identity rules, adds a bounded swarm-health score, and persists every accepted or rejected decision. Per-indexer failures are returned alongside successful results instead of hiding partial failures. Once an indexer has usable releases, the backend waits only `KODIYT_INDEXER_FAST_RESULT_GRACE` (400ms by default) for stragglers before returning those releases; `KODIYT_INDEXER_SEARCH_TIMEOUT` (12s by default) bounds searches where no indexer finds a release.

Manual search supports movie, season, and episode requests. Full-show creation is rejected until the TV automation planner exists. Candidates expose an opaque candidate ID rather than a provider download URL. Selecting an accepted candidate atomically moves the request to `release_selected` and creates one deduplicated, durable acquisition job. Job attempts, leases, waiting reasons, cancellation, and expired-worker recovery are persisted in SQLite and visible in Activity.

The optional `compose.vpn.yml` override runs the media backend in Gluetun's network namespace and sets the deployment-attested `KODIYT_VPN_SHARED_NAMESPACE=1` marker. VPN acquisition protection is mandatory and cannot be disabled through settings. Settings can store a loopback Gluetun control/health configuration, start the tunnel, test its public IP, and expose the live application gate. The API never returns the stored control credential and refuses to enable VPN control without the isolated topology. Provider credentials, Linux capabilities, tunnel devices, and firewall exceptions remain deployment-owned; see `docs/vpn-setup.md`.

The acquisition runner moves selected requests to `awaiting_vpn` while that gate is closed and wakes persisted acquisition jobs as soon as the gate opens. Once open, the torrent supervisor creates an `anacrolix/torrent` client inside Gluetun's shared network namespace, resolves the encrypted server-selected magnet or `.torrent` URL, and downloads only the selected video files below `KODIYT_TORRENT_DATA_DIR` (default: `<media-data>/torrents`). Metadata, selected files, progress, rates, peer counts, and restart intent are persisted in SQLite; provider URLs, metainfo, and host paths are not returned by the API.

Before attaching a release with a known size, acquisition requires enough filesystem capacity for the payload plus `KODIYT_MIN_FREE_BYTES` (5 GiB by default). Insufficient capacity fails visibly instead of overcommitting the media disk.

Any gate-close transition cancels metadata HTTP work and closes the complete anacrolix client before persisting `paused_vpn`. A later healthy transition creates a fresh client and restores resumable torrents from SQLite. The supervisor independently requires both the live health gate and the shared-network-namespace attestation before it can create or restore an anacrolix client. IPv6, WebTorrent, and automatic port forwarding are disabled in this runtime. These fail-closed checks complement the Gluetun firewall boundary.

Completed torrents continue uploading for `KODIYT_SEED_DURATION` (24 hours by default, `0s` for unlimited) and are then detached from the torrent runtime. The imported hardlinks remain available to Kodi.

Completed selected payloads are SHA-256 verified locally and imported below `KODIYT_LIBRARY_DATA_DIR` (default: `<media-data>/library`). The importer persists its plan before filesystem work, stages hardlinks in a hidden directory, rejects symlinks, traversal, incomplete files, duplicate episodes, destination collisions, and cross-filesystem layouts, then publishes Kodi-safe movie or TV names without moving the seed payload. Import APIs expose only Kodi-relative paths and checksums. A durable Kodi worker asks the Node gateway to trigger `VideoLibrary.Scan`, reconciles the imported paths through Kodi JSON-RPC, survives restarts through leased scan records, and marks the request `available` only when Kodi exposes the imported item.
