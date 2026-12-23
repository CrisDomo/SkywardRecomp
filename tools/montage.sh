#!/bin/bash
# Montage of build/frame_*.png -> build/montage.png (4 columns, 320px thumbnails)
cd "$(dirname "$0")/.."
rm -f build/s_*.png
for f in build/frame_*.png; do sips -Z 320 "$f" --out "${f/frame_/s_}" >/dev/null; done
n=$(ls build/s_*.png | wc -l)
ffmpeg -v error -y -pattern_type glob -i 'build/s_*.png' -vf "tile=4x$(( (n + 3) / 4 ))" -frames:v 1 build/montage.png
