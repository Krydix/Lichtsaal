#!/bin/bash
# Stage and verify the complete Mac app before replacing the previous test build.
set -euo pipefail
: "${LICHTSAAL_SIGN_IDENTITY:=}" "${LICHTSAAL_NOTARY_PROFILE:=}"
cd "$(dirname "$0")/../.."
release="${CARGO_TARGET_DIR:-target}/release"
stage=$(mktemp -d "$release/.mac-build.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Lichtsaal.app"
resources="$app/Contents/Resources"
icons="$stage/icons"
mkdir -p "$app/Contents/MacOS" "$resources" "$icons"

install -m 755 "$release/Lichtsaal" "$app/Contents/MacOS/Lichtsaal"
ditto --norsrc --noextattr dist "$resources/ui"
test -s "$resources/ui/index.html"
node - "$resources/ui" <<'JS'
const fs = require("node:fs");
const root = process.argv[2];
const html = fs.readFileSync(root + "/index.html", "utf8");
const urls = [...html.matchAll(/(?:src|href)="(\/[^"?]+)(?:\?[^"]*)?"/g)].map(match => match[1]);
if (!urls.some(url => url.endsWith(".js"))) throw Error("Missing built remote entry point");
for (const url of urls) {
    if (!fs.statSync(root + url).size) throw Error("Empty remote asset " + url);
}
JS

plist="$app/Contents/Info.plist"
cp packaging/macos/Info.plist "$plist"
version=$(awk -F '"' '/^version = "/ {print $2; exit}' Cargo.toml)
test -n "$version"
plutil -insert CFBundleShortVersionString -string "$version" "$plist"
plutil -insert CFBundleVersion -string "$version" "$plist"
plutil -lint "$plist"

# Encode PNG-backed ICNS entries directly. This also works when iconutil
# cannot contact its conversion service in a restricted build environment.
sips -m "/System/Library/ColorSync/Profiles/sRGB Profile.icc" crates/app/src/dock.png --out "$icons/1024.png" >/dev/null
for size in 16 32 64 128 256 512; do
    sips -z "$size" "$size" "$icons/1024.png" --out "$icons/$size.png" >/dev/null
done
node - "$icons" "$resources/Lichtsaal.icns" <<'JS'
const fs = require("node:fs");
const sizes = { icp4: 16, icp5: 32, icp6: 64, ic07: 128, ic08: 256, ic09: 512, ic10: 1024,
                ic11: 32, ic12: 64, ic13: 256, ic14: 512 };
function chunk(kind, data) {
    const header = Buffer.alloc(8);
    header.write(kind);
    header.writeUInt32BE(data.length + 8, 4);
    return Buffer.concat([header, data]);
}
const entries = Object.entries(sizes).map(([type, size]) =>
    chunk(type, fs.readFileSync(process.argv[2] + "/" + size + ".png")));
fs.writeFileSync(process.argv[3], chunk("icns", Buffer.concat(entries)));
JS
brew_prefix=$(brew --prefix)
python="$brew_prefix/opt/yt-dlp/libexec/bin/python"
if [[ ! -x "$python" ]]; then
    echo "Install the Homebrew build dependencies with brew install mpv yt-dlp ffmpeg" >&2
    exit 1
fi
"$python" -I -S packaging/macos/vendor.py "$app" "$brew_prefix"
if [[ -n "$LICHTSAAL_SIGN_IDENTITY" && "$LICHTSAAL_SIGN_IDENTITY" != "-" ]]; then
    codesign --force --sign "$LICHTSAAL_SIGN_IDENTITY" --options runtime --timestamp "$app"
elif [[ -n "$LICHTSAAL_NOTARY_PROFILE" ]]; then
    echo "Notarization requires LICHTSAAL_SIGN_IDENTITY" >&2
    exit 1
else
    codesign --force --sign - --timestamp=none "$app"
fi
codesign --verify --deep --strict --verbose "$app"

if [[ -n "$LICHTSAAL_NOTARY_PROFILE" ]]; then
    ditto -c -k --keepParent --norsrc --noextattr "$app" "$stage/submission.zip"
    xcrun notarytool submit "$stage/submission.zip" --keychain-profile "$LICHTSAAL_NOTARY_PROFILE" --wait
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    spctl --assess --type execute --verbose "$app"
fi
archive=Lichtsaal-macOS.zip
ditto -c -k --keepParent --norsrc --noextattr "$app" "$stage/$archive"
unzip -tq "$stage/$archive"
# Publish only after all checks pass. Never mix old hashed assets into a new build.
if [[ -e "$release/Lichtsaal.app" ]]; then
    mv "$release/Lichtsaal.app" "$stage/previous.app"
fi
mv "$app" "$release/Lichtsaal.app"
mv "$stage/$archive" "$release/$archive"
printf 'Ready: %s\n' "$release/Lichtsaal.app" "$release/$archive"
