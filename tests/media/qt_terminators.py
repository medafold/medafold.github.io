"""End the child-atom lists of a movie with QuickTime's 32-bit zero
terminator, as Apple writers do: the containers on the way to each track's
sample table, `udta`, and the extension list of every video sample
description (after `avcC`/`hvcC`, `colr`, `pasp`). The movie must follow the
media data (FFmpeg's default), so no chunk offset moves.

    python3 qt_terminators.py IN OUT
"""
import struct, sys

CONTAINERS = {b'moov', b'trak', b'mdia', b'minf', b'stbl', b'edts', b'udta', b'dinf'}
VIDEO = {b'avc1', b'avc3', b'hvc1', b'hev1'}
TERMINATOR = b'\0\0\0\0'

def children(b):
    out, p = [], 0
    while p < len(b):
        size, kind = struct.unpack('>I4s', b[p:p + 8])
        assert size >= 8, 'unsupported box layout'
        out.append((kind, b[p + 8:p + size]))
        p += size
    return out

def box(kind, payload):
    return struct.pack('>I4s', len(payload) + 8, kind) + payload

def rebuild(kind, payload):
    if kind in CONTAINERS:
        return box(kind, b''.join(rebuild(k, v) for k, v in children(payload)) + TERMINATOR)
    if kind == b'stsd':
        return box(kind, payload[:8] + b''.join(rebuild(k, v) for k, v in children(payload[8:])))
    if kind in VIDEO:
        return box(kind, payload[:78] + b''.join(box(k, v) for k, v in children(payload[78:])) + TERMINATOR)
    return box(kind, payload)

data = open(sys.argv[1], 'rb').read()
top = children(data)
kinds = [k for k, _ in top]
assert kinds.index(b'mdat') < kinds.index(b'moov'), 'moov must follow mdat'
open(sys.argv[2], 'wb').write(b''.join(rebuild(k, v) if k == b'moov' else box(k, v) for k, v in top))
