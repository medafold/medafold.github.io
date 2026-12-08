"""Guard-calibration image set (test-only; needs Pillow >= 10.1).

usage: python3 -I tests/bench/gen_calibration.py SKIMAGE_DATA_DIR OUT_DIR

Writes lossless PNG references and OUT_DIR/manifest.csv (id,category,path) for
examples/guard_calibration.rs. Categories:
  photo       pristine scikit-image photographs and textures
  camera      photographs upscaled 2x with sensor-like noise, saved as PNG,
              and the same images after a phone-like 4:2:0 q92 JPEG round
              trip (the reference a same-size re-encode is compared against)
  text        fine text at 9-16 px: dark/grey on light, coloured on coloured,
              light on dark, plus scikit-image text/page scans
  drawing     1 px lines, hatching, circles, dimension labels, chessboards
  gradient    smooth linear/radial/sky gradients (banding risk), with and
              without mild dither noise
  screenshot  flat UI colours with small labels and icons
All synthetic content is deterministic (fixed seeds, Pillow's built-in font).
"""
import io, math, os, random, sys
from PIL import Image, ImageDraw, ImageFont

sk, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
rows = []


def save(im, name, cat):
    p = os.path.join(out, name + ".png")
    im.convert("RGB").save(p, compress_level=1)
    rows.append((name, cat, p))


def font(size):
    return ImageFont.load_default(size=size)


def noisy(im, amount, seed):
    rnd = random.Random(seed)
    n = Image.effect_noise((256, 256), 64).convert("RGB")
    layer = Image.new("RGB", im.size)
    for y in range(0, im.size[1], 256):
        for x in range(0, im.size[0], 256):
            layer.paste(n.rotate(rnd.choice((0, 90, 180, 270))), (x, y))
    # Same model as gen_camera.py: a small blend towards a noise field.
    return Image.blend(im, layer, amount)


def jpeg_roundtrip(im, q=92):
    b = io.BytesIO()
    im.save(b, "JPEG", quality=q, subsampling=2)
    return Image.open(io.BytesIO(b.getvalue())).convert("RGB")


# photo: pristine photographs and textures
for n in ("astronaut", "coffee", "chelsea", "motorcycle_left", "brick", "grass", "gravel", "camera", "coins", "moon"):
    save(Image.open(os.path.join(sk, n + ".png")).convert("RGB"), "photo-" + n, "photo")

# camera: 2x upscale + sensor-like noise, pristine and after a phone JPEG
for i, n in enumerate(("astronaut", "coffee", "chelsea", "motorcycle_left")):
    im = Image.open(os.path.join(sk, n + ".png")).convert("RGB")
    im = im.resize((im.width * 2, im.height * 2), Image.LANCZOS)
    for amount, tag in ((0.03, "low"), (0.07, "high")):
        nz = noisy(im, amount, 10 * i + (1 if tag == "high" else 0))
        save(nz, f"camera-{n}-noise{tag}", "camera")
        save(jpeg_roundtrip(nz), f"camera-{n}-noise{tag}-jpeg92", "camera")

# text
for spec in (("dark", (255, 255, 255), (20, 20, 20)), ("grey", (250, 250, 245), (90, 90, 90)),
             ("colour", (235, 240, 255), (200, 30, 30)), ("inverse", (25, 30, 40), (230, 230, 230))):
    tag, bg, fg = spec
    im = Image.new("RGB", (1024, 768), bg)
    d = ImageDraw.Draw(im)
    y = 8
    rnd = random.Random(hash(tag) % 1000)
    words = "measurement tolerance 0.05 mm Ø12 H7 R2.5 section A-A scale 1:20 torque 35 Nm rev C".split()
    for size in (9, 10, 11, 12, 14, 16):
        for _ in range(5):
            line = " ".join(rnd.choice(words) for _ in range(14))
            d.text((8, y), line, fill=fg, font=font(size))
            y += size + 6
    save(im, "text-" + tag, "text")
for n in ("text", "page"):
    save(Image.open(os.path.join(sk, n + ".png")).convert("RGB"), "text-sk-" + n, "text")

