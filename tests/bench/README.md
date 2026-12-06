# Photo optimizer benchmark

Test-only tooling; nothing here ships in the web build or is a runtime dependency.

## Reproduce

```bash
# 1. Corpus (needs Pillow; sources are public test images, see corpus-manifest.csv)
python3 -I tests/bench/gen_corpus.py WORK SKIMAGE_DATA_DIR GO_DIR
# 2. Native release, 1 warm-up + 3 measured runs per file/profile, one child process per row (peak RSS = VmHWM)
cargo run --release --example photo_benchmark -- WORK/corpus/manifest.csv WORK/native detail,balanced,small
python3 -I tests/bench/summarize.py WORK/native.jsonl
# 3. Production WASM (after scripts/build.sh); repeat with a baseline dist/ for comparison
node tests/bench/wasm_bench.mjs "$PWD/dist" WORK/corpus/manifest.csv WORK/wasm.jsonl detail
# 4. Peak WASM memory on camera-sized images (fresh process per image/engine/profile)
python3 -I tests/bench/gen_camera.py SKIMAGE_DATA_DIR WORK/camera
node tests/bench/wasm_memory.mjs "$PWD/dist" WORK/camera/camera-48mp.jpg balanced
```

`photo_benchmark` writes `native.csv` / `native.jsonl` with the columns required by the plan
(`id, category, source_sha256, …, independent_decode_ok, notes, platform, build_profile`).
`effective_retained_bytes` is the original size for a retained original and the emitted size otherwise;
`savings_pct = 100 × (1 − effective/source)`. Retained originals count as 0 %, never 100 %.
Exact rows are re-decoded with the `image` crate and must match the source samples bit for bit.

## Corpus

82 files (`corpus-manifest.csv` lists id, category, SHA-256, size, dimensions and licence):
26 scikit-image sample images (photographs, microscopy, text, graphics, PNG and JPEG),
19 Go image test files (baseline/restart/RGB/grey/CMYK/progressive JPEG, 8/16-bit, palette,
alpha and interlaced PNG), and 37 files derived from the scikit-image photographs with Pillow:
standard-table JPEGs at q60/75/85/95, optimized and progressive JPEGs, fast- and max-deflate PNGs,
RGBA with hidden colours, 16-bit grey, a JPEG of text, an EXIF-orientation JPEG and a 4096×4096 (16.8 MP)
stress image as JPEG and PNG. Derived files are labelled synthetic; savings on them are not
real-world expectations. No private media were used and nothing was sent to an online service.

## Results (this PR's head, after the second review)

Platform: Linux x86_64, 4 vCPU Intel Xeon @ 2.10 GHz, rustc 1.100.1, Node 22.23.5, release builds.
Elapsed = median of 3 measured runs per file; tables show the median / p95 of those per-file values.
Balanced and Small differ from Detail only on the two 16.8 MP stress files, the only inputs above
their size limits: images within the limit get exactly the Detail treatment.

### Native

rows 246 | auto outputs >= source: 0 | exact rows failing independent decode: [] | encoded rows failing decode: []
errors: []

### detail
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 4 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 18 / 36 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 13 / 13 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 17 / 28 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 7 / 7 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 47 / 47 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 86 / 152 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 55 / 102 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 94 / 94 | 7 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 27 / 132 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 26 / 100 | 11 |
| stress-16mp | 2 | 8,520,072 | 8,425,951 | 1.10 | 1 (1/0/0) | 1 {'no_gain_found': 1} | 0 | 1023 / 1315 | 119 |
| **All** | 82 | 19,974,205 | 19,322,059 | 3.26 | | | | | |
median per-file savings 1.15% (n=82)

### balanced
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 3 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 19 / 28 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 9 / 9 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 19 / 28 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 6 / 6 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 54 / 54 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 75 / 141 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 56 / 83 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 82 / 82 | 7 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 23 / 110 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 21 / 108 | 11 |
| stress-16mp | 2 | 8,520,072 | 5,757,189 | 32.43 | 2 (0/1/1) | 0  | 0 | 2283 / 3270 | 259 |
| **All** | 82 | 19,974,205 | 16,653,297 | 16.63 | | | | | |
median per-file savings 1.17% (n=82)

