#!/usr/bin/env bash
# Package the native release build on Ubuntu. Keep the remote next to the executable.
set -euo pipefail
cd "$(dirname "$0")/../.."
arch=$(dpkg --print-architecture)
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
output="target/release/Lichtsaal-linux-$arch.deb"
work=$(mktemp -d "$PWD/target/linux-package.XXXXXX")
trap 'rm -rf "$work"' EXIT
root="$work/debian/lichtsaal"
app="$root/usr/lib/lichtsaal"
test -s dist/index.html
install -Dm755 target/release/Lichtsaal "$app/Lichtsaal"
cp -R dist "$app/ui"
mkdir -p "$root/usr/bin" "$root/DEBIAN"
ln -s ../lib/lichtsaal/Lichtsaal "$root/usr/bin/lichtsaal"
install -Dm644 crates/app/src/dock.png "$root/usr/share/icons/hicolor/1024x1024/apps/lichtsaal.png"
install -Dm644 LICENSE "$root/usr/share/doc/lichtsaal/copyright"
install -Dm644 packaging/linux/lichtsaal.desktop "$root/usr/share/applications/lichtsaal.desktop"
# Resolve the required ABI versions against the actual build host.
cat > "$work/debian/control" <<'EOF'
Source: lichtsaal
Section: video
Priority: optional
Maintainer: Lichtsaal contributors <noreply@users.noreply.github.com>

Package: lichtsaal
Architecture: any
Depends: ${shlibs:Depends}
Description: Home cinema player with a shared queue and phone remote
EOF
deps=$(cd "$work" && dpkg-shlibdeps -O debian/lichtsaal/usr/lib/lichtsaal/Lichtsaal)
cat > "$root/DEBIAN/control" <<EOF
Package: lichtsaal
Version: $version
Section: video
Priority: optional
Architecture: $arch
Maintainer: Lichtsaal contributors <noreply@users.noreply.github.com>
Depends: ${deps#shlibs:Depends=}, xdg-utils, ffmpeg, yt-dlp, libvulkan1, libxkbcommon-x11-0, libwayland-client0, libxcb1, libfontconfig1
Recommends: xdg-desktop-portal, mesa-vulkan-drivers
Description: Home cinema player with a shared queue and phone remote
EOF
dpkg-deb --root-owner-group --build "$root" "$output"
dpkg-deb --info "$output"
