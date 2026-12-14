#!/bin/bash
# Compare the packaged worker on generated H.264 clips or one local video.
set -euo pipefail
if (( $# > 1 )); then
    echo "Usage: $0 [local video]" >&2
    exit 1
fi
video=${1:-}
if [[ -n "$video" && "$video" != /* ]]; then
    video="$PWD/$video"
fi
cd "$(dirname "$0")/../.."
contents=target/release/Lichtsaal.app/Contents
if [[ ! -x "$contents/MacOS/Lichtsaal" || ! -d "$contents/Frameworks" ]]; then
    echo "Build the test app with make mac first." >&2
    exit 1
fi

work=$(mktemp -d target/benchmark-video.XXXXXX)
trap 'rm -rf "$work"' EXIT
# When launched inside an app bundle, libmpv initializes AppKit Touch Bar
# controls even for headless rendering. Keep the executable and its relative
# Frameworks lookup intact without requiring a logged-in desktop.
mkdir "$work/bin"
app="$work/bin/Lichtsaal"
cp "$contents/MacOS/Lichtsaal" "$app"
ln -s "$PWD/$contents/Frameworks" "$work/Frameworks"
if [[ -n "$video" ]]; then
    "$app" --benchmark-renderer "$video"
    exit 0
fi
failed=0
for size in 1920x1080 3840x2160; do
    clip="$work/$size.mp4"
    ffmpeg -v error -f lavfi -i "testsrc2=size=$size:rate=60:duration=4" \
        -c:v libx264 -preset ultrafast -crf 24 -threads 4 -pix_fmt yuv420p -an "$clip"
    for mode in image metal wgpu; do
        echo "Testing $mode at $size, 60 fps" >&2
        if ! LICHTSAAL_VIDEO_OUTPUT=$mode "$app" --benchmark-renderer "$clip"; then
            echo "No result for $mode at $size" >&2
            failed=1
        fi
    done
    if [[ "${NATIVE_MPV:-0}" == 1 ]]; then
        echo "Standalone mpv playback at $size, 60 fps" >&2
        mpv --no-config --vo=gpu-next --gpu-context=macvk --hwdec=auto-safe --no-audio \
            --osd-level=0 --term-status-msg='hwdec=${hwdec-current} drops=${frame-drop-count} decoder-drops=${decoder-frame-drop-count}' \
            "$clip" >&2 || failed=1
    fi
done
exit "$failed"