### small
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 4 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 19 / 26 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 13 / 13 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 18 / 36 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 6 / 6 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 56 / 56 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 88 / 124 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 52 / 106 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 76 / 76 | 7 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 35 / 145 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 28 / 109 | 11 |
| stress-16mp | 2 | 8,520,072 | 4,843,805 | 43.15 | 2 (0/1/1) | 0  | 0 | 1958 / 2920 | 208 |
| **All** | 82 | 19,974,205 | 15,739,913 | 21.20 | | | | | |
median per-file savings 1.17% (n=82)

Guarded JPEG accepted: 2 min SSIM 0.995534728709882 min worst-tile SSIM 0.963592077295924 max p99 4 max err 10 min PSNR 45.16448060453872 qualities Counter({97: 1, 100: 1})

Invariants over all 246 rows: 0 Auto outputs ≥ source size, 0 errors, every exact row re-decoded
independently with identical samples, every encoded row decodes, JPEG quality never below the
selected value.

### Paired: production WASM, this PR vs. the `deployment` baseline on identical files

Same machine, same 82 files, same profile settings, baseline and PR run back to back in one session.
Ratio = per-file (new + 1 ms) / (baseline + 1 ms); the table shows the median and p95 of those ratios.
Savings use the effective size (a retained original or a refused file counts as 0 %). "≥ source" counts
files for which the engine wrote an output that is not smaller than the input.

| Profile | Files | Baseline ms median / p95 / max | This PR ms median / p95 / max | Ratio median / p95 | Baseline savings | This PR savings |
|---|---|---|---|---|---|---|
| detail | all (82) | 16 / 122 / 1268 | 21 / 158 / 1892 | 1.38× / 2.33× | −12.11 % (50 ≥ source) | +3.26 % (0 ≥ source) |
| detail | JPEG (39) | 16 / 61 / 1172 | 14 / 47 / 1892 | 1.53× / 2.18× | −34.78 % (33 ≥ source) | +1.70 % (0 ≥ source) |
| detail | PNG (43) | 20 / 134 / 1268 | 32 / 171 / 1362 | 1.33× / 2.33× | +0.81 % (17 ≥ source) | +4.16 % (0 ≥ source) |
| balanced | all (82) | 14 / 141 / 1991 | 19 / 154 / 4333 | 1.28× / 2.25× | +22.45 % (43 ≥ source) | +16.63 % (0 ≥ source) |
| balanced | JPEG (39) | 13 / 71 / 1780 | 12 / 56 / 4333 | 1.40× / 2.29× | +27.81 % (27 ≥ source) | +9.26 % (0 ≥ source) |
| balanced | PNG (43) | 22 / 149 / 1991 | 32 / 154 / 2036 | 1.20× / 1.90× | +19.39 % (16 ≥ source) | +20.82 % (0 ≥ source) |
| small | all (82) | 16 / 119 / 1295 | 20 / 146 / 3665 | 1.10× / 2.25× | +34.90 % (40 ≥ source) | +21.20 % (0 ≥ source) |
| small | JPEG (39) | 15 / 61 / 1204 | 15 / 70 / 3665 | 1.14× / 2.25× | +52.78 % (24 ≥ source) | +12.53 % (0 ≥ source) |
| small | PNG (43) | 23 / 142 / 1295 | 33 / 147 / 1374 | 1.10× / 2.18× | +24.71 % (16 ≥ source) | +26.14 % (0 ≥ source) |

`medafold_bg.wasm`: baseline 3,711,876 B, this PR 3,902,728 B (+190,852 B, +5.1 %).

Reading the table honestly:
- **The proposed latency guardrail (≤ 10 % median, ≤ 20 % p95 regression) is not met.** Paired median
  ratios are 1.10–1.53×, p95 ratios 1.9–2.3×. Run-to-run noise is large on files of a few
  milliseconds (the Small median ratio measured 1.37× in an earlier identical run), but the p95 is
  consistently about 2×. Absolute differences: median +2 to +5 ms per file, p95 +31 to +46 ms.
