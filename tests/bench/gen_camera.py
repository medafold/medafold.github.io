"""Camera-sized test images for peak-memory measurement (test-only).

usage: python3 -I tests/bench/gen_camera.py SKIMAGE_DATA_DIR OUT_DIR

Builds 12, 24 and 48 MP images by upscaling and tiling public scikit-image
photographs, adds mild sensor-like noise, and saves them as baseline
4:2:0 JPEG q92 with an EXIF orientation tag (as phones write) and, for
12 MP, as an RGB PNG. They are synthetic: memory and latency are
meaningful, savings are not real-world expectations.
"""
import os, random, sys
from PIL import Image

src, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
tiles = [Image.open(os.path.join(src, n)).convert("RGB") for n in ("astronaut.png", "coffee.png", "chelsea.png", "motorcycle_left.png", "rocket.jpg", "retina.jpg")]
SIZES = {"12mp": (4000, 3000), "24mp": (6000, 4000), "48mp": (8000, 6000)}
rnd = random.Random(7)
noise_tile = Image.effect_noise((512, 512), 12).convert("RGB")
for name, (w, h) in SIZES.items():
    im = Image.new("RGB", (w, h))
    tw, th = w // 3, h // 2
    for i in range(6):
        t = tiles[i].resize((tw, th), Image.LANCZOS)
        im.paste(t, ((i % 3) * tw, (i // 3) * th))
    noise = Image.new("RGB", (w, h))
    for y in range(0, h, 512):
        for x in range(0, w, 512):
            noise.paste(noise_tile.rotate(rnd.choice((0, 90, 180, 270))), (x, y))
    im = Image.blend(im, noise, 0.04)
    exif = Image.Exif(); exif[0x0112] = 6; exif[0x010F] = "synthetic"
    im.save(os.path.join(out, f"camera-{name}.jpg"), quality=92, subsampling=2, exif=exif.tobytes())
    if name == "12mp":
        im.save(os.path.join(out, f"camera-{name}.png"), compress_level=6)
for n in sorted(os.listdir(out)):
    print(n, os.path.getsize(os.path.join(out, n)))
