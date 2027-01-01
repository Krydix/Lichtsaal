# Lichtsaal

Lichtsaal is a home cinema app for the desktop. macOS is the primary build. Windows and Linux builds are experimental. Play films, series and YouTube on the big screen. Everyone in the room can scan a QR code, browse on their phone and add videos to a shared queue. Kodi is optional.

See the [design studies](design/README.md) for the projector sequence and the proposed interface.

## What it does

- YouTube Home, search, channels, recommendations and comments, with optional sign-in for your own recommendations and watch history
- A built-in player (libmpv) in its own window, with SponsorBlock skipping and a shared queue
- A film and TV library with artwork, seasons and resume positions
- Requests: look up a film or series, choose a release, and it is downloaded, checked and added to the library
- Play now: a requested film can start while it is still downloading. Lichtsaal fetches it in playing order, shows the buffer filling and starts the player when it can play without pausing. When too few people share the film for that, it says so and tells you from when it plays in one go
- A built-in WireGuard VPN (NordVPN token or compatible WireGuard profiles). Searching sources and downloading stay blocked until the app has proven that traffic leaves through the VPN and not through your own address
- Kodi is optional: an existing Kodi on the network can be used as the player instead of the built-in one
- A phone remote: scan the QR code in the app window, then add the page to your home screen to use it like an app

## Install on Mac

Open the DMG for your Mac and drag Lichtsaal to Applications, or use the PKG installer. For the ZIP, extract `Lichtsaal.app` and move it to Applications. The app includes the player, phone remote, FFmpeg, ffprobe, yt-dlp and Python. It uses macOS’s built-in JavaScriptCore. Homebrew is only needed on the build Mac. Optional YouTube sign-in opens Chrome or Chromium on the Mac. Catalog search works without an account. A TMDB token is optional.

## Windows and Linux previews

| Platform         | Installation                                                                                                          | App data                                                       | Default managed storage                            |
| ---------------- | --------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------- | -------------------------------------------------- |
| Windows x64      | Run `Lichtsaal-windows-x64-setup.exe` for a per-user install, or extract the entire ZIP and open `Lichtsaal.exe`      | `%LOCALAPPDATA%\Lichtsaal`                                     | `Lichtsaal` in the user's Videos folder            |
| Linux x64        | Make `Lichtsaal-linux-x86_64.AppImage` executable and open it. It runs on Ubuntu 24.04, Debian 13, Fedora 40 or newer | `$XDG_DATA_HOME/Lichtsaal`, usually `~/.local/share/Lichtsaal` | `Lichtsaal` in the XDG videos folder or `~/Videos` |
| Ubuntu 24.04 x64 | Run `sudo apt install ./Lichtsaal-linux-amd64.deb` and open Lichtsaal from the app menu                               | `$XDG_DATA_HOME/Lichtsaal`, usually `~/.local/share/Lichtsaal` | `Lichtsaal` in the XDG videos folder or `~/Videos` |

Both builds include the phone remote and use the built-in player with image output. The shared wgpu video shader still needs a native surface bridge on these platforms. Test playback, audio, fullscreen, sleep prevention and phone pairing on real hardware before relying on either preview. Chrome or Chromium is optional for the separate YouTube sign-in window. Importing an existing browser session is Mac-only.

Windows includes libmpv, FFmpeg, the Vulkan loader, standalone yt-dlp and Deno. Keep the executable, DLL, `helpers` and `ui` together. Linux uses system media packages. Some YouTube videos may require a newer yt-dlp and a JavaScript runtime. Set `YT_DLP_BIN` to override the system executable.

## Build from source

Use Rust 1.100 or newer (`rustup update stable`), Node.js 22 and pnpm 10. Run `pnpm install --frozen-lockfile` and `pnpm build` first on Windows and Linux. CI runs native tests on each OS and checks the Windows and Linux packages by decoding a generated video from a temporary directory.

### Windows x64

Use the MSVC Rust toolchain, Visual Studio C++ Build Tools, a Windows SDK with `fxc.exe`, curl and 7-Zip on PATH and Python 3.11 or newer for packaging. Install Inno Setup 6 for the installer, or omit `--installer` for a ZIP only. GPUI compiles the interface shaders on Windows. The packaging script checks SHA-256 hashes before extracting each pinned download.

