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
node tests/bench/wasm_memory.mjs "$PWD/dist" balanced browser WORK/camera/camera-48mp.jpg
# 5. Full web app in headless Chromium (selection → preview → batch done), peak process RSS
python3 tests/bench/browser_memory.py dist balanced WORK/camera/camera-48mp.jpg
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

## Results (this PR's head, after the third review)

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
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 3 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 13 / 21 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 10 / 10 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 13 / 22 | 8 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 5 / 5 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 39 / 39 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 62 / 106 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 46 / 84 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 73 / 73 | 6 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 22 / 86 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 15 / 84 | 11 |
| stress-16mp | 2 | 8,520,072 | 8,425,951 | 1.10 | 1 (1/0/0) | 1 {'no_gain_found': 1} | 0 | 806 / 1033 | 119 |
| **All** | 82 | 19,974,205 | 19,322,059 | 3.26 | | | | | |
median per-file savings 1.15% (n=82)

### balanced
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 3 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 13 / 21 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 8 / 8 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 13 / 21 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 5 / 5 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 37 / 37 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 59 / 106 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 46 / 84 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 73 / 73 | 6 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 22 / 87 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 14 / 85 | 11 |
| stress-16mp | 2 | 8,520,072 | 5,757,189 | 32.43 | 2 (0/1/1) | 0  | 0 | 1066 / 1564 | 97 |
| **All** | 82 | 19,974,205 | 16,653,297 | 16.63 | | | | | |
median per-file savings 1.17% (n=82)

### small
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 150,373 | 4.36 | 12 (12/0/0) | 6 {'unsupported_feature': 3, 'no_gain_found': 3} | 0 | 1 / 3 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 14 / 21 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 8 / 8 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 13 / 21 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 5 / 5 | 5 |
| png-16bit-gray | 1 | 224,390 | 189,086 | 15.73 | 1 (1/0/0) | 0  | 0 | 40 / 40 | 6 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,790,748 | 5.00 | 4 (4/0/0) | 0  | 0 | 61 / 104 | 9 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'no_gain_found': 4} | 0 | 44 / 84 | 7 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'no_gain_found': 1} | 0 | 73 / 73 | 7 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 21 / 89 | 17 |
| skimage-png | 23 | 4,561,222 | 4,165,216 | 8.68 | 11 (11/0/0) | 12 {'no_gain_found': 12} | 0 | 16 / 82 | 11 |
| stress-16mp | 2 | 8,520,072 | 4,843,805 | 43.15 | 2 (0/1/1) | 0  | 0 | 870 / 1335 | 99 |
| **All** | 82 | 19,974,205 | 15,739,913 | 21.20 | | | | | |
median per-file savings 1.17% (n=82)

Guarded JPEG accepted: 2 min SSIM 0.995534728709882 min worst-tile SSIM 0.963592077295924 max p99 4 max err 10 min PSNR 45.16448060453872 qualities Counter({97: 1, 100: 1})

Invariants over all 246 rows: 0 Auto outputs ≥ source size, 0 errors, every exact row re-decoded
independently with identical samples, every encoded row decodes, JPEG quality never below the
selected value.

### Paired: production WASM, this PR vs. the `deployment` baseline on identical files

Same machine and session, same 82 files and profile settings, baseline and PR run back to back.
Ratio = per-file (new + 1 ms) / (baseline + 1 ms); Δ = per-file new − baseline in ms; both shown as
median / p95. "≥ source" counts written outputs that are not smaller than the input.

| Profile | Files | Baseline ms median / p95 / max | This PR ms median / p95 / max | Ratio median / p95 | Δ ms median / p95 | Baseline savings | This PR savings |
|---|---|---|---|---|---|---|---|
| detail | all (82) | 14 / 108 / 1017 | 17 / 116 / 1353 | 1.23× / 1.71× | +2 / +23 | −12.11 % (50 ≥ source) | +3.26 % (0 ≥ source) |
| detail | JPEG (39) | 13 / 62 / 979 | 11 / 38 / 1353 | 1.30× / 1.67× | +3 / +15 | −34.78 % (33 ≥ source) | +1.70 % (0) |
| detail | PNG (43) | 17 / 109 / 1017 | 26 / 116 / 980 | 1.13× / 1.71× | +2 / +23 | +0.81 % (17 ≥ source) | +4.16 % (0) |
| balanced | all (82) | 13 / 108 / 1719 | 16 / 113 / 2435 | 1.25× / 1.86× | +2 / +24 | +22.45 % (43 ≥ source) | +16.63 % (0) |
| balanced | JPEG (39) | 13 / 57 / 1719 | 11 / 37 / 2435 | 1.30× / 1.80× | +3 / +15 | +27.81 % (27 ≥ source) | +9.26 % (0) |
| balanced | PNG (43) | 16 / 108 / 1555 | 24 / 113 / 929 | 1.10× / 1.86× | +1 / +24 | +19.39 % (16 ≥ source) | +20.82 % (0) |
| small | all (82) | 13 / 107 / 881 | 16 / 114 / 2044 | 1.24× / 1.87× | +2 / +21 | +34.90 % (40 ≥ source) | +21.20 % (0) |
| small | JPEG (39) | 13 / 55 / 870 | 12 / 37 / 2044 | 1.32× / 1.95× | +3 / +17 | +52.78 % (24 ≥ source) | +12.53 % (0) |
| small | PNG (43) | 17 / 112 / 881 | 24 / 114 / 702 | 1.10× / 1.77× | +1 / +21 | +24.71 % (16 ≥ source) | +26.14 % (0) |

