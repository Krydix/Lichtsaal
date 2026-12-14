#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
out=../../target/lichtsaal-preview
mkdir -p "$out"
clang -O3 -fobjc-arc -framework Cocoa -framework CoreImage -framework CoreText projector.m -o "$out/projector"
clang -O3 motor.c -o "$out/motor"
"$out/motor" > "$out/sound.raw"
"$out/projector" illuminated.png ambient.png | ffmpeg -y -loglevel error \
    -f rawvideo -pix_fmt gray -s 1672x940 -r 24 -i - \
    -f f32le -ar 48000 -ac 1 -i "$out/sound.raw" \
    -c:v libx264 -preset fast -crf 21 -pix_fmt yuv420p -c:a aac -b:a 144k \
    -movflags +faststart "$out/preview.mp4"
cp "$out/preview.mp4" ../Lichtsaal-Reel-02.mp4
python3 check.py
