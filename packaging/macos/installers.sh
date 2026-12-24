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
mkdir "$stage/component" "$stage/root"
ditto --norsrc --noextattr "$app" "$stage/root/Lichtsaal.app"
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
# Before macOS 27 pkgbuild lets Installer upgrade any copy with the same bundle
# ID, such as a test build, and leave Applications alone.
pkgbuild --analyze --root "$stage/root" "$stage/components.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$stage/components.plist"
pkgbuild --root "$stage/root" --component-plist "$stage/components.plist" --identifier com.krydix.Lichtsaal \
    --version "$version" --install-location /Applications --scripts packaging/macos/scripts "$stage/component/Lichtsaal.pkg"
productbuild --synthesize --package "$stage/component/Lichtsaal.pkg" "$stage/distribution.xml"
# Name the installer window and refuse the other architecture before copying.
python3 -I - "$stage/distribution.xml" "$arch" <<'PY'
import sys
import xml.etree.ElementTree as ET
path, arch = sys.argv[1:]
tree = ET.parse(path)
root = tree.getroot()
title = ET.Element("title")
title.text = "Lichtsaal"
root.insert(0, title)
root.find("options").set("hostArchitectures", arch)
tree.write(path, encoding="utf-8", xml_declaration=True)
PY
sign=()
if [[ -n "${LICHTSAAL_INSTALLER_IDENTITY:-}" ]]; then
    sign=(--sign "$LICHTSAAL_INSTALLER_IDENTITY" --timestamp)
fi
productbuild ${sign[@]+"${sign[@]}"} --distribution "$stage/distribution.xml" --package-path "$stage/component" "$stage/$name.pkg"
if [[ -n "${LICHTSAAL_SIGN_IDENTITY:-}" && "$LICHTSAAL_SIGN_IDENTITY" != "-" ]]; then
    codesign --force --timestamp --sign "$LICHTSAAL_SIGN_IDENTITY" "$stage/$name.dmg"
fi
source packaging/macos/notary.sh
if [[ -n "$notarize" ]]; then
    : "${LICHTSAAL_INSTALLER_IDENTITY:?Set the Developer ID Installer identity to notarize the PKG}"
    : "${LICHTSAAL_SIGN_IDENTITY:?Set the Developer ID Application identity to sign the DMG}"
    for path in "$stage/$name.dmg" "$stage/$name.pkg"; do
        xcrun notarytool submit "$path" "${notary_auth[@]}" --wait
        xcrun stapler staple "$path"
        xcrun stapler validate "$path"
    done
fi
hdiutil verify "$stage/$name.dmg"
pkgutil --payload-files "$stage/$name.pkg" > "$stage/payload"
grep -F 'Lichtsaal.app/Contents/MacOS/Lichtsaal' "$stage/payload"
grep -F 'Lichtsaal.app/Contents/Resources/ui/index.html' "$stage/payload"
# Installer must never upgrade a copy of the app outside Applications.
pkgutil --expand "$stage/$name.pkg" "$stage/expanded"
python3 -I - "$stage/expanded/Lichtsaal.pkg/PackageInfo" <<'PY'
import sys
import xml.etree.ElementTree as ET
info = ET.parse(sys.argv[1]).getroot()
if info.get("install-location") != "/Applications" or info.findall("relocate/bundle"):
    sys.exit("The PKG could install outside Applications")
PY
test -x "$stage/expanded/Lichtsaal.pkg/Scripts/postinstall"
# Releases publish the update archive under this name. Versions 0.2.4 to 0.2.7
# look for Lichtsaal-macOS.zip and cannot swap an app that the PKG installed, so
# the signed list leaves that name out and they open the PKG instead.
cp "$release/Lichtsaal-macOS.zip" "$stage/$name.zip"
mv "$stage/$name.pkg" "$stage/$name.dmg" "$stage/$name.zip" "$release/"
