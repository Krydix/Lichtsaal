# Reference implementation notes

This project uses the applications in `/Users/christiantrieb/coding/mediaApps` as behavioral references. The goal is to preserve proven product and workflow semantics while implementing the behavior independently in KodiYT-Remote's Go/Vue architecture.

## License boundary

Radarr, Sonarr, and Prowlarr are GPL-licensed in the local snapshots. Their source is therefore used to understand observable behavior and component boundaries, not copied into this repository. The implementation here uses different types, storage design, APIs, control flow, and tests. Any future direct code reuse must first pass an explicit license-compatibility review.

## Slice: release selection and durable acquisition jobs

The following local reference areas were inspected:

- Prowlarr `CommandQueueManager.cs` and `CommandExecutor.cs`: persisted command lifecycle, queued/running/completed states, deduplication, and startup recovery.
- Sonarr V5 `ReleaseController.cs`: manual acquisition resolves a server-known release result instead of trusting an arbitrary client download URL.
- Radarr `PendingReleaseService.cs`: pending work remains visible with a reason rather than disappearing behind a generic error.
- Radarr and Sonarr `DownloadService.cs`: download-client availability is an explicit gate and provider failures are observable.
- KodiYT-Remote `internal/vpn`: the existing fail-closed gate requires a healthy tunnel and verified firewall before network work may proceed.

KodiYT-Remote rebuilds those ideas as follows:

| Behavior                    | KodiYT-Remote implementation                                                                                                                                         |
| --------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Select only a known result  | `POST /requests/{id}/releases/{candidateId}/select` accepts an opaque persisted candidate ID. Download URLs remain encrypted and server-side.                        |
| Reject unsafe/manual input  | Selection has no request body and a rejected candidate cannot be selected. The candidate must belong to the request.                                                 |
| Deduplicate acquisition     | A unique job key combines request and candidate IDs. Repeating the same selection returns the existing job.                                                          |
| Persist lifecycle           | SQLite stores pending, running, waiting, succeeded, failed, and cancelled jobs with attempts, availability, errors, and timestamps.                                  |
| Recover interrupted work    | Workers claim jobs with expiring leases. A later worker recovers an expired running lease.                                                                           |
| Explain why work is pending | Request and job records expose `awaiting_vpn` and a concrete waiting reason.                                                                                         |
| Fail closed                 | The acquisition handler does not resolve or contact the provider while the VPN gate is closed. It persists a visible waiting reason and resumes when the gate opens. |
| Keep transitions auditable  | Release selection, request state changes, and job outcomes are written to the SQLite outbox and broadcast over the existing event stream.                            |

## Slice: Gluetun deployment gate and application settings

The local `mediaApps` references do not contain a Gluetun checkout. This slice therefore uses Gluetun's public control, health, and shared-network contracts as an external integration boundary and keeps the implementation native to KodiYT-Remote.

| Behavior                         | KodiYT-Remote implementation                                                                                                                    |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| Share the enforced network path  | The Compose override runs `media-backend` with `network_mode: service:gluetun`; only Gluetun receives `NET_ADMIN` and `/dev/net/tun`.           |
| Prove the safe deployment shape  | VPN enablement requires the deployment-only `KODIYT_VPN_SHARED_NAMESPACE=1` marker and loopback-only control and health URLs.                   |
| Keep the gate fail-closed        | The gate opens only while Gluetun reports `running`, its health endpoint succeeds, and the shared-namespace firewall boundary remains attested. |
| Protect control credentials      | API-key or basic credentials are encrypted in SQLite and represented only by `hasCredential` in API responses.                                  |
| Make recovery automatic          | A controller event closes the gate on degradation; a later gate-open event immediately wakes persisted acquisition jobs.                        |
| Separate user and operator scope | The UI owns connect/test/disable behavior. Provider secrets, firewall exceptions, capabilities, and namespace wiring stay deployment-owned.     |

