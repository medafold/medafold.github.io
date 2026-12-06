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

## Results (this PR's head, after review fixes)

Platform: Linux x86_64, 4 vCPU Intel Xeon @ 2.10 GHz, rustc 1.100.1, Node 22.23.5, native release build.
Elapsed = median of 3 measured runs per file; table shows the median / p95 of those per-file values.
Balanced and Small differ from Detail only on the two 16.8 MP stress files, the only inputs above
their size limits: images within the limit get exactly the Detail treatment.

rows 246 | auto outputs >= source: 0 | exact rows failing independent decode: [] | encoded rows failing decode: []
errors: []

### detail
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 148,703 | 5.42 | 14 (14/0/0) | 4 {'unsupported_feature': 3, 'already_efficient': 1} | 0 | 1 / 5 | 6 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 22 / 30 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 11 / 11 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 18 / 39 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 6 / 6 | 5 |
| png-16bit-gray | 1 | 224,390 | 186,172 | 17.03 | 1 (1/0/0) | 0  | 0 | 273 / 273 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,781,572 | 5.48 | 4 (4/0/0) | 0  | 0 | 330 / 436 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 327 / 441 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 399 / 399 | 10 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 34 / 109 | 17 |
| skimage-png | 23 | 4,561,222 | 4,138,243 | 9.27 | 13 (13/0/0) | 10 {'already_efficient': 10} | 0 | 101 / 445 | 12 |
| stress-16mp | 2 | 8,520,072 | 8,425,951 | 1.10 | 1 (1/0/0) | 1 {'already_efficient': 1} | 0 | 1442 / 1656 | 119 |
| **All** | 82 | 19,974,205 | 19,281,326 | 3.47 | | | | | |
median per-file savings 1.41% (n=82)

### balanced
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 148,703 | 5.42 | 14 (14/0/0) | 4 {'unsupported_feature': 3, 'already_efficient': 1} | 0 | 1 / 5 | 6 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 20 / 23 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 9 / 9 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 17 / 38 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 5 / 5 | 5 |
| png-16bit-gray | 1 | 224,390 | 186,172 | 17.03 | 1 (1/0/0) | 0  | 0 | 189 / 189 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,781,572 | 5.48 | 4 (4/0/0) | 0  | 0 | 360 / 554 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 312 / 436 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 357 / 357 | 10 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 30 / 111 | 17 |
| skimage-png | 23 | 4,561,222 | 4,138,243 | 9.27 | 13 (13/0/0) | 10 {'already_efficient': 10} | 0 | 84 / 556 | 12 |
| stress-16mp | 2 | 8,520,072 | 5,757,189 | 32.43 | 2 (0/1/1) | 0  | 0 | 2695 / 3829 | 259 |
| **All** | 82 | 19,974,205 | 16,612,564 | 16.83 | | | | | |
median per-file savings 1.63% (n=82)

### small
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 148,703 | 5.42 | 14 (14/0/0) | 4 {'unsupported_feature': 3, 'already_efficient': 1} | 0 | 1 / 5 | 6 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 17 / 34 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 8 / 8 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 17 / 38 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 6 / 6 | 5 |
| png-16bit-gray | 1 | 224,390 | 186,172 | 17.03 | 1 (1/0/0) | 0  | 0 | 152 / 152 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,781,572 | 5.48 | 4 (4/0/0) | 0  | 0 | 301 / 555 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 308 / 446 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 549 / 549 | 11 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 39 / 113 | 17 |
| skimage-png | 23 | 4,561,222 | 4,138,243 | 9.27 | 13 (13/0/0) | 10 {'already_efficient': 10} | 0 | 88 / 594 | 12 |
| stress-16mp | 2 | 8,520,072 | 4,843,805 | 43.15 | 2 (0/1/1) | 0  | 0 | 2151 / 3249 | 207 |
| **All** | 82 | 19,974,205 | 15,699,180 | 21.40 | | | | | |
median per-file savings 1.63% (n=82)

Guarded JPEG accepted: 2 min SSIM 0.995534728709882 min worst-tile SSIM 0.963592077295924 max p99 4 max err 10 min PSNR 45.16448060453872 qualities Counter({97: 1, 100: 1})

Excluding the two stress files (n = 80), savings are 5.23 % for every profile.

Invariants over all 246 rows: 0 Auto outputs ≥ source size, 0 errors, every exact row re-decoded
independently with identical samples, every encoded row decodes. JPEG quality is never below the
selected value: the two guarded JPEG acceptances (stress file, Balanced q90 → 97 and Small q84 → 100
after guard failures at lower quality) have min SSIM 0.9955, worst-tile SSIM 0.9636, max error 10,
PSNR ≥ 45.2 dB.

### Production WASM vs. the `deployment` baseline (same machine, Node 22)

| | Baseline (edcf2e5) | This PR |
|---|---:|---:|
| `medafold_bg.wasm` | 3,711,876 B | 3,892,041 B (+180,165 B, +4.9 %) |
| Detail, all 82 files: median / p95 / max ms | 19 / 137 / 1,690 | 31 / 581 / 2,200 |
| Detail, 39 JPEGs: median / p95 ms | 17 / 77 | 16 / 46 |
| Detail, 43 PNGs: median / p95 ms | 20 / 155 | 147 / 603 |
| Balanced: median / p95 / max ms | 19 / 145 / 2,117 | 28 / 611 / 4,528 |
| Small: median / p95 / max ms | 16 / 135 / 1,500 | 31 / 509 / 3,497 |

Native and WASM effective bytes are identical on all 82 Detail files; on the two resized stress files
they differ by < 0.02 % because the existing `image` Lanczos resize rounds differently on wasm32
(each platform's preview and export are still identical).

The baseline Auto mode is not lossless for JPEG: on 39 JPEG inputs it re-encoded at q94 to
9,769,681 B from 7,248,471 B (33 of 39 larger); this PR gives 7,125,430 B with identical coefficients,
and is faster on JPEG. On the 35 PNG inputs where both engines emit lossless PNG: source 12,492,637 B,
baseline 12,389,933 B, this PR 11,962,555 B (−3.45 % vs baseline) at a PNG p95 cost of 155 → 603 ms.
The baseline refused 8 files (16-bit or unprofiled gamma/chromaticity PNGs). PNG work is bounded by
input size: filter strategies are ranked on ≤ 2 MiB of sampled rows, then one full DEFLATE pass runs.
