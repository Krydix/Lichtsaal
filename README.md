# KodiYT-Remote

KodiYT-Remote is a media app for the Mac with a remote for your phone. One native app plays YouTube and your own film and TV library on the big screen; any browser on your network is the remote for it. It can also find, download and file new films and series, and it only ever does that through a VPN it has checked itself.

## What it does

- YouTube Home, search, channels, recommendations and comments, with optional sign-in for your own recommendations and watch history
- A built-in player (libmpv) in its own window, with SponsorBlock skipping and a shared queue
- A film and TV library with artwork, seasons and resume positions
- Requests: look up a film or series, choose a release, and it is downloaded, checked and added to the library
- A built-in WireGuard VPN (NordVPN token or any WireGuard config). Searching sources and downloading stay blocked until the app has proven that traffic leaves through the VPN and not through your own address
- Kodi is optional: an existing Kodi on the network can be used as the player instead of the built-in one
- A phone remote: scan the QR code in the app window, then add the page to your home screen to use it like an app

## Requirements

- macOS with a recent Rust toolchain (edition 2024)
- `mpv` (for `libmpv`): `brew install mpv`
- `yt-dlp` on `PATH`: `brew install yt-dlp`
- Node.js 22 and pnpm 10, only to build the remote's web page
- A TMDB API token for film and series lookups (added in Settings)

## Run it

```sh
pnpm install
pnpm build
cargo run --release -p app
```

The app window shows a QR code and the address of the remote (port `8095`). Open it on a phone or in any browser on the same network.

To run without a window, for example with Kodi as the player:

```sh
cargo run --release -p kodiyt
```

## Working on it

```sh
cargo run -p app
pnpm dev
```

`pnpm dev` serves the remote on <http://localhost:4174> with live reload and passes API calls on to the app on port `8095`.

Checks:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
pnpm lint
pnpm format:check
pnpm build
```

The tests use local fixtures only. They never contact trackers, indexers or peers.

## Settings

Everything works without configuration. These environment variables override the defaults:

| Variable            | Default                                       | Purpose                                      |
| ------------------- | --------------------------------------------- | -------------------------------------------- |
| `HOST`              | `0.0.0.0`                                     | Address the remote is served on              |
| `PORT`              | `8095`                                        | Port the remote is served on                 |
| `KODIYT_DATA_DIR`   | `~/Library/Application Support/KodiYT-Remote` | Settings, database, sign-ins (kept private)  |
| `KODIYT_MEDIA_ROOT` | `~/Movies/KodiYT`                             | Downloads and the library, on one filesystem |
| `KODIYT_UI_DIR`     | `dist`                                        | Built remote page to serve                   |
| `MPV_LIB_DIR`       | Homebrew's library folder                     | Where `libmpv` is found at build time        |
| `YT_DLP_BIN`        | `yt-dlp`                                      | yt-dlp executable                            |

The remote has no sign-in of its own: anyone on your network who can reach the port can control playback and change settings. Set `HOST=127.0.0.1` to keep it to this Mac, and do not expose the port to the internet.

## Repository layout

```text
crates/app          The Mac app: window, player view, QR code
crates/player       Built-in player on libmpv
crates/gateway      Remote API, playback, queue, Kodi and library access
crates/ytsession    YouTube sign-in, pages and watch history
crates/media        Requests, release choice, downloads, importing
crates/releasekit   Release name parsing, scoring and source lookups
crates/torrent      Download engine
crates/tunnel       WireGuard tunnel
crates/vpnnet       Networking that can only go through the tunnel
crates/server       Ties it together; the `kodiyt` binary without a window
src/                The remote (Vue)
```

`make run` builds the remote and starts the app; `make check` runs every check above.

The two files in `docs/` are design notes from the earlier Go version and are kept for background only.

## License

This project is distributed under the GNU Affero General Public License v3.0. See [LICENSE](LICENSE).