```powershell
cargo build --release --locked -p app
python packaging/windows/package.py --installer
python packaging/test-playback.py target/release/Lichtsaal-windows-x64.zip
```

For Cargo tests, first run `python packaging/windows/package.py --prepare` and add `target/windows-runtime` and its `helpers` directory to PATH for that session.

### Ubuntu 24.04 x64

Install the packages listed in the Linux dependency step of [CI](.github/workflows/ci.yml). The desktop supports X11 and Wayland. Install a working Vulkan driver and a desktop portal for file dialogs.

```sh
cargo build --release --locked -p app
bash packaging/linux/package.sh
python3 packaging/test-playback.py target/release/Lichtsaal-linux-amd64.deb
bash packaging/linux/appimage.sh
python3 packaging/test-playback.py target/release/Lichtsaal-linux-x86_64.AppImage
```

### macOS

Use a Mac with Xcode, Rust 1.100 or newer (`rustup update stable`), Node.js 22 and pnpm 10. Run `brew install mpv yt-dlp ffmpeg` before building.

```sh
pnpm install
make mac
open target/release/Lichtsaal.app
```

The Mac app starts the server and includes the phone remote. Quit any previous instance before opening the new build so port `8095` is free. `make mac` packages the installed media tools and their shared libraries, checks an offline video with a system-only search path, and creates the ad hoc signed test archive `target/release/Lichtsaal-macOS.zip`. The build targets the build Mac's architecture and depends on the macOS versions supported by those libraries. It is not notarized.

Rust handles public YouTube metadata, first-page search and channel results, and direct playback when both tracks pass a range check. Unsupported pages, subsequent pages, signed-in playback, and downloads use yt-dlp. The Mac app runs its JavaScript solver in a separate JavaScriptCore process.

Update the Homebrew packages and rebuild to refresh the bundled tools. The app uses its private yt-dlp configuration and disables external plugins. Cargo runs and the standalone server use tools on `PATH`.

### Distribution builds

Run `make mac-installers` to build the app, ZIP, DMG and PKG together. For a public build, set `LICHTSAAL_SIGN_IDENTITY` to your Developer ID Application identity, `LICHTSAAL_INSTALLER_IDENTITY` to your Developer ID Installer identity and `LICHTSAAL_NOTARY_PROFILE` to the Keychain profile for notarytool. Instead of a profile, `LICHTSAAL_NOTARY_KEY`, `LICHTSAAL_NOTARY_KEY_ID` and `LICHTSAAL_NOTARY_ISSUER` can name an App Store Connect API key. The build signs nested tools, notarizes and staples the app, DMG and PKG, and checks the app with Gatekeeper. Leave these variables unset for local tests. CI produces test packages. Verify installation and upgrades on clean machines before distributing them.

### Desktop updates and diagnostics

