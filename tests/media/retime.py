"""Rewrite the video timing of an MP4 made by FFmpeg (one video track, no
B-frames, moov after mdat): every sample is decoded `decode` ticks apart and
presented `present` ticks apart, through version-1 (signed) composition
offsets. With decode > present this is a clip decoded at a low rate but
presented at a high one, which FFmpeg's muxers do not write on their own.

    python3 retime.py IN OUT DECODE_TICKS PRESENT_TICKS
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
    raise SystemExit('missing ' + path[0].decode())

src, dst, decode, present = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
b = bytearray(open(src, 'rb').read())
chain = find(b, 0, len(b), [b'moov', b'trak', b'mdia', b'minf', b'stbl', b'stts'])
stts_at, stts_size = chain[-1]
n = sum(struct.unpack('>I', b[stts_at + 16 + 8 * k:stts_at + 20 + 8 * k])[0] for k in range(struct.unpack('>I', b[stts_at + 12:stts_at + 16])[0]))
assert b'ctts' not in b[chain[-2][0]:chain[-2][0] + chain[-2][1]], 'input already has composition offsets'
assert find(b, 0, len(b), [b'mdat'])[0][0] < chain[0][0], 'moov must follow mdat'
stts = struct.pack('>I4s4xIII', 24, b'stts', 1, n, decode)
ctts = struct.pack('>I4sI', 16 + 8 * n, b'ctts', 1 << 24) + struct.pack('>I', n) + b''.join(struct.pack('>Ii', 1, (present - decode) * i) for i in range(n))
new = stts + ctts
grow = len(new) - stts_size
b[stts_at:stts_at + stts_size] = new
for at, size in chain[:-1]:
    struct.pack_into('>I', b, at, size + grow)
open(dst, 'wb').write(b)
