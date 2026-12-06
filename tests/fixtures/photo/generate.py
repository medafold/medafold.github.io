"""Regenerate the committed photo fixtures (test-only; needs Pillow for the
JPEG files). Source: scikit-image 0.26 `astronaut.png` (NASA, public domain)
and `camera.png` (scikit-image, public domain dedication); PNG fixtures are
synthetic and built with the standard library only.
usage: python3 generate.py PATH/TO/skimage/data"""
import struct, sys, zlib, pathlib
here = pathlib.Path(__file__).parent
def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
def png(name, w, h, depth, ctype, rows, extra=b'', level=1, plte=b''):
    raw = b''.join(b'\0' + r for r in rows)
    data = (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, depth, ctype, 0, 0, 0)) + extra + plte
            + chunk(b'IDAT', zlib.compress(raw, level)) + chunk(b'IEND', b''))
    (here / name).write_bytes(data)
# 8-bit RGB gradient with text metadata, fast deflate.
png('rgb8-fast.png', 96, 64, 8, 2, [bytes(v for x in range(96) for v in ((x * 5 + y) & 255, (y * 3) & 255, (x ^ y) & 255)) for y in range(64)],
    extra=chunk(b'tEXt', b'Comment\0Medafold synthetic fixture') + chunk(b'gAMA', struct.pack('>I', 45455)) + chunk(b'sRGB', b'\0'))
# 16-bit RGBA with hidden colour under transparent pixels.
png('rgba16.png', 48, 40, 16, 6, [b''.join(struct.pack('>HHHH', x * 1300, y * 1600, (x * y * 37) & 0xffff, 0 if (x + y) % 5 == 0 else 65535 - x * 900) for x in range(48)) for y in range(40)])
# Palette with tRNS.
pal = b''.join(bytes((i * 16, 255 - i * 16, (i * 40) & 255)) for i in range(16))
png('palette-trns.png', 64, 32, 4, 3, [bytes(((x + y) % 16) << 4 | ((x * 3 + y) % 16) for x in range(32)) for y in range(32)],
    plte=chunk(b'PLTE', pal) + chunk(b'tRNS', bytes(range(0, 256, 16))))
if len(sys.argv) > 1:
    from PIL import Image
    d = pathlib.Path(sys.argv[1])
    a = Image.open(d / 'astronaut.png').convert('RGB').crop((96, 32, 256, 152))
    a.save(here / 'std-420.jpg', quality=85, optimize=False, subsampling=2)
    a.save(here / 'std-444-restart.jpg', quality=90, optimize=False, subsampling=0, restart_marker_blocks=4)
    a.save(here / 'optimized.jpg', quality=85, optimize=True)
    a.save(here / 'progressive.jpg', quality=85, progressive=True)
    Image.open(d / 'camera.png').convert('L').crop((128, 64, 288, 184)).save(here / 'gray.jpg', quality=88, optimize=False)
    b = (here / 'std-420.jpg').read_bytes(); (here / 'truncated.jpg').write_bytes(b[:len(b) // 2])