Under **Settings → General**, choose **Check now** or enable **Automatic updates** for checks on launch and every 24 hours. Automatic checks are off by default. The native app checks the latest stable [GitHub release](https://github.com/Krydix/Lichtsaal/releases). Builds without a public key only announce newer versions. With a key, a check also downloads the matching update in the background. The app verifies the signed manifest, version, package size and SHA-256 digest.

On Apple Silicon, with the AppImage on Linux and with an installed copy on Windows, choose **Update and restart** to replace the entire app in its current folder. During playback, **Update after playback** waits for playback to stop. You can cancel the scheduled restart in Settings. The phone remote briefly disconnects. Lichtsaal restores the window, desktop or TV mode, browsing history, filters and scroll position. Open forms and unsaved edits can postpone the update. Queue and library data stay in their usual location.

The updater verifies the extracted bundle and its code signature before quitting. It waits for the old server to exit, swaps bundles atomically, and keeps the previous copy until the new server and window start. If startup fails, it attempts to restore and reopen the previous app. This rollback covers the app bundle only. A Mac app that you have no permission to replace, an older build or a release without a signed app ZIP uses the PKG installer, which asks for an administrator password. The PKG then gives the app to the signed-in user, so later updates replace it directly. Versions 0.2.4 to 0.2.7 could not replace an app installed by the PKG and reopened the old version. They use the installer once for their next update. On Linux the AppImage works the same way as the Mac bundle, including the rollback. The Debian package belongs to the package manager, so an update opens the new package instead and needs a desktop handler for it.

On Windows the signed setup replaces the files. It runs without a window or administrator rights, waits for the app to exit and opens it again. If setup fails, it opens the installed version, which says that the update did not start. A copy from the ZIP opens the installer.

**Copy diagnostics** includes the latest playback sample, codec, output, frame timings, dropped frames, process CPU use and audio sync when available. Start a video and let it play for a few seconds first. The sample omits media names and paths.

#### Preparing a signed update

Use Python 3.11+ and OpenSSL 3. Keep a persistent Ed25519 private key outside the repository. Generate it once with `openssl genpkey -algorithm ed25519 -out lichtsaal-update.pem` and back it up securely. Installed apps accept only updates signed with it. Set `key` to its path. Before building the first updatable release and each subsequent one, export its public key. For CI, configure the same hex value as the repository variable `LICHTSAAL_UPDATE_PUBLIC_KEY`. Never commit the private key. The release workflow below reads it from a GitHub secret instead of your machine.

```sh
export LICHTSAAL_UPDATE_PUBLIC_KEY="$(python3 packaging/sign-updates.py --public-only --key "$key")"
```

Bump the workspace version in `Cargo.toml`, refresh `Cargo.lock` and build every target for that version. Complete platform signing and notarization first. Put only that release's finished installers in an empty staging directory. Set `staging` to that directory, then run the following locally.

```sh
python3 packaging/sign-updates.py --key "$key" --expected-public-key "$LICHTSAAL_UPDATE_PUBLIC_KEY" --directory "$staging"
```

Attach the unchanged Apple Silicon `Lichtsaal-macOS-arm64.zip`, PKG, Windows setup EXE, AppImage and DEB files along with `Lichtsaal-updates.json` and `Lichtsaal-updates.json.sig` to the same draft GitHub release. Check that the stable tag matches the workspace version (for example `v0.2.1`) before publishing. The DMG remains available for manual installs. Include the PKG for older clients.

### Releases from CI

The [Release workflow](.github/workflows/release.yml) does the steps above on GitHub.

1. Set `version` in `Cargo.toml`, refresh `Cargo.lock`, commit and push.
2. Push a matching tag, for example `git tag v0.3.0 && git push origin v0.3.0`.
3. CI builds the Mac app, ZIP, DMG and PKG and signs and notarizes them. It builds the Windows setup EXE and ZIP, the AppImage and the Debian package. It then signs `Lichtsaal-updates.json` and creates a draft release with `SHA256SUMS.txt`.
4. Check the draft and publish it. Installed apps see it on their next check.

If GitHub has no free runner for a job, the [Retry workflow](.github/workflows/retry.yml) re-runs it, up to six attempts in total. It never retries a build or test that failed.

Without the Apple secrets the Mac build is ad hoc signed and not notarized, so macOS asks users to allow it once under **System Settings → Privacy & Security**. Add the secrets later and the same workflow signs and notarizes. Updates that the app downloads itself are not quarantined, so they open without that prompt. Only Apple Silicon Macs are built in CI. The Windows installer is not Authenticode-signed yet, so SmartScreen warns on first install.

### yt-dlp updates

YouTube changes faster than the app ships, so yt-dlp updates on its own on all three platforms. Every six hours the [yt-dlp workflow](.github/workflows/yt-dlp.yml) looks for a new yt-dlp. It downloads the pure-Python wheels from PyPI and the Windows executable from yt-dlp's release, checking their published hashes. Then it tests them on macOS inside the latest released app, on Ubuntu with the system Python and on Windows. If every test passes, it publishes a list signed with the update key on the `yt-dlp` prerelease.

The app checks that list 20 seconds after launch and then every six hours. It verifies the signature and every SHA-256, refuses native code inside wheels, runs the new yt-dlp once and switches only if it reports the expected version. On the Mac that test also runs the JavaScript challenge solver. The download lives in the app data folder under `yt-dlp`.

| Platform | Updated with                 | Runs as                                                   |
| -------- | ---------------------------- | --------------------------------------------------------- |
| macOS    | yt-dlp and yt-dlp-ejs wheels | The app's own launcher, which loads them before its copy  |
| Linux    | The same wheels              | `/usr/bin/python3` instead of the distribution's `yt-dlp` |
| Windows  | `yt-dlp.exe` from yt-dlp     | In place of `helpers\yt-dlp.exe`, with the bundled FFmpeg |

The shipped yt-dlp stays as the fallback. When an app or system update ships the same or a newer yt-dlp, the download is removed. `YT_DLP_BIN` turns this off. **Settings → General** shows the yt-dlp version in use, and **Update yt-dlp now** checks immediately.

### Secrets and variables for releases

Add these under **Settings → Secrets and variables → Actions** in GitHub. The jobs that sign updates run in the `release` environment. Put the update key there, and add yourself as a required reviewer if you want to approve each signature. Only the two update key entries are required. The Apple entries turn on signing and notarization.

| Name                           | Type     | Value                                                                                                    |
| ------------------------------ | -------- | -------------------------------------------------------------------------------------------------------- |
| `LICHTSAAL_UPDATE_PUBLIC_KEY`  | Variable | The hex key from `sign-updates.py --public-only`. Every build embeds it                                  |
| `LICHTSAAL_UPDATE_PRIVATE_KEY` | Secret   | The contents of the Ed25519 PEM file. Signs app updates and the yt-dlp list                              |
| `MACOS_CERTIFICATE_P12`        | Secret   | Base64 of one .p12 that holds both your Developer ID Application and Developer ID Installer certificates |
| `MACOS_CERTIFICATE_PASSWORD`   | Secret   | The password you chose when exporting that .p12                                                          |
| `APPLE_API_KEY`                | Secret   | The contents of the App Store Connect API key file `AuthKey_XXXXXXXXXX.p8` (Developer role is enough)    |
| `APPLE_API_KEY_ID`             | Secret   | The key ID, the `XXXXXXXXXX` in that file name                                                           |
| `APPLE_API_ISSUER_ID`          | Secret   | The issuer ID shown above the keys list in App Store Connect                                             |

In Keychain Access, select both Developer ID certificates under **My Certificates** and export them together as one .p12. Encode it with `base64 -i Certificates.p12 | pbcopy`.

## Using the desktop app

Use Ctrl for the ⌘ shortcuts on Windows and Linux.

First launch opens optional setup. Skip it to browse the library, play a file or search YouTube. The app remembers your last desktop or TV mode. In TV mode, the projector is your home screen. **Click the illuminated screen** or press **Return** to open the desktop library. Choose **TV mode** in the sidebar to return to the projector. A phone is optional.

- Choose **Open file…** (⌘O) to play a file directly. Open a movie or series to resume, start over or change watched status. Click a YouTube thumbnail to play, or choose **Details** for related videos and comments.
- Use ⌘1 through ⌘8 for the sidebar sections, ⌘F to search, ⌘R to refresh, and Escape to go back. Tab and Shift-Tab move between controls.
- Move the pointer during video to show controls. **Browse** keeps playback running, **Now playing** returns to the picture and **Stop** (S) ends playback. **Playback** opens audio, speed and subtitle controls.
- **Settings** (⌘,) gives anyone at the unlocked computer administrator access. No pairing or code is required. Use ⌘S or **Save** for configuration forms. **Pair phone → Forget all remotes** revokes saved browser credentials. Restart to rotate the codes and close existing connections.

### Media folders

With the built-in player selected, open **Settings → Library** (⌘,). Use **Add folder…** under **Movies** or **TV Shows** to add as many separate folders as you need. For a network share, mount it on the computer first. Choose the folder containing the films or individual show directories. Use one directory per show, with episodes named like `Show S01E01.mkv`. A movie folder with multiple videos uses the largest non-sample video.

Lichtsaal reads these folders and shows the titles to all paired devices. **Remove** leaves files and watch history intact. Disconnected folders keep their last index and appear offline. Reconnect at the same path and choose **Scan library** to refresh immediately. Phone admins can check numbered source status and rescan in Settings. Only the desktop app can show or change folder paths.

**Storage** is separate from those read-only sources. It holds downloads in `torrents/` and imported titles in `library/Movies` and `library/TV Shows`. Choose an empty folder on a filesystem that supports hard links. Changes apply on restart once the folder is online and downloads, imports and seeding have finished. Existing files stay where they are. Add the previous Movies and TV Shows folders as sources if you want to keep browsing them. An explicit `LICHTSAAL_MEDIA_ROOT` takes precedence. External Kodi continues to use its own sources.

For offline artwork put `poster.jpg` and `fanart.jpg` in a movie or series directory. For loose movies use the video stem with `-poster.jpg` or `-fanart.jpg`. Local metadata accepts `movie.nfo`, `tvshow.nfo` and movie files with a matching `.nfo` sidecar. Filename IDs take precedence over sidecar IDs. **Fix match** on a local title overrides both without renaming files.

Optional **Match by title and year** sends untagged titles with a known year to the active catalog. Only a single exact title and year is accepted. **Back up** exports local watch progress, including title keys, in plain JSON. **Merge backup** keeps newer entries. Pairings, credentials, settings, files and downloads are excluded.

### Optional downloads

Open **Settings → Downloads** in the desktop app. Choose NordVPN for token setup, or follow the WireGuard guides for Proton VPN, Mullvad, Surfshark, IVPN, AirVPN or another provider. Select up to eight extracted client profiles at once. Each needs one peer, IPv4 address and DNS, and a default IPv4 route. Profiles with shell hooks, split routing or OpenVPN directives are unsupported. Saving replaces the previous configuration. macOS stores VPN credentials in Keychain and migrates existing profiles on startup. Windows protects VPN profiles and the media key with user-bound DPAPI. Linux stores VPN profiles in a private file under the app data directory.

The app compares your normal IPv4 address (ipify, icanhazip or ifconfig.me) with the VPN exit on connection and every five minutes. It requests Cloudflare’s trace endpoint through the tunnel for the exit IP and estimated country code. If that fails, it tries the same IP services through the tunnel without a country estimate. The last successful check applies to the current configuration and can remain visible while downloads are paused. If two VPN exit checks time out on NordVPN at an MTU of 1420 bytes, Lichtsaal retries the same server at 1280 bytes. It remembers the smaller size only after verification succeeds. Replacing the configuration resets this preference. Imported WireGuard profiles keep their own MTU. Other connection or verification failures advance to the next server. Downloads stay blocked until verified. Normal playback, catalog lookups and YouTube use the regular network. Enable at least one release source. New sources start disabled. Set the seeding limit and free-space reserve here, then restart to apply those limits.

### Following a release

In **Find TV shows** or **Requests → TV Shows**, open a title and select the quality first. Choose **Follow new episodes** for regular episodes dated today or later (UTC), including future seasons. Open a season and select **Monitor missing** to include earlier gaps in that season. Specials require a separate season selection. Episodes without a known air date wait for a catalog update. Use **Monitor release** in movie details to watch for a movie.

While the app or headless server runs, it checks immediately and then every 30 minutes. Checks resume from SQLite on restart. Each pass looks for up to six missing episodes per monitor, rotating through larger backlogs. Searches use enabled indexers, including Torznab RSS responses, through the VPN. A closed gate retries in five minutes. Catalog lookups use the same connection as browsing. The automatic picker starts matching downloads and the usual verified import. Manual selection leaves the results in **Activity** for approval. A monitor waits for the requested quality, while a single request falls back to a lower resolution when nothing better exists. A connected household remote shows a notification when a match becomes a request.

Use **Activity → Monitoring** to check immediately, stop following, or enable 1080p upgrades. Upgrades are off by default. They look for a separate 1080p file only for 720p or 1080i releases this monitor has already imported. Both copies stay on disk. Stopping a monitor leaves existing requests alone. Cancel a request separately to dismiss that episode for this monitor.

### From a phone

Use a trusted local network. The remote uses HTTP. The phone’s **Settings** shows the remote address for devices without a camera. Desktop **Settings → Pair phone** lists addresses and pairing codes. Lichtsaal advertises its service via mDNS and tries a different port if the default `8095` is occupied. Explicit port overrides are honored.

| Access    | How to connect                                                           | Permissions                                                                 |
| --------- | ------------------------------------------------------------------------ | --------------------------------------------------------------------------- |
| Guest     | Scan the TV QR code or enter eight digits                                | Browse, play, queue and request until restart or 12 hours                   |
| Household | Enter the nine-digit code from desktop settings                          | Also find releases, approve downloads or cancel requests for 90 days        |
| Owner     | Desktop **Settings → Pair phone → Show owner code**, then phone Settings | Also change player preferences, rescan and revoke other devices for 90 days |

After upgrading, pair previous non-owner remotes again. Account, Kodi connection, VPN, source and folder setup stays on the computer running the desktop app. The standalone server prints all three codes and retains web administration.

- Tap the active bottom tab again to cycle through its sections in the order shown at the top. On a library detail or channel page, the first tap returns to the list. Switching back to a tab restores your last section and scroll position.
- In **YouTube → Search**, type a query or paste a video link to preview it. Pasting never starts playback. Links to channels open the channel. The last five text searches stay in this browser. After two characters the server requests suggestions from Google without your YouTube account.
- Tap **+** to queue a video or choose **Play next** from its menu. A checkmark means it’s already queued. **Undo** removes the entry you just added. Drag the numbered handle to reorder, swipe left to remove, or use the arrow and remove buttons.
- The server remembers up to 500 unfinished YouTube videos across paired remotes. Playback resumes after 20 seconds watched unless you reached 95% or the last ten seconds. A timestamp in a pasted link takes priority, even in the queue. Tap **Start over** to go back to the beginning.
- In **Queue**, tap the current chapter between the timestamps to jump to another chapter. Timestamps in comments and replies also seek the video.
- In **Settings → Playback**, choose the household audio language, subtitle mode and subtitle language. Changes apply when the next movie or episode starts. Auto YouTube quality follows the display resolution up to 4K. A manual limit takes precedence.
- The built-in player starts with **Original** audio and **Automatic** English subtitles. Automatic prefers full subtitles when the audio is in another language and forced translations when the languages match. Always requests a full track when available. Off hides subtitles. Original uses catalog or track information when available and falls back to the file’s default or selected audio.
- On **Remote**, use the audio and subtitle menus for both the built-in player and Kodi. Only selectable tracks appear. An admin’s language and subtitle choices for an episode carry over to that series. A guest’s changes apply to the current video. Changing a household preference clears earlier series choices for that preference.
- With the built-in player, open an active subtitle track’s menu to change size or adjust timing in quarter-second steps. Tap the timing readout to reset it. These adjustments apply to the current video. Some image-based subtitles have a fixed size.
- In the library, a partly watched movie or episode offers **Resume** and **Start over**. If the next consecutive episode is available, the built-in player offers **Play now** and **Cancel** on the TV and phones during the reel change. Enter plays it and Escape cancels. Stop never starts the next episode.
- External Kodi keeps its own defaults until you save preferences or a series choice here. Kodi manages its own episode transitions and subtitle styling.
- The built-in library uses watch progress and file timestamps for Continue watching, Next episode and Recently added. Kodi shelves depend on the metadata Kodi returns.

### Watch together

Click the projection to zoom into the desktop library. The entire desktop appears on the screen in black and white. It fills the window and fades into color as the camera moves in. Returning to TV mode reverses the move.

During built-in library playback, Lichtsaal reads named chapters first. When markers are missing, it uses FFmpeg locally in the background. **Skip intro** compares the audio from up to eight minutes of two episodes in the same season, allowing different cold opens. The credits detector looks for sustained text on dark backgrounds once per second near the end. Short intros, remixes and stylized credits can still go undetected.

The camera pulls back when credits begin. Video and sound continue uninterrupted. **Watch credits full screen** keeps the rest of the title at full size. The camera moves back in for detected mid- or post-credit scenes.

When a consecutive episode is available, **Ghost light** projects its artwork and title into the beam beside the credits. If the artwork and a frame from the next episode are both unavailable, a film countdown takes their place. Click the projection to start the episode at once.

The two arms change the reel over the final ten seconds of detected credits. Pausing pauses the exchange. **Cancel** keeps the current episode playing and disables autoplay for that viewing. Automatic playback waits until the file ends, then the camera zooms in on the next episode’s first frames. If the ending is unknown, contains a final scene, or you choose full screen, the reel change takes place after playback.

In TV mode the projector is the home screen. A silent countdown plays once at startup, then the QR code appears. Pairing replaces it with “What should we watch?” and a live count of connected remotes. Everyone can browse privately.

To share, tap the screen icon on the phone and choose **Show on TV**. Sharing or starting a video from home brings the live picture onto the cinema screen in black and white. The camera moves through the theatre as color returns. The camera waits for the first video frame and keeps the progress bar hidden throughout the move. Reduce Motion skips the animation.

When credits start, the remote offers **Watch credits full screen** and, if the next episode is available, **Next episode**. Move the mouse to show the same choices on the TV.

Stopping playback or ending a share pulls the camera back to the projector. If someone is still sharing when playback stops, their shared page stays on screen.

As you scroll through Library, Requests or YouTube, the big screen shows the focused title and nearby picks. Open a movie or series for the synopsis and episodes. The TV uses a native Rust layout. Settings, typed search text and private account controls stay on the phone.

- Any paired phone can choose **Take over TV**. Only the current presenter shares browsing. Everyone keeps playback controls.
- Choose **Stop sharing** to browse privately. Closing the page releases the screen. A disconnected or backgrounded phone times out after about 16 seconds.
- Choose **Show QR code to invite someone** in the same menu. The code hides after pairing or 60 seconds. You can also hide it manually.
- Video takes priority over browsing. An invitation appears in the corner during sharing or playback.

### Assistants (MCP)

Lichtsaal speaks the [Model Context Protocol](https://modelcontextprotocol.io), so a voice or chat assistant can run it end to end: find something in the library, play, pause and seek, search and browse YouTube (Home feed, channels, related videos and comments) and queue videos, look up films that are not on disk, request them and choose the release itself, and follow the download. On the Mac, Windows and Linux apps it can also put a view on the TV, for example the films it suggests while you talk. An assistant's view needs no paired phone. It leaves after ten minutes, when the assistant clears it, when a phone takes over the TV, or when you press Escape. Video takes priority.

An assistant on the same computer needs no setup. Point it at the app with the argument `mcp`, while Lichtsaal is open:

```json
{
    "mcpServers": {
        "lichtsaal": { "command": "/Applications/Lichtsaal.app/Contents/MacOS/Lichtsaal", "args": ["mcp"] }
    }
}
```

An assistant elsewhere on your network connects to `http://<this computer>:8095/api/mcp` and sends a paired credential as `Authorization: Bearer <token>`. The token of this computer is in `agent-token` in the settings folder. It grants what a household member may do: watch, request and download, but not change settings. Keep it private.

The endpoint is stateless and answers both the current protocol revision (2026-07-28) and clients that still open with `initialize`.

### Headless server

To run without a window, for example with Kodi as the player:

```sh
cargo run --release -p lichtsaal-server
```

Assistants connect to it with `lichtsaal-server mcp`. Without a window there is no TV view to show.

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

The table shows macOS defaults. See the preview table above for Windows and Linux paths. Packaged apps use the bundled remote.

| Variable                   | Default                                   | Purpose                                          |
| -------------------------- | ----------------------------------------- | ------------------------------------------------ |
| `HOST`                     | `0.0.0.0`                                 | Address the remote is served on                  |
| `PORT`                     | `8095`                                    | Port the remote is served on                     |
| `LICHTSAAL_DATA_DIR`       | `~/Library/Application Support/Lichtsaal` | Settings, database, sign-ins (kept private)      |
| `LICHTSAAL_MEDIA_ROOT`     | `~/Movies/Lichtsaal`                      | Downloads and the library, on one filesystem     |
| `LICHTSAAL_UI_DIR`         | `dist`                                    | Built remote page to serve                       |
| `LICHTSAAL_MEDIA_BASE_URL` | Local server URL                          | Media service health check                       |
| `MPV_LIB_DIR`              | Homebrew's library folder                 | Where `libmpv` is found at build time            |
| `YT_DLP_BIN`               | Bundled tool or `yt-dlp`                  | yt-dlp executable                                |
| `FFMPEG_BIN`               | Bundled tool or `ffmpeg`                  | FFmpeg executable for remuxing                   |
| `LICHTSAAL_VIDEO_OUTPUT`   | Automatic                                 | Mac: `metal`, `wgpu` or `image`. Others: `image` |

On upgrade, Lichtsaal reuses existing settings, browser profiles and media folders in place when the corresponding new folder is absent. If both exist, Lichtsaal uses its own folder and leaves the other untouched. Explicit environment overrides take priority. Older `KODIYT_*` overrides still work when the corresponding `LICHTSAAL_*` value is unset. Paired browsers retain access until their credentials expire.

On macOS, libmpv renders frames on a worker. The default `metal` mode uses VideoToolbox to transfer even-sized frames into pooled NV12 surfaces for GPUI. The experimental `wgpu` mode maps Metal-compatible input and output buffers directly and runs the shared SDR shader. Both modes still use mpv’s software render API. If wgpu fails, playback retries with VideoToolbox, then images. The cinema transition and odd frame sizes always use images.

Pairing codes change on each server start. Household and owner credentials last 90 days across restarts. Guest credentials expire on restart or after 12 hours. An administrator can remove other devices under **Settings → Advanced**. Restart the app as well if a code was shared unintentionally. Previously opened live connections may continue to receive updates until disconnected.

The built-in server uses plain HTTP. Use a trusted network, keep the port off the public internet and set `HOST=127.0.0.1` for local-only access. Direct media stream URLs contain temporary access tokens and should stay private.

## Testing the video renderer

Run `python3 packaging/benchmark.py --output playback.json` to measure 1080p60 and 4K60 H.264 playback using the portable image output. Pass `--binary` with the path to the installed executable on Windows or Linux, `--quick` for a short 720p24 test or `--video` for a local file. On Mac, use `--mode image --mode metal --mode wgpu` to compare all three. Process CPU usage counts each logical CPU as 100%. GPU measurements sample the busiest available device or engine instance across the system. Unavailable counters are null. These tests run without a window or server.

After `make mac`, quit any running copy of Lichtsaal. To try the experimental renderer for one launch, run the following from the repository root.

```sh
LICHTSAAL_VIDEO_OUTPUT=wgpu ./target/release/Lichtsaal.app/Contents/MacOS/Lichtsaal
```

Run `make benchmark-video` to generate four-second 1080p60 and 4K60 clips with FFmpeg and compare all three modes without starting a window or server. Use `NATIVE_MPV=1 make benchmark-video` to also open the same clips in standalone mpv for a visual and dropped-frame reference. To measure a local file instead, run the following command with the desired mode.

```sh
LICHTSAAL_VIDEO_OUTPUT=wgpu bash packaging/macos/benchmark-video.sh "/path/to/movie.mp4"
```

The benchmark runs for up to 30 seconds with audio and subtitles disabled. It reports the decoder, first-frame latency, first draw, worker timings and mpv’s output and decoder drop counts as JSON. Drop counts include startup. Median and p95 draw times exclude the first five frames and mpv’s presentation wait. At 60 fps the draw budget is 16.67 ms. A draw over budget does not necessarily mean a dropped frame. The test excludes GPUI composition, display timing and power use. A fallback fails the measurement so another mode cannot take credit for the result.

Run `cargo test --release -p app wgpu_writes_real_gpui_surfaces -- --ignored` on a Mac with Metal access to check the native handoff. The portable shader pixel test runs with `cargo test --release -p renderer -- --include-ignored` on a machine with a wgpu adapter.

## Repository layout

```text
crates/app          Desktop window, player view, QR code
crates/platform     Directories, power management and OS-specific services
crates/player       Built-in player on libmpv
crates/renderer     Shared wgpu video passes and the macOS surface bridge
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
