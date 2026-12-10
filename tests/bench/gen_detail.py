"""Engineering-detail validation pairs (test-only; needs Pillow >= 10.1).

usage: python3 -I tests/bench/gen_detail.py SKIMAGE_DATA_DIR OUT_DIR

Each case is a pair of lossless PNGs that differ only by one small, faint
feature an inspection photo may need to keep: the image WITH the feature, the
same image WITHOUT it, and the feature's bounding box. examples/detail_retention.rs
compresses both with the production JPEG encoder and measures how much of the
feature survives (projection of the decoded difference onto the original
difference inside the box), next to each fidelity policy's verdict on the
image with the feature. Writes OUT_DIR/manifest.csv:
id,kind,with,without,x0,y0,x1,y1
All content is deterministic (fixed seeds, Pillow's built-in font, public
scikit-image photographs).
"""
import os, random, sys
from PIL import Image, ImageDraw, ImageFilter, ImageFont

sk, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
rows = []


def photo(name, scale=1):
    im = Image.open(os.path.join(sk, name + ".png")).convert("RGB")
    if scale != 1:
        im = im.resize((im.width * scale, im.height * scale), Image.LANCZOS)
    return im


def noisy(im, amount, seed):
    rnd = random.Random(seed)
    n = Image.effect_noise((256, 256), 64).convert("RGB")
    layer = Image.new("RGB", im.size)
    for y in range(0, im.size[1], 256):
        for x in range(0, im.size[0], 256):
            layer.paste(n.rotate(rnd.choice((0, 90, 180, 270))), (x, y))
    return Image.blend(im, layer, amount)


def add(base, draw_fn, kind, name, pad=4):
    """draw_fn(draw) paints the feature; returns its bbox (x0, y0, x1, y1)."""
    w = base.copy()
    box = draw_fn(ImageDraw.Draw(w), w)
    x0, y0, x1, y1 = box
    box = (max(0, x0 - pad), max(0, y0 - pad), min(base.width, x1 + pad), min(base.height, y1 + pad))
    pw, pwo = os.path.join(out, name + "-with.png"), os.path.join(out, name + "-without.png")
    w.save(pw, compress_level=1)
    base.save(pwo, compress_level=1)
    rows.append((name, kind, pw, pwo) + tuple(str(v) for v in box))


def shade(im, xy, delta):
    """Colour `delta` code values darker (negative) or lighter than the pixel at xy."""
    p = im.getpixel(xy)
    return tuple(max(0, min(255, c + delta)) for c in p)


def polyline(seed, x, y, n, step, jitter):
    rnd = random.Random(seed)
    pts = [(x, y)]
    for _ in range(n):
        x += step
        y += rnd.randint(-jitter, jitter)
        pts.append((x, y))
    return pts


def bbox(pts):
    xs, ys = [p[0] for p in pts], [p[1] for p in pts]
    return (min(xs), min(ys), max(xs) + 1, max(ys) + 1)


# 1-2. Hairline crack, 1 px, on concrete-like texture (gravel, brick), low contrast.
for tex, delta in (("gravel", -18), ("brick", -14)):
    base = noisy(photo(tex, 2), 0.03, 1)

    def crack(d, im, delta=delta):
        pts = polyline(7, 120, 300, 60, 7, 3)
        d.line(pts, fill=shade(im, pts[0], delta), width=1)
        return bbox(pts)
    add(base, crack, "crack", f"crack-{tex}")

# 3. Fine scratch on brushed metal: horizontal streak texture, +10 levels.
rnd = random.Random(3)
metal = Image.new("L", (1024, 768))
px = metal.load()
for y in range(768):
    v = 150 + rnd.randint(-6, 6)
    for x in range(1024):
        px[x, y] = max(0, min(255, v + rnd.randint(-3, 3)))
metal = metal.filter(ImageFilter.BoxBlur(1)).convert("RGB")
metal = Image.merge("RGB", (metal.getchannel(0), metal.getchannel(1).point(lambda v: v + 4), metal.getchannel(2).point(lambda v: v + 10)))


def scratch(d, im):
    pts = [(200, 500), (820, 260)]
    d.line(pts, fill=shade(im, (500, 380), 10), width=1)
    return bbox(pts)
add(metal, scratch, "scratch", "scratch-metal")

# 4-5. Small serial number and measurement label on a photograph.
font9, font10 = ImageFont.load_default(size=9), ImageFont.load_default(size=10)
base = photo("motorcycle_left")


def serial(d, im):
    d.text((300, 380), "SN 4471-0932-B  LOT 17", fill=shade(im, (300, 385), -45), font=font9)
    return (300, 378, 430, 392)
add(base, serial, "label", "serial-photo")
base = noisy(photo("coffee", 2), 0.03, 4)


def label(d, im):
    d.text((520, 260), "Ø12.05 ±0.02  R2.5", fill=(25, 25, 25), font=font10)
    return (520, 258, 640, 274)
add(base, label, "label", "label-noisy-photo")

# 6. Fine coloured wiring (1 px) over a dark, noisy cabinet.
cab = noisy(Image.new("RGB", (1024, 768), (38, 40, 44)), 0.05, 6)


def wires(d, im):
    pts_all = []
    for i, col in enumerate(((170, 40, 40), (40, 70, 170), (40, 140, 60), (170, 150, 40))):
        pts = polyline(20 + i, 100, 200 + 40 * i, 100, 8, 2)
        d.line(pts, fill=col, width=1)
        pts_all += pts
    return bbox(pts_all)
add(cab, wires, "wiring", "wiring-dark")

# 7. Isolated small defect (3x3 px pit, -30 levels) in a 12 MP noisy photo.
big = noisy(photo("astronaut", 8), 0.03, 7).crop((0, 0, 4000, 3000))


def pit(d, im):
    x, y = 2600, 1700
    d.rectangle((x, y, x + 2, y + 2), fill=shade(im, (x, y), -30))
    return (x, y, x + 3, y + 3)
add(big, pit, "isolated", "pit-12mp")

# 8. Subtle detail in a dark region: 6-level text and a 1 px line at code values ~20.
dark = noisy(Image.new("RGB", (1024, 768), (20, 21, 23)), 0.02, 8)


def dark_detail(d, im):
    d.text((300, 300), "CRACK 0.1 mm", fill=(27, 28, 30), font=ImageFont.load_default(size=14))
    d.line([(300, 330), (700, 334)], fill=(28, 29, 31), width=1)
    return (300, 298, 700, 336)
add(dark, dark_detail, "dark", "dark-detail")

with open(os.path.join(out, "manifest.csv"), "w") as m:
    m.write("id,kind,with,without,x0,y0,x1,y1\n")
    for r in rows:
        m.write(",".join(r) + "\n")
print(len(rows))
