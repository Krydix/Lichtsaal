#!/bin/bash
# Run after make mac. The DMG is for drag-and-drop, the PKG for upgrades.
set -euo pipefail
cd "$(dirname "$0")/../.."
release=${CARGO_TARGET_DIR:-target}/release
app="$release/Lichtsaal.app"
binary="$app/Contents/MacOS/Lichtsaal"
codesign --verify --deep --strict "$app"
arch=$(lipo -archs "$binary")
case "$arch" in arm64|x86_64) ;; *) echo "Unexpected architecture $arch" >&2; exit 1 ;; esac
name="Lichtsaal-macOS-$arch"
stage=$(mktemp -d "$release/.installer.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/volume"
ditto --norsrc --noextattr "$app" "$stage/volume/Lichtsaal.app"
ln -s /Applications "$stage/volume/Applications"
# Build without mounting a writable volume, including on headless runners.
hdiutil makehybrid -hfs -hfs-volume-name Lichtsaal -o "$stage/raw.dmg" "$stage/volume"
hdiutil convert "$stage/raw.dmg" -format UDZO -o "$stage/$name.dmg"
if [[ -n "${LICHTSAAL_INSTALLER_IDENTITY:-}" ]]; then
    productbuild --sign "$LICHTSAAL_INSTALLER_IDENTITY" --timestamp --component "$app" /Applications "$stage/$name.pkg"
else
    productbuild --component "$app" /Applications "$stage/$name.pkg"
fi
if [[ -n "${LICHTSAAL_SIGN_IDENTITY:-}" && "$LICHTSAAL_SIGN_IDENTITY" != "-" ]]; then
    codesign --force --timestamp --sign "$LICHTSAAL_SIGN_IDENTITY" "$stage/$name.dmg"
fi
if [[ -n "${LICHTSAAL_NOTARY_PROFILE:-}" ]]; then
    : "${LICHTSAAL_INSTALLER_IDENTITY:?Set the Developer ID Installer identity to notarize the PKG}"
    : "${LICHTSAAL_SIGN_IDENTITY:?Set the Developer ID Application identity to sign the DMG}"
    for path in "$stage/$name.dmg" "$stage/$name.pkg"; do
        xcrun notarytool submit "$path" --keychain-profile "$LICHTSAAL_NOTARY_PROFILE" --wait
        xcrun stapler staple "$path"
        xcrun stapler validate "$path"
    done
fi
hdiutil verify "$stage/$name.dmg"
pkgutil --payload-files "$stage/$name.pkg" > "$stage/payload"
grep -F 'Lichtsaal.app/Contents/MacOS/Lichtsaal' "$stage/payload"
grep -F 'Lichtsaal.app/Contents/Resources/ui/index.html' "$stage/payload"
mv "$stage/$name.pkg" "$stage/$name.dmg" "$release/"