- The engines do different work. The baseline Auto re-encodes every JPEG at the selected quality
  (generation loss, and larger than the source for 33 of 39 JPEGs in Detail) and writes larger PNGs
  for 17 of 43. This PR never writes a larger file, never re-encodes an image that needs no resize,
  and verifies every exact result with two independent decodes (about 7 ms of the 12 ms native time
  on a typical 512 × 512 JPEG; the in-house Huffman passes and coefficient check take about 4 ms).
- Higher baseline savings in Balanced/Small come from lossy re-encoding of images that are already
  within the size limit; this PR deliberately does not do that.
- Largest regressions: 16-bit PNG (baseline refuses it in 2 ms; this PR optimizes it in 60 ms), PNGs
  where the existing encoder finds a gain (≈ +90–130 ms on 0.5–1 MB photo PNGs, dominated by the
  encoder pass and the independent decode), and the resized 16.8 MP JPEG (4.3 s vs. 1.8 s: the quality
  guards run at full output resolution, and failed guards trigger further trials).
- The baseline refused 8 files (16-bit, unprofiled gamma/chromaticity PNGs); this PR refused none.

### Peak memory, 12–48 MP camera-like images (WASM, Node 22)

Synthetic images from `gen_camera.py` (tiled public photographs plus mild noise; baseline 4:2:0
JPEG q92 with EXIF orientation 6, and a 12 MP PNG). One fresh process per row. "Peak WASM" is
the linear memory size after the call (it only grows, so it is the peak inside WASM); it excludes the
JS heap and the browser's own image decoding for the preview panes. **Real mobile browsers were not
tested**; these numbers indicate the WASM working set only.

| Image | Profile | Baseline: result, ms, peak WASM | This PR: result, ms, peak WASM |
|---|---|---|---|
| 12 MP JPEG (1.85 MB) | detail | re-encoded 2.60 MB (larger), 1284 ms, 108.6 MiB | exact Huffman 1.83 MB, 988 ms, **41.6 MiB** |
| 12 MP JPEG | balanced | resized q90 1.09 MB, 2155 ms, 191.4 MiB | retained (no size benefit: q90 and q93 failed worst-tile SSIM 0.89/0.90 < 0.94; q97 = 1.94 MB), 4009 ms, 191.4 MiB |
| 24 MP JPEG (3.01 MB) | detail | re-encoded 4.35 MB (larger), 2492 ms, 214.0 MiB | exact 2.98 MB, 2056 ms, **79.5 MiB** |
| 24 MP JPEG | balanced | resized 1.01 MB, 3097 ms, 301.6 MiB | resized (guards raised quality) 1.81 MB, 4040 ms, 301.6 MiB |
| 48 MP JPEG (5.06 MB) | detail | re-encoded 7.40 MB (larger), 4737 ms, 424.3 MiB | exact 5.00 MB, 4396 ms, **154.4 MiB** |
| 48 MP JPEG | balanced | resized 1.11 MB, 4683 ms, 521.3 MiB | resized (guards raised quality) 1.99 MB, 6448 ms, 521.3 MiB |
| 12 MP PNG (14.06 MB) | detail | re-encoded 14.56 MB (larger), 5655 ms, 109.6 MiB | retained (no gain found), 6041 ms, 109.6 MiB |
| 12 MP PNG | balanced | resized 6.63 MB, 3368 ms, 181.0 MiB | resized 6.63 MB, 4024 ms, 181.0 MiB |

Peak WASM memory is never higher than the baseline's: equal on the resize paths (the decode/resize
pipeline is shared) and 2.6–2.8× lower for exact JPEG optimization, which never decodes to pixels in
its own code. At 48 MP the resize path needs ≈ 521 MiB of WASM memory in both engines, which is likely
to fail on memory-constrained phones. On noisy, detailed camera content the worst-tile SSIM guard
regularly pushes resized JPEGs to q97, which costs much of the resize saving and sometimes all of it
(the original is then retained). That is the fidelity-first policy working as designed, but users
expecting baseline-sized outputs will see larger files.

Native and WASM effective bytes are identical on all 82 Detail files; on the two resized stress files
they differ by < 0.02 % because the existing `image` Lanczos resize rounds differently on wasm32
(each platform's preview and export are still identical).
