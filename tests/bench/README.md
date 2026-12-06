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

## Results (this PR's head)

Platform: Linux x86_64, 4 vCPU Intel Xeon @ 2.10 GHz, rustc 1.100.1, Node 22.23.5, native release build.
Elapsed = median of 3 measured runs per file; table shows the median / p95 of those per-file values.

rows 246 | auto outputs >= source: 0 | exact rows failing independent decode: [] | encoded rows failing decode: []
errors: []

### detail
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 148,597 | 5.48 | 15 (15/0/0) | 3 {'unsupported_feature': 3} | 0 | 2 / 7 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 20 / 31 | 7 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 14 / 14 | 5 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 0 / 0 | 7 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 21 / 28 | 7 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 10 / 10 | 5 |
| png-16bit-gray | 1 | 224,390 | 184,795 | 17.65 | 1 (1/0/0) | 0  | 0 | 757 / 757 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,779,557 | 5.59 | 4 (4/0/0) | 0  | 0 | 500 / 810 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 530 / 716 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 955 / 955 | 10 |
| skimage-jpeg | 3 | 910,029 | 909,046 | 0.11 | 2 (2/0/0) | 1 {'unsupported_feature': 1} | 0 | 27 / 94 | 17 |
| skimage-png | 23 | 4,561,222 | 4,132,343 | 9.40 | 15 (15/0/0) | 8 {'already_efficient': 8} | 0 | 274 / 1331 | 12 |
| stress-16mp | 2 | 8,520,072 | 8,425,951 | 1.10 | 1 (1/0/0) | 1 {'already_efficient': 1} | 0 | 2109 / 2597 | 120 |
| **All** | 82 | 19,974,205 | 19,271,928 | 3.52 | | | | | |
median per-file savings 1.91% (n=82)

### balanced
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 100,768 | 35.91 | 17 (12/5/0) | 1 {'unsupported_feature': 1} | 0 | 5 / 13 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,135 | 0.20 | 4 (3/1/0) | 0  | 0 | 117 / 253 | 8 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 58 / 58 | 6 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 99 / 201 | 8 |
| jpeg-standard-tables | 16 | 964,834 | 940,855 | 2.49 | 16 (14/2/0) | 0  | 0 | 113 / 171 | 9 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 35 / 35 | 5 |
| png-16bit-gray | 1 | 224,390 | 184,795 | 17.65 | 1 (1/0/0) | 0  | 0 | 867 / 867 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,779,557 | 5.59 | 4 (4/0/0) | 0  | 0 | 436 / 889 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 425 / 706 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 880 / 880 | 10 |
| skimage-jpeg | 3 | 910,029 | 786,253 | 13.60 | 2 (1/1/0) | 1 {'unsupported_feature': 1} | 0 | 27 / 616 | 29 |
| skimage-png | 23 | 4,561,222 | 4,132,343 | 9.40 | 15 (15/0/0) | 8 {'already_efficient': 8} | 0 | 185 / 1180 | 12 |
| stress-16mp | 2 | 8,520,072 | 5,751,350 | 32.50 | 2 (0/1/1) | 0  | 0 | 3440 / 3953 | 259 |
| **All** | 82 | 19,974,205 | 16,425,644 | 17.77 | | | | | |
median per-file savings 2.75% (n=82)

### small
| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |
|---|---:|---:|---:|---:|---|---|---|---|---:|
| go-testdata | 18 | 157,220 | 108,256 | 31.14 | 17 (12/5/0) | 1 {'unsupported_feature': 1} | 0 | 7 / 13 | 5 |
| jpeg-already-optimized | 4 | 230,590 | 230,542 | 0.02 | 4 (4/0/0) | 0  | 0 | 112 / 232 | 9 |
| jpeg-exif-orientation | 1 | 35,100 | 34,352 | 2.13 | 1 (1/0/0) | 0  | 0 | 48 / 48 | 6 |
| jpeg-progressive | 4 | 223,094 | 223,094 | 0.00 | 0 (0/0/0) | 4 {'unsupported_feature': 4} | 0 | 107 / 168 | 8 |
| jpeg-standard-tables | 16 | 964,834 | 941,509 | 2.42 | 16 (16/0/0) | 0  | 0 | 106 / 236 | 10 |
| jpeg-text-drawing | 1 | 20,830 | 20,231 | 2.88 | 1 (1/0/0) | 0  | 0 | 35 / 35 | 5 |
| png-16bit-gray | 1 | 224,390 | 184,795 | 17.65 | 1 (1/0/0) | 0  | 0 | 821 / 821 | 8 |
| png-photo-fast-deflate | 4 | 1,884,913 | 1,779,557 | 5.59 | 4 (4/0/0) | 0  | 0 | 386 / 1015 | 12 |
| png-photo-max-deflate | 4 | 1,725,633 | 1,725,633 | 0.00 | 0 (0/0/0) | 4 {'already_efficient': 4} | 0 | 454 / 788 | 11 |
| png-rgba | 1 | 516,278 | 516,278 | 0.00 | 0 (0/0/0) | 1 {'already_efficient': 1} | 0 | 919 / 919 | 10 |
| skimage-jpeg | 3 | 910,029 | 773,276 | 15.03 | 2 (1/1/0) | 1 {'unsupported_feature': 1} | 0 | 34 / 633 | 24 |
| skimage-png | 23 | 4,561,222 | 4,132,343 | 9.40 | 15 (15/0/0) | 8 {'already_efficient': 8} | 0 | 201 / 1295 | 12 |
| stress-16mp | 2 | 8,520,072 | 4,836,118 | 43.24 | 2 (0/1/1) | 0  | 0 | 2715 / 2896 | 208 |
| **All** | 82 | 19,974,205 | 15,505,984 | 22.37 | | | | | |
median per-file savings 2.71% (n=82)

Guarded JPEG accepted: 17 min SSIM 0.9900984804177988 min worst-tile SSIM 0.940544041582319 max p99 10 max err 24 min PSNR 37.618366477155035 qualities Counter({78: 4, 93: 4, 91: 3, 76: 2, 100: 2, 90: 1, 97: 1})

Invariants checked on all 246 rows: 0 Auto outputs ≥ source size, 0 errors, every exact row re-decoded
independently with identical samples, every encoded row decodes. Guarded JPEG acceptances (17, all in
Balanced/Small): min SSIM 0.9901, min worst-tile SSIM 0.9405, max p99 error 10, max error 24, min PSNR 37.6 dB.

### Production WASM vs. the `deployment` baseline (Detail profile, Node 22, same machine)

| | Baseline (edcf2e5) | This PR |
|---|---:|---:|
| `medafold_bg.wasm` | 3,711,876 B | 3,882,552 B (+170,676 B, +4.6 %) |
| Per-file conversion, median / p95 | 19 / 137 ms | 30 / 1,153 ms |
| Native vs. WASM effective bytes | — | identical on all 82 files |

The baseline Auto mode is not lossless for JPEG, so its results are not comparable on that axis:
on 39 JPEG inputs it re-encoded at q94 to 9,769,681 B from 7,248,471 B (33 of 39 larger than the source);
this PR's exact path gives 7,125,430 B with identical coefficients. On the 35 PNG inputs where both
engines emit lossless PNG: source 12,492,637 B, baseline 12,389,933 B, this PR 11,954,602 B. The baseline
refused 8 files (16-bit or unprofiled gamma/chromaticity PNGs) that the exact path now optimizes or retains.
The p95 slowdown comes from the PNG DEFLATE search on photographic PNGs (up to ~1.4 s native for a
550×660 image, ~2.6 s for the 16.8 MP PNG); work is bounded by input size, not time.
