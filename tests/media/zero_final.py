"""Give the final video sample of an MP4 made by FFmpeg (one video track,
moov after mdat, one `stts` run) a decode duration of 0, as some phone
muxers write. With --short-headers the duration headers also stop at the
previous sample: `mdhd`, `tkhd`, `mvhd` and the last edit of the edit list,
so they leave no room for the final sample.

    python3 zero_final.py IN OUT [--short-headers]
"""
import struct, sys

def boxes(b, p, end):
    while p < end:
        size, kind = struct.unpack('>I4s', b[p:p + 8])
        yield p, size, kind
        p += size

def find(b, p, end, path):
    for at, size, kind in boxes(b, p, end):
        if kind == path[0]:
            return [(at, size)] + ([] if len(path) == 1 else find(b, at + 8, at + size, path[1:]))
    return None

def duration(b, at, v0, v1):
    return struct.unpack('>Q', b[at + 8 + v1:at + 16 + v1])[0] if b[at + 8] == 1 else struct.unpack('>I', b[at + 8 + v0:at + 12 + v0])[0]

def set_duration(b, at, v0, v1, d):
    if b[at + 8] == 1: struct.pack_into('>Q', b, at + 8 + v1, d)
    else: struct.pack_into('>I', b, at + 8 + v0, d)

src, dst, short = sys.argv[1], sys.argv[2], '--short-headers' in sys.argv[3:]
b = bytearray(open(src, 'rb').read())
assert find(b, 0, len(b), [b'mdat'])[0][0] < find(b, 0, len(b), [b'moov'])[0][0], 'moov must follow mdat'
chain = find(b, 0, len(b), [b'moov', b'trak', b'mdia', b'minf', b'stbl', b'stts'])
at, size = chain[-1]
runs = struct.unpack('>I', b[at + 12:at + 16])[0]
assert runs == 1, 'expected one stts run'
n, d = struct.unpack('>II', b[at + 16:at + 24])
if short:
    mvhd = find(b, 0, len(b), [b'moov', b'mvhd'])[-1][0]
    tkhd = find(b, 0, len(b), [b'moov', b'trak', b'tkhd'])[-1][0]
    mdhd = find(b, 0, len(b), [b'moov', b'trak', b'mdia', b'mdhd'])[-1][0]
    assert b[mvhd + 8] == 0 and b[mdhd + 8] == 0, 'version 0 headers expected'
    media_scale = struct.unpack('>I', b[mdhd + 20:mdhd + 24])[0]
    movie_scale = struct.unpack('>I', b[mvhd + 20:mvhd + 24])[0]
    cut = d * movie_scale // media_scale
    set_duration(b, mdhd, 16, 24, duration(b, mdhd, 16, 24) - d)
    for box in (tkhd, mvhd):
        v0, v1 = (20, 28) if box == tkhd else (16, 24)
        set_duration(b, box, v0, v1, duration(b, box, v0, v1) - cut)
    elst = find(b, 0, len(b), [b'moov', b'trak', b'edts', b'elst'])
    if elst:
        e = elst[-1][0]
        count = struct.unpack('>I', b[e + 12:e + 16])[0]
        width = 20 if b[e + 8] == 1 else 12
        last = e + 16 + (count - 1) * width
        if width == 12: struct.pack_into('>I', b, last, struct.unpack('>I', b[last:last + 4])[0] - cut)
        else: struct.pack_into('>Q', b, last, struct.unpack('>Q', b[last:last + 8])[0] - cut)
stts = struct.pack('>I4s4xIIIII', 32, b'stts', 2, n - 1, d, 1, 0)
grow = len(stts) - size
b[at:at + size] = stts
for a, s in chain[:-1]:
    struct.pack_into('>I', b, a, s + grow)
open(dst, 'wb').write(b)
