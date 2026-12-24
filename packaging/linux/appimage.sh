#!/usr/bin/env bash
# Pack the native release build as one file that runs on other distributions and
# can replace itself. Build on the oldest supported system: glibc is not bundled.
# Needs squashfs-tools and patchelf, and the ffmpeg package for its executable.
set -euo pipefail
cd "$(dirname "$0")/../.."
binary=${1:-target/release/Lichtsaal}
[[ $(uname -m) == x86_64 ]] || { echo "The AppImage is only built for x86_64" >&2; exit 1; }
output="target/release/Lichtsaal-linux-x86_64.AppImage"
cache="$PWD/target/linux-runtime"
mkdir -p "$cache" target/release
work=$(mktemp -d "$PWD/target/appimage.XXXXXX")
trap 'rm -rf "$work"' EXIT
test -s dist/index.html

fetch() { # name url sha256
    if ! echo "$3  $cache/$1" | sha256sum --check --status 2>/dev/null; then
        curl --disable --fail --silent --show-error --location --proto '=https' --retry 3 \
            --connect-timeout 20 --max-time 180 --output "$work/$1" "$2"
        echo "$3  $work/$1" | sha256sum --check --quiet
        mv "$work/$1" "$cache/$1"
    fi
}
fetch runtime https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
fetch yt-dlp https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_linux \
    57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a
fetch deno.zip https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-unknown-linux-gnu.zip \
    96d071a7efe3104f3aab665ea4cfd7be8268a9b0e1ecdb4648b0108da91dd909

root="$work/AppDir"
app="$root/usr/lib/lichtsaal"
install -Dm755 "$binary" "$app/Lichtsaal"
cp -R dist "$app/ui"
install -Dm755 "$cache/yt-dlp" "$app/helpers/yt-dlp"
python3 -I -m zipfile -e "$cache/deno.zip" "$app/helpers"
chmod 755 "$app/helpers/deno"
install -Dm755 "$(command -v ffmpeg)" "$app/helpers/ffmpeg"
install -Dm644 LICENSE "$app/LICENSE.txt"
install -Dm644 packaging/linux/lichtsaal.desktop "$root/lichtsaal.desktop"
install -Dm644 crates/app/src/dock.png "$root/lichtsaal.png"
ln -s lichtsaal.png "$root/.DirIcon"
ln -s usr/lib/lichtsaal/Lichtsaal "$root/AppRun"

# These belong to the system: the C and C++ runtimes, the graphics drivers and
# what talks to the display, and the font setup. A second copy would not match.
system='^(ld-linux.*|lib(c|m|dl|rt|pthread|resolv|util|anl|mvec|nss_.*|stdc\+\+|gcc_s|GL|EGL|GLX|GLdispatch|OpenGL|glapi|drm|gbm|xcb|xcb-dri[23]|X11|X11-xcb|wayland-client|asound|fontconfig|freetype|harfbuzz|expat|z|ICE|SM))\.so'
mkdir "$app/lib"
ldd "$app/Lichtsaal" "$app/helpers/ffmpeg" | tee "$work/ldd" | awk '$2 == "=>" && $3 ~ /^\// {print $1, $3}' | sort -u > "$work/needed"
if grep -F "not found" "$work/ldd"; then exit 1; fi
while read -r name path; do
    if [[ ! $name =~ $system ]]; then
        install -m644 "$path" "$app/lib/$name"
        patchelf --set-rpath '$ORIGIN' "$app/lib/$name"
        dpkg-query -S "$(realpath "$path")" 2>/dev/null | cut -d: -f1 >> "$work/packages" || true
    fi
done < "$work/needed"
patchelf --set-rpath '$ORIGIN/lib' "$app/Lichtsaal"
patchelf --set-rpath '$ORIGIN/../lib' "$app/helpers/ffmpeg"
strip --strip-debug "$app/Lichtsaal"
# Name the sources of everything that ships.
{
    echo "yt-dlp 2026.12.12, deno 2.9.9, AppImage type2-runtime 20251108"
    echo "Libraries and FFmpeg from $(. /etc/os-release && echo "$PRETTY_NAME"):"
    sort -u "$work/packages" | xargs dpkg-query -W
    dpkg-query -W ffmpeg
} > "$app/Third-party-builds.txt"

# Nothing outside the image and the list above may be needed.
for file in "$app/Lichtsaal" "$app/helpers/ffmpeg" "$app"/lib/*; do
    for name in $(patchelf --print-needed "$file"); do
        [[ -f "$app/lib/$name" || $name =~ $system ]] || { echo "Not bundled: $name for $file" >&2; exit 1; }
    done
done

mksquashfs "$root" "$work/squashfs" -root-owned -noappend -comp zstd -Xcompression-level 15 -quiet -no-progress
cat "$cache/runtime" "$work/squashfs" > "$work/image"
chmod 755 "$work/image"
mv "$work/image" "$output"
ls -l "$output"
