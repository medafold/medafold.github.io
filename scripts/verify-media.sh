#!/usr/bin/env bash
# Independent verification of the compiled WASM video path with FFmpeg (CI only).
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
src=(-f lavfi -i testsrc2=size=96x64:rate=12 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1)
tags=(-pix_fmt yuv420p -color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709)

# Converts $1 and checks: clean decode, same frame count (both engines), bit-identical audio,
# moov before mdat (fast start). Extra checks may follow per case.
check() {
  local in="$1" out="$tmp/out.mp4"
  node tests/video-smoke.mjs "$in" "$out" "$tmp/simd.mp4" > "$tmp/info.txt"
  # $out: scalar engine, Fast preset. simd.mp4: SIMD128 engine, Balanced preset
  # (mb-tree lookahead and every SIMD kernel), byte-equal to the scalar engine's.
  ffmpeg -nostdin -y -v error -xerror -i "$out" -f null -
  ffmpeg -nostdin -y -v error -xerror -i "$tmp/simd.mp4" -f null -
  local frames=()
  for f in "$in" "$out" "$tmp/simd.mp4"; do
    frames+=("$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$f")")
  done
  [[ -n "${frames[0]}" && "${frames[0]}" == "${frames[1]}" && "${frames[0]}" == "${frames[2]}" ]] || { echo "frame count differs for $in: ${frames[*]}" >&2; exit 1; }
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
# Track structure of an output: "id:handler:flags:tref-ids" per track, and the movie duration in seconds.
tracks() {
  python3 - "$1" <<'PY'
import struct, sys
d = open(sys.argv[1], 'rb').read()
def boxes(b):
    p = 0
    while p + 8 <= len(b):
        n, t = struct.unpack('>I4s', b[p:p+8]); yield t, b[p+8:p+n]; p += n
moov = dict(boxes(d))[b'moov']
out = []
for t, v in boxes(moov):
    if t == b'mvhd':
        scale, dur = struct.unpack('>II', v[12:20]) if v[0] == 0 else struct.unpack('>IQ', v[20:32])
        movie = dur / scale
    if t != b'trak': continue
    k = dict(boxes(v)); h = k[b'tkhd']; tid = struct.unpack('>I', h[12:16] if h[0] == 0 else h[20:24])[0]
    hdlr = dict(boxes(k[b'mdia']))[b'hdlr'][8:12].decode()
    refs = [i for _, r in boxes(k.get(b'tref', b'')) for i in struct.unpack('>%dI' % (len(r) // 4), r)]
    out.append(f"{tid}:{hdlr}:{h[3]}:{','.join(map(str, refs))}")
print(' '.join(out), f"{movie:.1f}")
PY
}
# iPhone Slo-mo: 240 fps is accepted. Variable frame rate: 1 s at 240 fps then
# 2 s at 60 fps averages 120 fps (level 4.2 at 720p); the H.264 level must
# cover the 240 fps part (5.1).
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=1280x720:rate=240 -t 3 -vf "select='lt(t,1)+not(mod(n,4))'" -fps_mode vfr -c:v libx264 "${tags[@]}" -threads 1 "$tmp/slomo.mov"
check "$tmp/slomo.mov"
level=$(ffprobe -v error -select_streams v:0 -show_entries stream=level -of csv=p=0 "$tmp/out.mp4")
test "$level" = 51 || { echo "VFR 240/60 fps case: H.264 level $level, expected 51" >&2; exit 1; }
# Apple writers end atom lists with a 32-bit zero terminator (QuickTime File
# Format). Such a movie converts like the plain one ("Truncated MP4 box" before).
python3 tests/media/qt_terminators.py "$tmp/in.mov" "$tmp/qt.mov"
check "$tmp/qt.mov"
grep -q "HDR (HLG, BT.2020) converted" "$tmp/info.txt"
# Decoded at 30 fps, presented at 240 fps (signed composition offsets): the
# output follows presentation timing, so its level must cover 240 fps (5.1 at 720p).
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=1280x720:rate=240 -t 0.5 -c:v libx264 -bf 0 "${tags[@]}" -video_track_timescale 2400 -threads 1 "$tmp/fast.mp4"
python3 tests/media/retime.py "$tmp/fast.mp4" "$tmp/retimed.mp4" 80 10
node tests/video-smoke.mjs "$tmp/retimed.mp4" "$tmp/out.mp4" > "$tmp/info.txt"
ffmpeg -nostdin -y -v error -xerror -i "$tmp/out.mp4" -f null - 2>&1 | { grep -v "non monotonically\|repeated" || true; }
level=$(ffprobe -v error -select_streams v:0 -show_entries stream=level -of csv=p=0 "$tmp/out.mp4")
test "$level" = 51 || { echo "decode 30 / present 240 fps case: H.264 level $level, expected 51" >&2; exit 1; }
# A final sample with a zero decode duration (some phone muxers): repaired within
# the declared length, or, when the headers leave no room, with the duration
# headers and the edit list grown to match. Either way every frame plays.
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=96x64:rate=12 -t 1 -c:v libx264 "${tags[@]}" -threads 1 "$tmp/whole.mp4"
# Muxers differ on whether mdhd includes the encoder delay; both shapes run
# (the second with mdhd one frame longer than its samples).
cp "$tmp/whole.mp4" "$tmp/whole0.mp4"
python3 - "$tmp/whole0.mp4" "$tmp/whole1.mp4" <<'PY'
import struct, sys
b = bytearray(open(sys.argv[1], 'rb').read())
m, s = b.find(b'mdhd'), b.find(b'stts')
assert b[m + 4] == 0 and struct.unpack('>I', b[s + 8:s + 12])[0] == 1
n, d = struct.unpack('>II', b[s + 12:s + 20])
b[m + 20:m + 24] = struct.pack('>I', n * d + d)
open(sys.argv[2], 'wb').write(b)
PY
for shape in 0 1; do for mode in "" --short-headers; do
  python3 tests/media/zero_final.py "$tmp/whole$shape.mp4" "$tmp/zero.mp4" $mode
  check "$tmp/zero.mp4"
  python3 - "$tmp/out.mp4" <<'PY'
import struct, sys
b = open(sys.argv[1], 'rb').read()
def find(p, end, path):
    while p < end:
        size, kind = struct.unpack('>I4s', b[p:p + 8])
        if kind == path[0]:
            return p if len(path) == 1 else find(p + 8, p + size, path[1:])
        p += size
    raise SystemExit('missing ' + path[0].decode())
trak = [b'moov', b'trak']
mvhd, tkhd, mdhd = find(0, len(b), [b'moov', b'mvhd']), find(0, len(b), trak + [b'tkhd']), find(0, len(b), trak + [b'mdia', b'mdhd'])
stts = find(0, len(b), trak + [b'mdia', b'minf', b'stbl', b'stts'])
runs = struct.unpack('>I', b[stts + 12:stts + 16])[0]
samples = sum(n * d for n, d in (struct.unpack('>II', b[stts + 16 + 8 * k:stts + 24 + 8 * k]) for k in range(runs)))
media_scale, media = struct.unpack('>II', b[mdhd + 20:mdhd + 28])
movie_scale, movie = struct.unpack('>II', b[mvhd + 20:mvhd + 28])
track = struct.unpack('>I', b[tkhd + 28:tkhd + 32])[0]
assert media == samples, ('mdhd', media, 'samples', samples)
# Presentation timeline: decode times plus composition offsets.
dur = [d for n, d in (struct.unpack('>II', b[stts + 16 + 8 * k:stts + 24 + 8 * k]) for k in range(runs)) for _ in range(n)]
pts, t = [], 0
for d in dur:
    pts.append(t); t += d
try:
    ctts = find(0, len(b), trak + [b'mdia', b'minf', b'stbl', b'ctts'])
    signed, k = b[ctts + 8] == 1, 0
    for e in range(struct.unpack('>I', b[ctts + 12:ctts + 16])[0]):
        n, o = struct.unpack('>I' + ('i' if signed else 'I'), b[ctts + 16 + 8 * e:ctts + 24 + 8 * e])
        for i in range(k, k + n):
            pts[i] += o
        k += n
except SystemExit:
    pass
assert all(dur), ('zero duration left', dur)
# The last presented frame must be shown at least for a usual frame duration
# (its own may be longer when the duration header left extra room).
last = max(range(len(pts)), key=pts.__getitem__)
end = pts[last] + min(dur[last], sorted(dur)[len(dur) // 2])
# An edit list may legitimately shorten playback (here it skips the encoder
# delay and may trim the end), so the track duration is checked against what
# the edits play, not against the media duration: every frame must start
# inside the played range and the last one must be shown (see above), within
# one movie tick of rounding.
if b.find(b'elst') > 0:
    elst = find(0, len(b), trak + [b'edts', b'elst'])
    edits = [struct.unpack('>Ii', b[elst + 16 + 12 * k:elst + 24 + 12 * k]) for k in range(struct.unpack('>I', b[elst + 12:elst + 16])[0])]
    played = [(start, start + seg * media_scale // movie_scale) for seg, start in edits if start >= 0]
    assert sum(seg for seg, _ in edits) == track, ('elst', edits, 'tkhd', track)
    for p in pts:
        assert any(a <= p < z for a, z in played), ('frame outside the edits', p, played)
    assert played[-1][1] + media_scale // movie_scale + 1 >= end, ('last frame cut', played, 'needed until', end)
else:
    assert track * media_scale >= end * movie_scale - media_scale, ('tkhd', track, 'needed until', end)
assert movie >= track, ('mvhd', movie, 'tkhd', track)
PY
  ffprobe -v error -show_entries format=duration -of csv=p=0 "$tmp/out.mp4" | awk '$1 < 0.999 {print "zero final duration case: movie lasts " $1 " s" > "/dev/stderr"; exit 1}'
done; done
# A real out-of-memory abort is recognised as one.
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=1920x1080:rate=30 -t 0.2 -c:v libx264 "${tags[@]}" -threads 1 "$tmp/hd.mov"
node tests/oom-smoke.mjs "$tmp/hd.mov"
# Lenient conversions: what cannot be carried is left out with a note, and the result stays consistent.
convert_only() { node tests/video-smoke.mjs "$1" "$tmp/out.mp4" > "$tmp/info.txt"; ffmpeg -nostdin -y -v error -xerror -i "$tmp/out.mp4" -f null -; }
# QuickTime PCM audio (3 s, longer than the 1 s video): dropped, flagged as lost, movie duration follows the video.
ffmpeg -nostdin -y -v error -f lavfi -t 1 -i testsrc2=size=96x64:rate=12 -f lavfi -t 3 -i sine=frequency=440:sample_rate=48000 -map 0 -map 1 -c:v libx264 "${tags[@]}" -c:a pcm_s16le -threads 1 "$tmp/pcm.mov"
convert_only "$tmp/pcm.mov"
grep -q "losses: \[ 'audio' \]" "$tmp/info.txt"
grep -q "NO AUDIO" "$tmp/info.txt"
test -z "$(ffprobe -v error -select_streams a -show_entries stream=index -of csv=p=0 "$tmp/out.mp4")"
read -r -a got <<< "$(tracks "$tmp/out.mp4")"
test "${#got[@]}" = 2 && test "${got[1]}" = 1.0 || { echo "PCM case: unexpected tracks/duration: ${got[*]}" >&2; exit 1; }
# Two camera angles, each with its own timecode track: the second angle and its timecode go; no dangling reference.
ffmpeg -nostdin -y -v error -f lavfi -i testsrc2=size=96x64:rate=12 -f lavfi -i testsrc=size=96x64:rate=12 "${src[@]:4}" -map 0 -map 1 -map 2 -c:v libx264 "${tags[@]}" -c:a aac -metadata:s:v:0 timecode=01:00:00:00 -metadata:s:v:1 timecode=02:00:00:00 -threads 1 "$tmp/angles.mov"
convert_only "$tmp/angles.mov"
grep -q "additional disabled video track" "$tmp/info.txt"
grep -q "losses: \[ 'video' \]" "$tmp/info.txt"
test "$(tracks "$tmp/out.mp4")" = "1:vide:3:4 3:soun:3: 4:tmcd:2: 1.0" || { echo "angles case: $(tracks "$tmp/out.mp4")" >&2; exit 1; }
# AAC kept, PCM left out: a partial audio loss, still reported.
ffmpeg -nostdin -y -v error "${src[@]}" -f lavfi -t 1 -i sine=frequency=880:sample_rate=48000 -map 0 -map 1 -map 2 -c:v libx264 "${tags[@]}" -c:a:0 aac -c:a:1 pcm_s16le -t 1 -threads 1 "$tmp/mixed.mov"
convert_only "$tmp/mixed.mov"
grep -q "losses: \[ 'audio_partial' \]" "$tmp/info.txt"
test "$(ffprobe -v error -select_streams a -show_entries stream=codec_name -of csv=p=0 "$tmp/out.mp4")" = aac
# Only a disabled video track: it is converted and enabled in the new file.
ffmpeg -nostdin -y -v error "${src[@]}" -c:v libx264 "${tags[@]}" -c:a aac -threads 1 "$tmp/disabled.mp4"
python3 - "$tmp/disabled.mp4" <<'PY'
import sys
p = sys.argv[1]; d = bytearray(open(p, 'rb').read())
i = d.index(b'tkhd'); d[i + 7] &= ~1 & 0xff  # first track (video): clear "enabled"
open(p, 'wb').write(d)
PY
check "$tmp/disabled.mp4"
grep -q "enabled in the new file" "$tmp/info.txt"
tracks "$tmp/out.mp4" | grep -q "^1:vide:3:" || { echo "disabled case: $(tracks "$tmp/out.mp4")" >&2; exit 1; }
# An MP4 without a file name extension is still recognized by content.
cp "$tmp/disabled.mp4" "$tmp/noextension"
node tests/video-smoke.mjs "$tmp/noextension" "$tmp/out.mp4" > /dev/null
echo "Video verification: H.264/HEVC, iPhone HLG MOV with timecode, VFR B-frames, fast start, interleaving, audio identity, dropped PCM audio, partial audio loss, second angle with timecode, disabled track, extension-less file, 240 fps VFR level, QuickTime terminators, presentation-timed level, zero final duration (header repair), out-of-memory detection passed"