# drawing
im = Image.new("RGB", (1024, 768), (255, 255, 255))
d = ImageDraw.Draw(im)
for x in range(0, 1024, 16):
    d.line([(x, 0), (x, 767)], fill=(200, 215, 230))
for y in range(0, 768, 16):
    d.line([(0, y), (1023, y)], fill=(200, 215, 230))
d.rectangle([100, 100, 500, 400], outline=(0, 0, 0), width=1)
for k in range(0, 300, 6):
    d.line([(100 + k, 400), (100 + k + 100, 300)], fill=(60, 60, 60))
d.ellipse([600, 150, 900, 450], outline=(0, 0, 160), width=1)
d.ellipse([700, 250, 800, 350], outline=(0, 0, 160), width=2)
for k in range(12):
    a = k * math.pi / 6
    d.line([(750, 300), (750 + 150 * math.cos(a), 300 + 150 * math.sin(a))], fill=(160, 0, 0))
d.line([(100, 450), (500, 450)], fill=(0, 0, 0)); d.text((270, 455), "400.00 ±0.05", fill=(0, 0, 0), font=font(11))
d.line([(600, 500), (900, 500)], fill=(0, 0, 0)); d.text((700, 505), "Ø300 H7", fill=(0, 0, 0), font=font(11))
for i in range(40):
    d.text((20 + (i % 8) * 120, 560 + (i // 8) * 18), f"P{i:02d} x={i*3.25:.2f}", fill=(0, 0, 0), font=font(10))
save(im, "drawing-cad", "drawing")
im = Image.new("RGB", (768, 768), (255, 255, 255))
d = ImageDraw.Draw(im)
for k in range(0, 768, 3):
    d.line([(k, 0), (767 - k, 767)], fill=(0, 0, 0))
save(im, "drawing-moire", "drawing")
for n in ("chessboard_RGB", "logo", "phantom", "color"):
    save(Image.open(os.path.join(sk, n + ".png")).convert("RGB"), "drawing-sk-" + n, "drawing")

# gradient
w, h = 1024, 768
lin = Image.linear_gradient("L").resize((w, h))
save(Image.merge("RGB", (lin, lin.transpose(Image.FLIP_LEFT_RIGHT), Image.new("L", (w, h), 140))), "gradient-linear", "gradient")
rad = Image.radial_gradient("L").resize((w, h))
save(Image.merge("RGB", (rad, rad, rad)), "gradient-radial", "gradient")
sky = Image.new("RGB", (w, h))
px = sky.load()
for y in range(h):
    t = y / (h - 1)
    c = (int(70 + 120 * t), int(120 + 90 * t), int(200 + 40 * t))
    for x in range(w):
        px[x, y] = c
save(sky, "gradient-sky", "gradient")
save(noisy(sky, 0.02, 99), "gradient-sky-dither", "gradient")
save(jpeg_roundtrip(noisy(sky, 0.02, 98)), "gradient-sky-dither-jpeg92", "gradient")

# screenshot
im = Image.new("RGB", (1024, 768), (245, 246, 248))
d = ImageDraw.Draw(im)
d.rectangle([0, 0, 1023, 40], fill=(32, 92, 180))
d.text((12, 12), "Inspection report — line 4 — batch 2291", fill=(255, 255, 255), font=font(14))
rnd = random.Random(5)
for r in range(24):
    y = 60 + r * 28
    d.rectangle([10, y, 1013, y + 24], fill=(255, 255, 255) if r % 2 else (236, 240, 246))
    for c in range(6):
        d.text((20 + c * 165, y + 6), f"{rnd.random()*100:7.3f} {'OK' if rnd.random() > .1 else 'NG'}", fill=(30, 30, 30) if c else (180, 0, 0), font=font(11))
for k in range(8):
    d.ellipse([900 + (k % 2) * 40, 60 + k * 30, 920 + (k % 2) * 40, 80 + k * 30], fill=(rnd.randrange(256), rnd.randrange(256), rnd.randrange(256)))
save(im, "screenshot-table", "screenshot")

with open(os.path.join(out, "manifest.csv"), "w") as m:
    m.write("id,category,path\n")
    for r in rows:
        m.write(",".join(r) + "\n")
print(len(rows))
