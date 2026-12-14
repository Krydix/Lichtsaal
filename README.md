# Lichtsaal

Lichtsaal is a home cinema app for Mac. Play films, series and YouTube on the big screen. Everyone in the room can scan a QR code, browse on their phone and add videos to a shared queue. Kodi is optional.

See the [design studies](design/README.md) for the projector sequence and the proposed interface.

## What it does

- YouTube Home, search, channels, recommendations and comments, with optional sign-in for your own recommendations and watch history
- A built-in player (libmpv) in its own window, with SponsorBlock skipping and a shared queue
- A film and TV library with artwork, seasons and resume positions
- Requests: look up a film or series, choose a release, and it is downloaded, checked and added to the library
- A built-in WireGuard VPN (NordVPN token or any WireGuard config). Searching sources and downloading stay blocked until the app has proven that traffic leaves through the VPN and not through your own address
- Kodi is optional: an existing Kodi on the network can be used as the player instead of the built-in one
- A phone remote: scan the QR code in the app window, then add the page to your home screen to use it like an app

## Install on Mac

Unzip `Lichtsaal-macOS.zip`, move `Lichtsaal.app` to Applications and open it. The app includes the player, phone remote, FFmpeg, ffprobe, yt-dlp, Python and Deno. Homebrew is only needed on the build Mac. Optional YouTube sign-in opens Chrome or Chromium on the Mac. Film and series lookups use a TMDB API token added in Settings.

## Build from source

Use a Mac with Xcode, a recent Rust toolchain (edition 2024), Node.js 22 and pnpm 10. Run `brew install mpv yt-dlp ffmpeg deno` before building.

```sh
pnpm install
make mac
open target/release/Lichtsaal.app
```

The Mac app starts the server and includes the phone remote. Quit any previous instance before opening the new build so port `8095` is free. `make mac` packages the installed media tools and their shared libraries, checks an offline video with a system-only search path, and creates the ad hoc signed test archive `target/release/Lichtsaal-macOS.zip`. The build targets the build Mac's architecture and depends on the macOS versions supported by those libraries. It is not notarized.

Update the Homebrew packages and rebuild to refresh the bundled tools. The app uses its private yt-dlp configuration and disables external plugins. Cargo runs and the standalone server use tools on `PATH`.

### On this Mac

The app always starts in the theatre. **Click the illuminated screen** or press **Return** to open the desktop library. Choose **TV mode** in the sidebar to return to the projector. A phone is optional.

- Choose **Open file…** (⌘O) to play a file directly. Open a movie or series to resume, start over or change watched status. Click a YouTube thumbnail to play, or choose **Details** for related videos and comments.
- Use ⌘1 through ⌘8 for the sidebar sections, ⌘F to search, ⌘R to refresh, and Escape to go back. Tab and Shift-Tab move between controls.
- Move the pointer during video to show controls. **Browse** keeps playback running, **Now playing** returns to the picture and **Stop** (S) ends playback. **Playback** opens audio, speed and subtitle controls.
- **Settings** (⌘,) gives anyone at the unlocked Mac administrator access. No pairing or code is required. Use ⌘S or **Save** for configuration forms. **Forget all remotes** revokes saved browser credentials. Restart to rotate the codes and close existing connections.

### Media folders

With **This Mac** selected as the player, open **Settings → Library** (⌘,). Use **Add folder…** under **Movies** or **TV Shows** to add as many separate folders as you need. For a network share, mount it in Finder first. Choose the folder containing the films or individual show directories. Use one directory per show, with episodes named like `Show S01E01.mkv`. A movie folder with multiple videos uses the largest non-sample video.

Lichtsaal reads these folders and shows the titles to all paired devices. **Remove** leaves files and watch history intact. Disconnected folders keep their last index and appear offline. Reconnect at the same path and choose **Scan library** to refresh immediately. Phone admins can check numbered source status and rescan in Settings. Only the Mac can view or change paths.

**Managed storage** is separate from those read-only sources. It holds downloads in `torrents/` and imported titles in `library/Movies` and `library/TV Shows`. Choose an empty folder on a filesystem that supports hard links. Changes apply on restart once the folder is online and downloads, imports and seeding have finished. Existing files stay where they are. Add the previous Movies and TV Shows folders as sources if you want to keep browsing them. An explicit `LICHTSAAL_MEDIA_ROOT` takes precedence. External Kodi continues to use its own sources.

### From a phone

Scan the QR code in the idle Mac window, or open the displayed address on port `8095` and enter the eight-digit pairing code. A paired browser can play media, manage the queue and make requests.

For administrator settings on a phone, press **P** while the Mac player is idle. Enter the ten-digit administrator code under **Settings** on the phone. Press **P** again to hide it. The headless server prints both codes in the terminal.

