#!/usr/bin/env bash
# Independent verification of the compiled WASM video path with FFmpeg (CI only).
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
src=(-f lavfi -i testsrc2=size=96x64:rate=12 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1)
tags=(-pix_fmt yuv420p -color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709)

# Converts $1 and checks: clean decode, same frame count, bit-identical audio,
# moov before mdat (fast start). Extra checks may follow per case.
check() {
  local in="$1" out="$tmp/out.mp4"
  node tests/video-smoke.mjs "$in" "$out" > "$tmp/info.txt"
  ffmpeg -nostdin -y -v error -xerror -i "$out" -f null -
  local frames=()
  for f in "$in" "$out"; do
    frames+=("$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$f")")
  done
  [[ -n "${frames[0]}" && "${frames[0]}" == "${frames[1]}" ]] || { echo "frame count differs for $in: ${frames[*]}" >&2; exit 1; }
  if ffprobe -v error -select_streams a -show_entries stream=index -of csv=p=0 "$in" | grep -q .; then
    ffmpeg -nostdin -y -v error -i "$in" -map 0:a:0 -c copy -f adts "$tmp/in.aac"
    ffmpeg -nostdin -y -v error -i "$out" -map 0:a:0 -c copy -f adts "$tmp/out.aac"
    cmp "$tmp/in.aac" "$tmp/out.aac"
  fi
  python3 - "$out" <<'PY'
import struct, sys
data = open(sys.argv[1], 'rb').read()
order, p = [], 0
while p + 8 <= len(data):
    size, kind = struct.unpack('>I4s', data[p:p + 8])
    order.append(kind.decode())
    p += size
assert order[:3] == ['ftyp', 'moov', 'mdat'], order
PY
  # Audio and video chunks are interleaved (first audio chunk precedes the last video chunk).
  if ffprobe -v error -select_streams a -show_entries stream=index -of csv=p=0 "$in" | grep -q .; then
    first_audio=$(ffprobe -v error -select_streams a:0 -show_entries packet=pos -of default=nw=1:nk=1 "$out" | awk 'NR==1')
    last_video=$(ffprobe -v error -select_streams v:0 -show_entries packet=pos -of default=nw=1:nk=1 "$out" | sort -n | awk 'END{print}')
    (( first_audio < last_video )) || { echo "audio not interleaved: $first_audio >= $last_video" >&2; exit 1; }
  fi
}

for codec in libx264 libx265; do
  ffmpeg -nostdin -y -v error "${src[@]}" -c:v "$codec" "${tags[@]}" -c:a aac \
    -metadata creation_time=2023-01-02T03:04:05Z -threads 1 "$tmp/in.mp4"
  check "$tmp/in.mp4"
done

# iPhone-style MOV: 10-bit HEVC, HLG/BT.2020 (HDR Video), AAC and an extra
# QuickTime timecode track (setparams tags the frames too: newer ffmpeg takes
# the colour description, and so the colr box, from the frames). Expect SDR BT.709 H.264, same frame count,
# byte-identical audio and the timecode track carried over.
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=96x64:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1 -vf setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc:range=tv -c:v libx265 -tag:v hvc1 -pix_fmt yuv420p10le -x265-params "colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc" -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc -color_range tv -c:a aac -timecode 01:00:00:00 -threads 1 "$tmp/in.mov"
check "$tmp/in.mov"
test "$(ffprobe -v error -select_streams v:0 -show_entries stream=pix_fmt,color_transfer,color_primaries -of csv=p=0 "$tmp/out.mp4")" = "yuv420p,bt709,bt709"
test "$(ffprobe -v error -select_streams d:0 -show_entries stream=codec_tag_string -of csv=p=0 "$tmp/out.mp4")" = "tmcd"

# Variable frame rate with B-frames: the presentation span exceeds the decode total.
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=96x64:rate=24 -t 2 \
  -vf "setpts='if(lt(N,12),N,12+(N-12)*2)/(24*TB)'" -c:v libx264 -bf 2 -fps_mode vfr "${tags[@]}" -an -threads 1 "$tmp/vfr.mp4"
check "$tmp/vfr.mp4"
echo "Video verification: H.264/HEVC, iPhone HLG MOV with timecode, VFR B-frames, fast start, interleaving, audio identity passed"
