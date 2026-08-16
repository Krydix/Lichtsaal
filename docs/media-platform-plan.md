# Integrated media platform plan

## Product boundary

KodiYT-Remote becomes one application with three peer experiences: YouTube, the existing Kodi library, and media requests. The Go backend is a modular monolith so the browser, future MCP server, schedulers, and tests all call the same application services instead of reimplementing policy.

The first supported acquisition engine is BitTorrent through `anacrolix/torrent`. Indexers, scoring, naming, importing, VPN control, and retention stay behind ports so they can be tested independently and replaced without changing request semantics.

The application manages media the user is authorized to access. Reference projects are used to study behavior and boundaries; code should only be reused where its license is explicitly compatible with this repository.

## Reference map

| Capability                   | Primary behavior references                  | Principle to adopt                                                                                    |
| ---------------------------- | -------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Request UX                   | Seerr, KodiYT-Remote                         | Movie/show separation, clear availability and request state, one-click defaults with optional control |
| Monitoring and lifecycle     | Sonarr, Radarr, Lidarr, Readarr              | Explicit state machines, durable commands, retries, history, profiles, predictable naming             |
| Indexer integration          | Prowlarr, Jackett                            | Torznab-style normalized results and per-indexer health/backoff                                       |
| Release parsing and choice   | Sonarr, Radarr, guessit, FlexGet             | Parse first, score deterministically, keep a human-readable decision trace                            |
| Torrent runtime              | anacrolix/torrent, qBittorrent, Transmission | Persist torrent identity, separate protocol engine from policy, expose progress and pause/resume      |
| Automation and announce flow | autobrr, cross-seed                          | Event-driven jobs and idempotent follow-up actions                                                    |
| Import and post-processing   | Sonarr, Radarr, Unpackerr                    | Import only verified complete payloads; preserve a stable seed path                                   |
| Retention and repair         | Maintainerr, Cleanuparr, Tdarr, Unmanic      | Policies are dry-run capable, explainable, and isolated from acquisition                              |
| Library and playback         | Kodi, Jellyfin, Tautulli, Jellystat          | Stable media identity, scan/playback adapters, observable library state                               |
| Configuration                | Recyclarr                                    | Versioned profiles with explicit defaults and validation                                              |

## Runtime shape

```mermaid
flowchart LR
    UI["Vue: YouTube / Kodi / Requests"] --> Gateway["Node gateway during migration"]
    MCP["MCP adapter"] --> App["Go application services"]
    Gateway --> App
    App --> Catalog["TMDB catalog"]
    App --> Requests["Request workflow + SQLite outbox"]
    Requests --> Search["Indexer search"]
    Search --> Score["Release parser + scorer"]
    Score --> Torrent["anacrolix/torrent adapter"]
    Torrent --> Import["Verify + import + Kodi naming"]
    Import --> Kodi["Kodi scan/play adapter"]
    VPN["VPN supervisor + firewall kill switch"] -. gates .-> Catalog
    VPN -. gates .-> Search
    VPN -. gates .-> Torrent
```

The Node gateway is temporary. During migration it proxies `/api/media/*` to Go and keeps the current frontend origin stable. When Kodi and YouTube services move to Go, the public routes and frontend client remain unchanged.

## Files and seeding

The torrent engine downloads into an immutable seed root, for example:

```text
/data/torrents/<info-hash>/<torrent payload>
```

The importer produces Kodi paths separately:

```text
/media/Movies/Movie Title (2024)/Movie Title (2024) - 1080p.mkv
/media/TV/Show Title (2024)/Season 01/Show Title (2024) - S01E02 - Episode Title.mkv
```

On the same filesystem it should hardlink the completed payload into the Kodi tree. This keeps the torrent's original path and bytes intact for seeding while allowing Kodi-compatible names at effectively no extra disk cost. If hardlinks are unavailable, policy chooses reflink, copy, or a clearly reported failure; it must never silently move an active seed. Multi-file payload selection and rename planning happen before the download is accepted.

## VPN invariant

The safety rule is fail-closed: internet acquisition may run only when both the tunnel is healthy and the OS firewall kill switch is active. A green tunnel indicator alone is not sufficient. On any health loss the controller closes the application network gate immediately, pauses/stops torrent activity, and leaves firewall rules blocking non-tunnel internet traffic.

LAN routes to Kodi are explicit exceptions, as are the minimum endpoint routes required to establish the VPN. DNS must use the tunnel or be blocked. IPv6 receives equivalent rules or is disabled for the managed scope.

Initial provider support is OpenVPN configuration plus NordVPN service credentials; normal Nord Account login credentials are not accepted for third-party OpenVPN clients. WireGuard is a separate provider adapter because NordLynx provisioning is not the same thing as accepting an arbitrary WireGuard profile.