- Tap the active bottom tab again to cycle through its sections in the order shown at the top. On a library detail or channel page, the first tap returns to the list. Switching back to a tab restores your last section and scroll position.
- In **YouTube → Search**, type a query or paste a video link to preview it. Pasting never starts playback. Links to channels open the channel. The last five text searches stay in this browser. After two characters the server requests suggestions from Google without your YouTube account.
- Tap **+** to queue a video or choose **Play next** from its menu. A checkmark means it’s already queued. **Undo** removes the entry you just added. Drag the numbered handle to reorder, swipe left to remove, or use the arrow and remove buttons.
- The server remembers up to 500 unfinished YouTube videos across paired remotes. Playback resumes after 20 seconds watched unless you reached 95% or the last ten seconds. A timestamp in a pasted link takes priority, even in the queue. Tap **Start over** to go back to the beginning.
- In **Queue**, tap the current chapter between the timestamps to jump to another chapter. Timestamps in comments and replies also seek the video.
- In **Settings → Player**, choose the household audio language, subtitle mode and subtitle language. Changes apply when the next movie or episode starts. YouTube quality remains separate and defaults to 1080p.
- The built-in player starts with **Original** audio and **Automatic** English subtitles. Automatic prefers full subtitles when the audio is in another language and forced translations when the languages match. Always requests a full track when available. Off hides subtitles. Original uses catalog or track information when available and falls back to the file’s default or selected audio.
- On **Remote**, use the audio and subtitle menus for both the built-in player and Kodi. Only selectable tracks appear. An admin’s language and subtitle choices for an episode carry over to that series. A guest’s changes apply to the current video. Changing a household preference clears earlier series choices for that preference.
- With the built-in player, open an active subtitle track’s menu to change size or adjust timing in quarter-second steps. Tap the timing readout to reset it. These adjustments apply to the current video. Some image-based subtitles have a fixed size.
- In the library, a partly watched movie or episode offers **Resume** and **Start over**. When an episode ends naturally in the built-in player, the TV and phones offer **Play now** and **Cancel** for ten seconds if the next consecutive episode is available. Enter plays it and Escape cancels. Stop never starts the next episode.
- External Kodi keeps its own defaults until you save preferences or a series choice here. Kodi manages its own episode transitions and subtitle styling.
- The built-in library uses watch progress and file timestamps for Continue watching, Next episode and Recently added. Kodi shelves depend on the metadata Kodi returns.

### Watch together

The projector is the Mac home screen. A silent countdown plays once at startup, then the QR code appears. Pairing replaces it with “What should we watch?” and a live count of connected remotes. Everyone can browse privately.

To share, tap the screen icon on the phone and choose **Show on TV**. Sharing or starting a video from home brings the live picture onto the cinema screen in black and white. The camera moves through the theatre as color returns. The camera waits for the first video frame and keeps the progress bar hidden throughout the move. Reduce Motion skips the animation.

Stopping playback or ending a share pulls the camera back to the projector. If someone is still sharing when playback stops, their shared page stays on screen.

As you scroll through Library, Requests or YouTube, the Mac shows the focused title and nearby picks. Open a movie or series for the synopsis and episodes. The TV uses a native Rust layout. Settings, typed search text and private account controls stay on the phone.

- Any paired phone can choose **Take over TV**. Only the current presenter shares browsing. Everyone keeps playback controls.
- Choose **Stop sharing** to browse privately. Closing the page releases the screen. A disconnected or backgrounded phone times out after about 16 seconds.
- Choose **Show QR code to invite someone** in the same menu. The code hides after pairing or 60 seconds. You can also hide it manually.
- Video takes priority over browsing. An invitation appears in the corner during sharing or playback.

### Headless server

To run without a window, for example with Kodi as the player:

```sh
cargo run --release -p lichtsaal-server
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
pnpm typecheck
pnpm test
pnpm lint
pnpm format:check
pnpm build
```

The tests use local fixtures. Several Rust integration tests bind loopback sockets. Install FFmpeg to exercise decoded video frames. The frontend tests use an in-memory Vue renderer and mocked network responses.

## Settings

Everything works without configuration. These environment variables override the defaults:

| Variable                   | Default                                   | Purpose                                       |
| -------------------------- | ----------------------------------------- | --------------------------------------------- |
| `HOST`                     | `0.0.0.0`                                 | Address the remote is served on               |
| `PORT`                     | `8095`                                    | Port the remote is served on                  |
| `LICHTSAAL_DATA_DIR`       | `~/Library/Application Support/Lichtsaal` | Settings, database, sign-ins (kept private)   |
| `LICHTSAAL_MEDIA_ROOT`     | `~/Movies/Lichtsaal`                      | Downloads and the library, on one filesystem  |
| `LICHTSAAL_UI_DIR`         | `dist`                                    | Built remote page to serve                    |
| `LICHTSAAL_MEDIA_BASE_URL` | Local server URL                          | Media service health check                    |
| `MPV_LIB_DIR`              | Homebrew's library folder                 | Where `libmpv` is found at build time         |
| `YT_DLP_BIN`               | Bundled tool or `yt-dlp`                  | yt-dlp executable                             |
| `FFMPEG_BIN`               | Bundled tool or `ffmpeg`                  | FFmpeg executable for remuxing                |
| `LICHTSAAL_VIDEO_OUTPUT`   | Automatic                                 | Set to `image` to bypass macOS Metal surfaces |

On upgrade, Lichtsaal reuses existing settings, browser profiles and media folders in place when the corresponding new folder is absent. If both exist, Lichtsaal uses its own folder and leaves the other untouched. Explicit environment overrides take priority. Older `KODIYT_*` overrides still work when the corresponding `LICHTSAAL_*` value is unset. Paired browsers retain access until their credentials expire.

The Mac renders libmpv frames on a worker. For even frame sizes it tries a VideoToolbox transfer into pooled Metal-compatible surfaces. The image fallback works without that transfer. This still involves a software render and a copy.

Pairing codes change on each server start. Browser credentials last 90 days across restarts. An administrator can remove other devices under **Settings → Advanced**. Restart the app as well if a code was shared unintentionally. Previously opened live connections may continue to receive updates until disconnected.

The built-in server uses plain HTTP. Use a trusted network, keep the port off the public internet and set `HOST=127.0.0.1` for Mac-only access. Direct media stream URLs contain temporary access tokens and should stay private.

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
crates/server       Ties it together; the `lichtsaal-server` binary without a window
src/                The remote (Vue)
```

`make run` builds the remote and starts the app; `make check` runs every check above.

The two files in `docs/` are design notes from the earlier Go version and are kept for background only.

## License

This project is distributed under the GNU Affero General Public License v3.0. See [LICENSE](LICENSE).
