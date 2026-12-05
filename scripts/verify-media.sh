#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for codec in libx264 libx265; do
  ffmpeg -v error -f lavfi -i testsrc2=size=96x64:rate=12 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1 -c:v "$codec" -pix_fmt yuv420p -color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709 -c:a aac -metadata creation_time=2023-01-02T03:04:05Z -threads 1 "$tmp/in.mp4"
  node tests/video-smoke.mjs "$tmp/in.mp4" "$tmp/out.mp4"
  ffmpeg -v error -i "$tmp/out.mp4" -f null -
  for f in in out; do
    ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$tmp/$f.mp4" > "$tmp/$f.frames"
    ffmpeg -v error -i "$tmp/$f.mp4" -map 0:a:0 -c copy -f adts "$tmp/$f.aac"
  done
  diff "$tmp/in.frames" "$tmp/out.frames"
  cmp "$tmp/in.aac" "$tmp/out.aac"
  rm "$tmp/in.mp4" "$tmp/out.mp4" "$tmp/in.aac" "$tmp/out.aac"
done
