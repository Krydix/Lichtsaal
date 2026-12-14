#!/bin/bash
# Optional art build. Both images ship in the binary, with no player or QR data.
set -euo pipefail
cd "$(dirname "$0")"
out=../../target/lichtsaal-preview
mkdir -p "$out"
clang -O3 -fobjc-arc -framework Cocoa -framework CoreImage -framework CoreText projector.m -o "$out/projector"
"$out/projector" illuminated.png ambient.png --plates | ffmpeg -y -loglevel error \
    -f rawvideo -pix_fmt gray -s 1672x940 -i - -q:v 2 -start_number 0 "$out/plate-%d.jpg"
cp "$out/plate-0.jpg" ../../crates/app/src/pairing/dark.jpg
cp "$out/plate-1.jpg" ../../crates/app/src/pairing/lit.jpg