Platform enforcement is deliberately split:

- Linux/container deployment: a dedicated network namespace with firewall rules is the strongest first target.
- macOS: a privileged helper or Network Extension is required for a true device/process kill switch; an ordinary Go library cannot safely promise this.
- Windows: use a service/helper with Windows Filtering Platform rather than relying only on socket callbacks.

Secrets belong in the OS keychain or injected secret files, never SQLite events, logs, API responses, or repository configuration.

## MCP-ready application contract

MCP is an adapter, not a second backend. Each operation accepts actor, correlation, and idempotency metadata and emits the same durable events as the frontend path. The first tool surface should be small:

- `search_media`
- `get_media`
- `request_media`
- `get_request`
- `list_requests`
- `cancel_request`
- `search_library`
- `play_media`
- `control_playback`

Search results return stable source/type/id references, not only titles. Mutating calls return the new state and event/correlation identifiers. Policy decides whether an agent may request automatically, must ask for confirmation, or is blocked by profile, storage, or VPN state.

## Delivery waves and merge boundaries

### Wave 1: foundation

- Go application types, request persistence, SQLite outbox, event stream, and HTTP contract.
- Node gateway proxy and Docker service.
- TMDB search adapter.
- Request tab shell in Vue.
- VPN safety interfaces/state controller.
- Release-name parser and explainable scorer.

These streams are intentionally separated into additive packages or frontend-only changes. They can be developed in independent worktrees and merged into `integration/media-platform` after their own tests pass.

### Wave 2: useful request path

- Request details and TMDB season/episode metadata.
- Torznab indexer adapter with a fake indexer fixture.
- Search job runner, retry/backoff, release decision history.
- `anacrolix/torrent` adapter gated by VPN state.
- Progress/status events and frontend request detail view.

The vertical acceptance test is: search a fixture title, request it, select a deterministic fixture release, observe download progress, and cancel safely. No public swarm is required in automated tests.

Implemented slice: the tagged `anacrolix/torrent` v1.61 adapter, encrypted restart intent, safe wanted-file selection, complete-client VPN teardown/restoration, read-only download progress API, Activity polling, and fake-runtime fail-closed tests are now in place. The remaining Wave 2 acceptance work is a local peer-to-peer torrent fixture that exercises real payload bytes without a public swarm.

### Wave 3: import and Kodi availability

- Completed payload verification and video-file selection.
- Kodi naming planner, collision policy, hardlink/reflink/copy importer.
- Kodi library scan trigger and availability reconciliation.
- Seeding retention and disk-space policy.

Implemented slice: completed selected files are containment-checked and SHA-256 verified, a durable Kodi naming plan is stored, and payloads are staged and published through collision-safe hardlinks. Movie, episode, and season-pack naming, restart reconciliation, cancellation, host-path redaction, cross-filesystem failure, and inode-sharing fixtures are covered. A leased Kodi worker now triggers `VideoLibrary.Scan`, reconciles imported paths through the existing credential-owning Node gateway, and advances confirmed items to `available`. Reflink/copy fallback, seeding retention, and disk-space policy remain.

The acceptance test uses a local torrent fixture and temporary filesystem, verifies seed-path stability and inode sharing where supported, then confirms the request becomes `available` only after import succeeds.

### Wave 4: VPN enforcement and packaging

- OpenVPN process/tunnel adapter and credential handling.
- Linux namespace/firewall implementation first, with drop/reconnect tests.
- macOS and Windows privileged-helper designs and installers.
- DNS/IPv6 leak tests and a visible fail-closed status in the UI.

The release gate intentionally cuts the tunnel under load and proves there is no non-tunnel torrent or metadata traffic.

### Wave 5: MCP and backend migration

- MCP Streamable HTTP and local stdio adapters over the application service.
- Agent authorization and confirmation policies.
- Move Kodi and YouTube backend routes from Node to Go behind unchanged frontend APIs.
- Remove the Node gateway after parity tests pass.

## Worktree discipline

Use one branch per bounded capability, based on the current integration head. A branch owns either one Go package/adapter or one frontend surface; it does not edit shared wiring until merge time. Every branch includes its contract tests and a short handoff note. The integration branch owns dependency changes, composition roots, migrations, API schema, Docker wiring, and cross-stream acceptance tests.

Recommended recurring branches:

```text
feat/request-ui
feat/indexer-torznab
feat/release-selection
feat/torrent-engine
feat/import-kodi
feat/vpn-linux
feat/mcp-adapter
```

Merge order follows dependencies: contracts and domain types, pure policy packages, infrastructure adapters, composition/wiring, then the vertical acceptance test. This keeps parallel agents from resolving the same conflicts differently.