`medafold_bg.wasm`: baseline 3,711,876 B, this PR 3,933,508 B (+221,632 B, +6.0 %).

- **The proposed latency guardrail (≤ 10 % median, ≤ 20 % p95) is still not met**, although the gap
  shrank: median ratios 1.10–1.32×, p95 1.67–1.95× (previous revision: 1.10–1.53× / 1.9–2.3×);
  in absolute terms +1 to +3 ms median and +15 to +24 ms p95 per file. Small-file ratios are noisy.
- The baseline writes outputs at least as large as the source for 40–50 of 82 files and re-encodes
  every JPEG lossily even without a resize; this PR does neither and verifies every exact result with
  two independent decodes. Baseline Balanced/Small savings are higher because it re-encodes images
  already within the size limit.
- The resized 16.8 MP stress JPEG remains the largest regression (2.4 s vs 1.7 s Balanced, 2.0 s vs
  0.9 s Small): guards run at output resolution and failed guards add trials. The resized 16.8 MP PNG is
  now faster than the baseline (0.9 s vs 1.6 s) thanks to the streaming resampler.
- Output bytes are unchanged from the previous revision: the streaming resampler is bit-identical to
  the `image` crate's Lanczos3.
- The baseline refused 8 files (16-bit, unprofiled gamma/chromaticity PNGs); this PR refused none.

### Peak memory, 12–48 MP camera-like images

Synthetic images from `gen_camera.py` (tiled public photographs plus mild noise; baseline 4:2:0
JPEG q92 with EXIF orientation 6, and a 12 MP PNG). **Real mobile browsers were not tested.**

**WASM linear memory (Node, fresh instance per row, MiB).** "Engine" runs one conversion;
"browser sequence" replays what the web app's worker does for a selected photo in one instance:
source-pane reference, preview with reference, then the final conversion.

| Image | Profile | Engine: baseline | Engine: this PR | Browser sequence: baseline | Browser sequence: this PR | This PR result |
|---|---|---:|---:|---:|---:|---|
| 12 MP JPEG | detail | 109 | **42** | 157 | **64** | encoded (exact_smaller), 4000x3000, 933 ms |
| 12 MP JPEG | balanced | 191 | **54** | 274 | **64** | retained_original (no_size_benefit), 4000x3000, 2271 ms |
| 24 MP JPEG | detail | 214 | **80** | 255 | **98** | encoded (exact_smaller), 6000x4000, 1683 ms |
| 24 MP JPEG | balanced | 302 | **89** | 412 | **98** | encoded (quality_guards_passed), 1707x2560, 2592 ms |
| 48 MP JPEG | detail | 424 | **154** | 452 | **170** | encoded (exact_smaller), 8000x6000, 3229 ms |
| 48 MP JPEG | balanced | 521 | **164** | 686 | **170** | encoded (quality_guards_passed), 1920x2560, 3810 ms |
| 12 MP PNG | detail | 110 | **110** | 139 | **118** | retained_original (no_gain_found), 4000x3000, 4571 ms |
| 12 MP PNG | balanced | 181 | **64** | 256 | **76** | encoded (lossless_encoding), 2560x1920, 2651 ms |

A batch of the four images in one worker (Balanced): baseline 576 MiB, this PR **201 MiB**.

**Full web app in headless desktop Chromium** (`browser_memory.py`: select files, automatic
preview, start, wait until the batch is finished; peak RSS sampled every 100 ms). The largest
process is the renderer that hosts the worker and its WASM memory; the total includes Chromium's
own processes (≈ 628 MiB idle on this machine).

| Input | Profile | Largest process: baseline | Largest process: this PR | All Chromium: baseline | All Chromium: this PR | Batch done: baseline | Batch done: this PR |
|---|---|---:|---:|---:|---:|---:|---:|
| 48 MP JPEG | Detail | 709 | **448** | 1187 | **929** | 7.0 s | 6.5 s |
| 48 MP JPEG | Balanced | 714 | **367** | 1187 | **839** | 5.8 s | 5.8 s |
| 24 MP JPEG | Detail | 466 | **324** | 944 | **803** | 4.4 s | 3.9 s |
| 24 MP JPEG | Balanced | 487 | **292** | 958 | **764** | 3.7 s | 4.1 s |
| Batch: 12/48/24 MP JPEG + 12 MP PNG | Balanced | 715 | **366** | 1188 | **839** | 10.7 s | 11.8 s |

Two changes cut the resize-path memory: an in-house streaming Lanczos3 resampler (bit-identical to
the `image` crate's, but without its width × new-height × 16-byte intermediate, about 245 MB at
48 MP), and resizing before applying the EXIF orientation (no full-resolution rotated copy). Both
also apply to the source-pane reference. The PR's worst measured case (48 MP, browser sequence) is
170 MiB of WASM memory, below the baseline's 12 MP Balanced preview (274 MiB). On noisy, detailed
camera content the worst-tile SSIM guard often pushes resized JPEGs to q97 (12 MP: q90/q93 failed
worst-tile SSIM 0.89/0.90 < 0.94), which costs much of the resize saving and sometimes all of it
(the original is then retained, with the trials in the audit).

Native and WASM effective bytes are identical on all 82 Detail files; on the two resized stress files
they differ by < 0.02 % (as before this revision), most likely from f32 `sin` in the Lanczos weights
being computed by a different math library on wasm32; each platform's preview and export are still
identical.