## Slice: anacrolix torrent acquisition and progress

The following local reference areas were inspected:

- Sonarr `DownloadService.cs`: a grab hands the selected release to a download client and reports client/provider failures.
- Sonarr `TrackedDownloadService.cs`: long-running progress monitoring is separate from the short-lived grab command.
- Radarr `DownloadProcessingService.cs`: completion/import processing is a later workflow boundary rather than part of the initial add operation.
- The local `anacrolix/torrent` checkout and tagged v1.61 API: client lifecycle, magnet/metainfo attachment, file priorities, stats, and teardown.

KodiYT-Remote rebuilds those ideas as follows:

| Behavior                    | KodiYT-Remote implementation                                                                                                                                                                  |
| --------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Keep jobs short and durable | The acquisition job persists intent and attaches the torrent. A separate supervisor owns metadata wait, progress snapshots, restart restoration, and seeding.                                 |
| Enforce the VPN lifecycle   | No anacrolix client exists while the gate is closed. Every close transition cancels metadata HTTP and closes the complete client; reopening creates a new client and restores SQLite intents. |
| Protect provider secrets    | Candidate URLs and metainfo remain encrypted at rest. Tracker-bearing URLs are excluded from API/events/logging, redirects stay on-origin, and the library logger is discarded.               |
| Select safe payloads        | Traversal paths, absolute paths, backslashes, samples, trailers, extras, and non-video-only payloads are rejected. Movie/episode/season scope determines selected files.                      |
| Preserve resumability       | Torrent identity, metainfo, selected files, counters, state, and timestamps survive restart. Payloads remain under `/data/torrents/<infohash>`.                                               |
| Show live state             | Read-only download endpoints and Activity polling expose progress, rates, peers, seeders, errors, and VPN-paused state without exposing host paths or metainfo.                               |

## Slice: verified hardlink import and Kodi naming

The following local reference areas were inspected:

- Radarr `DownloadedMovieImportService.cs`: validate and decide before any import mutation; reject dangerous and non-media payloads.
- Radarr `MovieFileMovingService.cs` and `DiskTransferService.cs`: build library names separately, make collisions explicit, and attempt hardlink transfer without moving a seeding source.
- Sonarr `DownloadedEpisodesImportService.cs` and `EpisodeFileMovingService.cs`: map episode identities into show/season paths and treat multi-file episode imports as one planned operation.

KodiYT-Remote rebuilds those ideas as follows:

| Behavior                       | KodiYT-Remote implementation                                                                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Persist before filesystem work | SQLite stores the import state, private source/destination paths, checksum plan, and per-file link state before library publication.                                                                         |
| Verify selected payloads       | Only complete, selected, regular video files are accepted. Source containment is revalidated and SHA-256 is checked again immediately before linking.                                                        |
| Preserve the seed tree         | Payloads stay below `/data/torrents/<infohash>`; hidden staging and final library files are hardlinks. No source rename or delete occurs.                                                                    |
| Name for Kodi                  | Movies use `Movies/Title (Year) {tmdb=id}`; TV uses `TV Shows/Title (Year) {tmdb=id}/Season NN/SxxExx`. Cross-platform-invalid path characters are removed.                                                  |
| Fail visibly and safely        | Symlinks, traversal, incomplete files, duplicate episode identities, destination collisions, changed plans, and cross-filesystem `EXDEV` errors fail the request. Copy fallback is intentionally not silent. |
| Recover after restart          | Persisted `verifying`, `importing`, and just-completed imports are rediscovered. Existing same-inode targets are idempotent success; completed state reconciles the request.                                 |
| Keep paths private             | Import APIs and Activity show only Kodi-relative paths, transfer mode, sizes, and checksums; host source and destination paths are excluded.                                                                 |

The next workflow boundary is the Kodi JSON-RPC scan and availability reconciliation. Successful imports stop at `kodi_scanning`, while the anacrolix client retains the completed torrent for seeding.
