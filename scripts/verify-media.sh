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
# iPhone-style MOV: 10-bit HEVC, HLG/BT.2020 (HDR Video), AAC and an extra
# QuickTime timecode track (setparams tags the frames too: newer ffmpeg takes
# the colour description, and so the colr box, from the frames). Expect SDR BT.709 H.264, same frame count,
# byte-identical audio and the timecode track carried over.
ffmpeg -v error -f lavfi -i testsrc2=size=96x64:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1 -vf setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc:range=tv -c:v libx265 -tag:v hvc1 -pix_fmt yuv420p10le -x265-params "colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc" -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc -color_range tv -c:a aac -timecode 01:00:00:00 -threads 1 "$tmp/in.mov"
node tests/video-smoke.mjs "$tmp/in.mov" "$tmp/out.mp4"
ffmpeg -v error -i "$tmp/out.mp4" -f null -
for f in in.mov out.mp4; do
  ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$tmp/$f" > "$tmp/$f.frames"
  ffmpeg -v error -i "$tmp/$f" -map 0:a:0 -c copy -f adts "$tmp/$f.aac"
done
diff "$tmp/in.mov.frames" "$tmp/out.mp4.frames"
cmp "$tmp/in.mov.aac" "$tmp/out.mp4.aac"
test "$(ffprobe -v error -select_streams v:0 -show_entries stream=pix_fmt,color_transfer,color_primaries -of csv=p=0 "$tmp/out.mp4")" = "yuv420p,bt709,bt709"
test "$(ffprobe -v error -select_streams d:0 -show_entries stream=codec_tag_string -of csv=p=0 "$tmp/out.mp4")" = "tmcd"
