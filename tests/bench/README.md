# Photo optimizer benchmark

Test-only tooling; nothing here ships in the web build or is a runtime dependency.

## Reproduce

```bash
# 1. Corpus (needs Pillow; sources are public test images, see corpus-manifest.csv)
python3 -I tests/bench/gen_corpus.py WORK SKIMAGE_DATA_DIR GO_DIR
# 2. Native release, 1 warm-up + 3 measured runs per file/profile, one child process per row (peak RSS = VmHWM)
#    Profiles: detail, balanced, small (current presets), balanced-original (Balanced without a size
#    limit: worst-case same-size re-encode), balanced-pr2 / small-pr2 (presets before guarded re-encoding)
cargo run --release --example photo_benchmark -- WORK/corpus/manifest.csv WORK/native detail,balanced,small
python3 -I tests/bench/summarize.py WORK/native.jsonl
# 3. Production WASM (after scripts/build.sh); repeat with a baseline dist/ for comparison
node tests/bench/wasm_bench.mjs "$PWD/dist" WORK/corpus/manifest.csv WORK/wasm.jsonl detail
# 4. Peak WASM memory on camera-sized images (fresh process per image/engine/profile)
python3 -I tests/bench/gen_camera.py SKIMAGE_DATA_DIR WORK/camera
node tests/bench/wasm_memory.mjs "$PWD/dist" balanced browser WORK/camera/camera-48mp.jpg
# 5. Full web app in headless Chromium (selection → preview → batch done), peak process RSS
python3 tests/bench/browser_memory.py dist balanced WORK/camera/camera-48mp.jpg
# 6. Guard calibration (see below): reference images, then every quality 30–100 through each policy
python3 -I tests/bench/gen_calibration.py SKIMAGE_DATA_DIR WORK/calib
#    Optional: qualities and chroma samplings (default 444,420), e.g. … sweep.csv 30,40,…,100 444,422,420
cargo run --release --example guard_calibration -- WORK/calib/manifest.csv WORK/calib/sweep.csv
#    Explicit-JPEG search on the calibration set (jpg-balanced / jpg-small: adaptive from q85 / q75)
cargo run --release --example photo_benchmark -- WORK/calib/manifest.csv WORK/calib-search jpg-balanced,jpg-small
# 7. Engineering-detail validation (see below): feature/no-feature pairs, retention per quality
#    (the tables below use every quality from 80 to 100, where the search's bisection can land)
python3 -I tests/bench/gen_detail.py SKIMAGE_DATA_DIR WORK/detail
#    (optional samplings as for guard_calibration; default 444,420)
cargo run --release --example detail_retention -- WORK/detail/manifest.csv WORK/detail/sweep.csv \
  40,50,60,65,70,75,$(seq -s, 80 100)
```

`photo_benchmark` writes `native.csv` / `native.jsonl` with the columns required by the plan
(`id, category, source_sha256, …, independent_decode_ok, notes, platform, build_profile`).
`effective_retained_bytes` is the original size for a retained original and the emitted size otherwise;
`savings_pct = 100 × (1 − effective/source)`. Retained originals count as 0 %, never 100 %.
`jpeg_sampling` (`4:2:0`, `4:4:4` or `grayscale`) describes an accepted guarded JPEG. `output_sha256`
(here and in `wasm_bench.mjs`) is the emitted file's hash, for native/WASM comparison.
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

## Results: in-house JPEG encoder with 4:2:0 chroma (this PR)

Until now the guarded search encoded its candidates with the `image` crate's encoder, which writes only
4:4:4 (see the limitation below). Candidates now come from an in-house baseline encoder front end,
`src/photo_opt/jpeg/encoder.rs`. It does:
- fixed-point BT.601 YCbCr conversion;
- 4:2:0 or 4:2:2 box downsampling with libjpeg's alternating bias;
- libjpeg's integer DCT;
- the Annex K tables scaled by quality, quantized with the `image` encoder's rule;
- interleaved MCUs, with Huffman coding through the existing `entropy::Writer`.

Within one planner step, a colour candidate is tried at 4:2:0 first. 4:4:4 is tried at the same quality
only if 4:2:0 fails a guard. At or below the highest quality where 4:2:0 failed, only 4:4:4 is tried.
Everything else is the search as merged in PR #5: every candidate is decoded independently and checked
against every guard, passing candidates are ranked by their size after Huffman optimization, and file
size never ends the search. Baseline: `deployment` at `bcaafa4`. Both were run back to back on the same
machine with the method below (native release build, median of 3 measured runs).

| Profile | Files | Savings: `deployment` | Savings: this PR | Median / p95 ms: `deployment` | Median / p95 ms: this PR | Same-size re-encodes accepted | Trials |
|---|---|---:|---:|---|---|---|---|
| detail | all (82) | 3.26 % | 3.26 % (identical bytes) | 14 / 110 | 15 / 111 | – | – |
| balanced | all (82) | 29.17 % | **29.67 %** | 49 / 195 | 52 / 243 | 12 → **20** | 202 → 314 |
| balanced | JPEG (39) | 43.82 % | **45.19 %** | 97 / 202 | 123 / 253 | | |
| balanced | PNG (43) | 20.82 % | 20.82 % (identical bytes) | 23 / 109 | 26 / 110 | | |
| small | all (82) | 37.78 % | **38.69 %** | 50 / 204 | 49 / 231 | 12 → **27** | 212 → 325 |
| small | JPEG (39) | 58.21 % | **60.73 %** | 92 / 208 | 104 / 242 | | |
| small | PNG (43) | 26.14 % | 26.14 % (identical bytes) | 22 / 109 | 25 / 114 | | |
| balanced-original | JPEG (39) | 5.77 % | **17.89 %** | 96 / 204 | 128 / 247 | 12 → **21** | |

Invariants over all 328 rows: 0 errors, 0 Auto outputs ≥ source, and every encoded row decodes
independently. Detail and all PNG output are byte-identical to `deployment`. Peak RSS stays within
3 MiB (max 108 MiB for Balanced, 87 MiB for Small). "Trials" counts encodes: a planner step that
falls back to 4:4:4 records two.

**Same-size re-encodes of standard JPEGs.**
- **Newly re-encoded.** Balanced now beats the exact result on 8 files: the q85 standard and optimized JPEGs of all four photographs, by 5.5–7.7 %, at q80–81 4:2:0. Small newly beats 15: the q75 and q85 standard, optimized and progressive files, by 7.6–17.8 %.
- **Already re-encoded, now smaller.** `chelsea-q95` −17.8 % (Balanced) and −20.3 % (Small), `chelsea-exif-orient6` −23.1 % / −25.3 %, `sk-retina` −30.2 % / −40.6 %.
- **Accepted guarded JPEGs.** Balanced: 21, at q72–90 and 36.1–45.3 dB. Small: 28, at q58–80 and 33.3–42.1 dB.
- **Worst file.** +1.9 % (`coffee-q95`, Balanced): a different search path ended at q85 4:4:4 instead of q84. At the same quality, 4:4:4 files are within ±0.2 % of the `image` encoder's.
- **Still not re-encoded at the same size.** 18 JPEGs for Balanced and 11 for Small, because no passing candidate is ≥ 5 % smaller. They are the q60 standard files of the four photographs, plus their q75 files (Balanced; motorcycle only in Small), the q85 progressive files (Balanced), four Go test files, `sk-rocket` and `sk-hubble_deep_field`.

**Camera-like images** (`gen_camera.py`: 4:2:0 q92 JPEG with EXIF orientation 6, and a 12 MP PNG):

| Image | Profile | `deployment` | This PR | Quality, PSNR, trials | Native time | WASM time | WASM peak memory |
|---|---|---|---|---|---|---|---|
| 12 MP JPEG | Balanced, original size | Exact result (−0.7 %), 5 trials | **−15.2 %**, 3000×4000 | q88 4:2:0, 44.1 dB, 7 | 5.5 → 5.8 s | 8.5 → 8.2 s | 145 MiB, unchanged |
| 24 MP JPEG | Balanced, original size | Exact result (−0.9 %), 5 trials | **−18.8 %**, 4000×6000 | q87 4:2:0, 45.5 dB, 7 | 10.6 → 11.8 s | 16.7 → 16.4 s | 286 MiB, unchanged |
| 48 MP JPEG | Balanced, original size | Exact result (memory cap) | unchanged | – | 2.8 → 2.6 s | 4.2 → 3.9 s | 154 MiB, unchanged |
| 12 / 24 / 48 MP JPEG | Balanced (resized) | −59.8 / −77.1 / −83.9 % | −59.8 / −77.1 / −83.9 % | q81 / q81 / q83 4:4:4, 7 each | 2.0 / 2.1 / 3.1 → 2.5 / 2.3 / 2.8 s | 4.0 / 4.4 / 6.0 → 4.2 / 4.4 / 6.0 s | unchanged |
| 12 / 24 / 48 MP JPEG | Small (resized) | −77.7 / −85.4 / −90.1 % | −77.7 / −85.4 / **−90.5 %** | q76 / q81 / q81 4:4:4 | 1.3 / 1.6 / 1.8 → 1.7 / 1.6 / 2.0 s | 2.6 / 3.0 / 4.3 → 2.8 / 3.3 / 4.7 s | unchanged |
| 12 MP PNG | all | – | identical bytes | lossless | unchanged | unchanged | unchanged |

- **The main gain is same-size re-encodes of camera JPEGs** ("original size" is `balanced-original`, Custom → Original size). `deployment` tried five 4:4:4 qualities and kept the exact result. With 4:2:0 the same search beats it by 15–19 % at q87–88 and ≥ 44 dB, in about the same time.
- **Resized camera output stays 4:4:4.** It is sharp and full of fine colour detail, and 4:2:0 fails a guard at every quality the search reaches. The extra 4:2:0 encodes cost up to 0.5 s natively and in WASM.
- **WASM peak linear memory is unchanged in every row**, for one engine run and for the browser sequence (source pane, preview, conversion). The encoder streams one MCU row at a time: O(width) besides its output.

**Production WASM** (`wasm_bench.mjs`, Node, same corpus): sizes as native. Balanced JPEG median /
p95 151 / 301 → 170 / 338 ms, Small 148 / 332 → 150 / 355 ms; PNG and Detail unchanged.
**Determinism:** all 104 JPEG outputs that both builds wrote (Detail, Balanced and Small; 49 of them
guarded candidates from the new encoder) have identical SHA-256 on native x86-64 and wasm32. The
encoder uses integer arithmetic only, and `output_is_pinned` pins a digest of its output at three
samplings × three qualities. The only native/WASM difference is still the resized stress PNG (Lanczos
`sin`, see below).

**Full web app in headless Chromium** (`browser_memory.py`, Balanced): largest process / all Chromium /
batch done, `deployment` → this PR. 48 MP JPEG: 371 → 371 MiB / 842 → 844 MiB / 8.3 → 8.4 s. 24 MP
JPEG: 294 → 299 MiB / 765 → 772 MiB / 6.1 → 6.4 s. Batch of the 12/48/24 MP JPEGs and the 12 MP PNG:
377 → 378 MiB / 852 → 858 MiB / 17.7 → 18.0 s. No page errors.

**Explicit JPEG on the calibration set** (`jpg-balanced` / `jpg-small`: adaptive search from q85 / q75
with the Balanced / Compact policy, 44 images, against `deployment`):

| Category | Balanced | Small | Delivered sampling (Balanced) |
|---|---:|---:|---|
| camera after a q92 4:2:0 JPEG | −17.0 % | −22.5 % | 4:2:0 ×5, 4:4:4 ×3 |
| gradients | −26.2 % | −35.6 % | 4:2:0 ×5 |
| camera, noisy PNG | −7.1 % | −7.1 % | 4:2:0 ×5, 4:4:4 ×3 |
| photos | −2.3 % | −3.0 % | 4:2:0 ×7, 4:4:4 ×3 |
| text | −2.4 % | −2.5 % | 4:2:0 ×4, 4:4:4 ×1 |
| drawings | −2.4 % | −2.4 % | 4:2:0 ×4, 4:4:4 ×2 |
| screenshot | 0.0 % | 0.0 % | 4:4:4 |
| **All** | **−9.3 %** | **−10.3 %** | |

- **No image is larger than with `deployment`.** The cost is encodes: for Balanced, photos 58 → 90 and camera images 91 → 131.
- **A content-based rule was tried first and dropped.** It gave photographs 4:2:0 only after a 4:2:0 pass and used a flat-pixel share to recognise text. It lost up to 40 % on clean noisy images, where 4:2:0 passes only at a high quality and 4:4:4 at a much lower one, and 20 % on the 12 MP camera JPEG at Small.
- **A size-based prune was also dropped.** It skipped 4:4:4 once the failed 4:2:0 file was larger than the best one. It contradicted the final-size ranking above, because it compared an encoder size with an optimized size.

## Results: guarded compression for Balanced and Small (PR #5)

Merged tree (this PR on top of `deployment` with PR #4) against the current `deployment`, run back to
back on the same machine, with the method used for PR #2 below: native release build, median of 3 measured
runs per file. `deployment` uses its own presets.

| Profile | Files | Savings: `deployment` | Savings: this PR | Median / p95 ms: `deployment` | Median / p95 ms: this PR |
|---|---|---:|---:|---|---|
| detail | all (82) | 3.26 % | 3.26 % (identical bytes) | 13 / 90 | 12 / 88 |
| balanced | all (82) | 16.63 % | **29.17 %** | 13 / 91 | 41 / 162 |
| balanced | JPEG (39) | 9.26 % | **43.82 %** | 8 / 33 | 84 / 215 |
| balanced | PNG (43) | 20.82 % | 20.82 % (identical bytes) | 20 / 91 | 20 / 95 |
| small | all (82) | 21.20 % | **37.78 %** | 12 / 91 | 44 / 172 |
| small | JPEG (39) | 12.52 % | **58.21 %** | 8 / 31 | 82 / 242 |
| small | PNG (43) | 26.14 % | 26.14 % (identical bytes) | 20 / 91 | 19 / 90 |

Invariants over all 246 rows: 0 Auto outputs ≥ source, 0 errors, every encoded row decodes. Detail is
lossless (exact coefficients or samples, or Original retained) and byte-identical to `deployment` on all
82 files, and PNG output is byte-identical in every profile.

**Guarded JPEG results.** `deployment` accepted one guarded JPEG per profile (the resized stress file, at
q97 and q100, PSNR ≥ 45.2 dB). This PR accepts 13 per profile: the same stress file, now at q84 (Balanced)
and q77 (Small), plus 12 same-size re-encodes.

| Profile | Accepted | Quality | RGB PSNR | Per-file saving vs. the exact result |
|---|---:|---|---|---|
| Balanced (start q85, ≥ 35 dB, Balanced policy) | 13 | q72–93 (median 84) | 36.1–47.4 dB | 11–70 % |
| Small (start q75, ≥ 30 dB, Compact policy) | 13 | q58–80 (median 76) | 33.3–45.2 dB | 34–75 % |

Not re-encoded at the same size, each with the reason and every trial in Info:
- 24 JPEGs already at q85 or lower: standard, optimized and progressive variants, and Go test files. Every trial either fails a guard (mostly smooth-region blocking) or passes but is larger after Huffman optimization than the exact result, by 12–43 % where a candidate passed. This comes from the 4:4:4 encoder (see below).
- Files the container gate refuses: an Adobe Ducky APP12 segment, and a COM segment while metadata preservation is on.

**Search revision after review.** File size no longer ends the search, and passing candidates are ranked by
their size after Huffman optimization. On this corpus and the camera images the delivered bytes are
identical to the earlier revision, which stopped at the first failing candidate above the size limit and
ranked candidates by encoder output. The cost is the trials it had skipped: 202 trials for Balanced instead
of 130, and 212 for Small instead of 115.

**Latency.** JPEGs now get a bounded search where `deployment` only optimizes losslessly. The Balanced
JPEG median rises from 8 to 84 ms and the p95 from 33 to 215 ms. A JPEG that cannot win at its own size
now runs its full 5–6 trials (for example 95–175 ms for 0.2–0.4 MP files instead of about 10 ms). The
resized stress file takes 2.4 s. PNG and Detail timings are unchanged within noise.

**Camera-like JPEGs** (`gen_camera.py`: 4:2:0 q92 with EXIF orientation 6):

| Image | Profile | `deployment` | This PR | Quality, PSNR, trials | Time, peak RSS |
|---|---|---|---|---|---|
| 12 MP | Balanced | Original retained (q90–97 failed or too large) | **−59.8 %**, 1920×2560 | q81, 41.5 dB, 6 | 2.0 s, 59 MiB |
| 24 MP | Balanced | −39.7 %, q97 | **−77.1 %**, 1707×2560 | q81, 40.8 dB, 6 | 1.7 s, 93 MiB |
| 48 MP | Balanced | −60.7 %, q97 | **−83.9 %**, 1920×2560 | q83, 41.4 dB, 6 | 2.2 s, 166 MiB |
| 12 MP | Small | Original retained | **−77.7 %**, 1440×1920 | q76, 38.6 dB, 5 | 1.2 s, 51 MiB |
| 24 MP | Small | −40.9 %, q100 | **−85.4 %**, 1280×1920 | q81, 38.8 dB, 6 | 1.0 s, 86 MiB |
| 48 MP | Small | −61.0 %, q100 | **−90.1 %**, 1440×1920 | q82, 39.2 dB, 5 | 1.4 s, 161 MiB |

WASM linear memory for these (browser sequence: source pane, preview, conversion) is unchanged from
PR #2: 64 / 98 / 170 MiB at 12 / 24 / 48 MP for both presets.

**Worst case: same-size re-encode of camera JPEGs** (`balanced-original`, Custom → Original size). None
is replaced; the exact result stands.

| Image | Trials | Native time | Detail |
|---|---:|---:|---:|
| 12 MP | 5 | 4.6 s | 0.6 s |
| 24 MP | 5 | 9.5 s | 1.2 s |
| 48 MP | 0 (memory cap) | 2.5 s | 2.3 s |

Without the early stop, all trials run; the earlier revision stopped after one (1.6 / 3.3 s).
Measured before the memory cap, a 48 MP same-size search needed 566 MiB of WASM memory and 14 s
(Balanced) or 29 s (Small). Auto therefore skips the same-size re-encode when its estimated working set
exceeds 320 MiB (about 28 MP RGB), and keeps the exact result with a note. 24 MP peaks at 286 MiB.
None of this applies to the Balanced and Small presets, whose size limits resize camera photos first.

**Limitation at PR #5: 4:4:4 only.** The `image` crate's JPEG encoder writes every component at
full resolution (4:4:4), so a phone's 4:2:0 JPEG had to be beaten at a lower quality. On re-encodes at the
original size this was often impossible within the guards (the rows above). The in-house encoder with
4:2:0 (section above) removes this limitation.

## Guard calibration

`gen_calibration.py` writes 44 lossless reference images (Pillow's built-in font, fixed seeds, public
scikit-image photographs):

| Category | Images |
|---|---|
| photo | 10 pristine photographs and textures |
| camera | 8 upscaled photographs with sensor-like noise, plus the same 8 after a phone-like 4:2:0 q92 JPEG round trip |
| text | 6: 9–16 px text, dark or grey on light, coloured, inverse, plus 2 scans |
| drawing | 6: 1 px CAD lines with labels, moiré hatching, chessboard, logo, phantom, colour bars |
| gradient | 5 smooth gradients, with and without dither, one after a q92 JPEG round trip |
| screenshot | 1 UI table with small labels |

`guard_calibration` encodes each image with the production encoder at q30–100 (17 steps; the table below is
PR #5's run with the `image` encoder at 4:4:4, chroma subsampling follows it), decodes it
independently, and writes every metric and each policy's verdict. The table shows the lowest quality
from which that quality and every higher one pass, as a per-category median (range). "Never" means no
quality passes.

| Category | N | 35 dB alone | **Balanced** (guards + 35 dB) | 30 dB alone | **Small** (Compact guards + 30 dB) | Strict guards |
|---|---:|---|---|---|---|---|
| photo | 10 | 75 (30–85) | 85 (75–90) | 35 (30–80) | **85** (55–88) | 95 (80–98) |
| camera, noisy PNG | 8 | 50 (30–75) | **86.5** (80–92) | 30 | **77.5** (50–92) | 98 (98–100) |
| camera, after a q92 4:2:0 JPEG | 8 | 50 (30–75) | 85 | 30 | **72.5** (60–85) | 89 (88–92) |
| text | 6 | 70 (50–88) | 85 (75–94) | 45 (30–70) | 75 (65–88) | 98 (80–98) |
| drawing | 6 | 57.5 (30–75) | **86.5** (60–96) | 30 (30–55) | **80** (55–96) | 90 (70–94) |
| screenshot | 1 | 75 | **90** | 40 | **90** | 98 |
| gradient | 5 | 30 | 85 (30–85) | 30 | 65 (30–70) | 88 (30–100) |

Policies `medafold-guard-3-balanced` / `-compact` (with the faint-detail guard below). Medians that moved
are in bold; before the faint-detail guard (`guard-2`) they were:

| Category | Balanced: guard-2 → guard-3 | Small: guard-2 → guard-3 |
|---|---|---|
| photo | 85 → 85 | **75 → 85** |
| camera, noisy PNG | **77.5 → 86.5** | **50 → 77.5** |
| camera, after a q92 4:2:0 JPEG | 85 → 85 | **70 → 72.5** |
| text | 85 → 85 | 75 → 75 |
| drawing | **85 → 86.5** | **75 → 80** |
| screenshot | **88 → 90** | **85 → 90** |
| gradient | 85 → 85 | 65 → 65 |

Strict verdicts are identical on all 748 calibration rows and all detail rows.

**Chroma-subsampled candidates (measured with guard-2, before the faint-detail guard).** The same sweep run through the in-house encoder at 4:4:4, 4:2:2 and
4:2:0 (`guard_calibration … 444,422,420`):
- **4:4:4 matches the table above** in every Balanced cell, and in all but two text cells otherwise (Small range 60–88 vs 55–88, Strict median 95 vs 98). The quantization rule is the same; the two DCTs differ only in last-bit rounding.
- **4:2:2** passes at about the same qualities as 4:2:0 (see the CSV). The search does not use it.

The table gives the lowest passing quality, 4:4:4 → 4:2:0, as a median (range). "Never ×n" counts
images where no quality passes. The bytes compare 4:2:0 with 4:4:4, each at its own lowest passing
quality, where both pass:

| Category | Balanced | 4:2:0 bytes | Small | 4:2:0 bytes | Strict | 4:2:0 bytes |
|---|---|---:|---|---:|---|---:|
| photo (10) | 85 (75–90) → 85 (75–94), never ×2 | +1.3 % | 75 (55–85) → 77.5 (55–85) | −1.3 % | 95 (80–98) → 92 (80–96), never ×3 | −4.4 % |
| camera, noisy PNG (8) | 77.5 (60–90) → 86.5 (65–90) | −4.8 % | 50 (40–75) → 67.5 (50–75) | +3.9 % | 98 → 98 | −24.4 % |
| camera, after q92 4:2:0 (8) | 85 → 82.5 (80–88) | −15.2 % | 70 (60–80) → 62.5 (55–80) | −21.0 % | 89 (88–92) → 90 (88–92) | −10.0 % |
| text (6) | 85 (75–94) → 85 (75–85), never ×1 | −4.0 % | 75 (60–88) → 75 (60–80), never ×1 | −4.2 % | 95 → 94, never ×1 | −5.2 % |
| drawing (6) | 85 (60–88) → 75 (60–85), never ×2 | −6.0 % | 75 (55–80) → 65 (50–92), never ×1 | −1.1 % | 90 → 86.5, never ×2 | −4.2 % |
| screenshot (1) | 88 → never | – | 85 → never | – | 98 → never | – |
| gradient (5) | 85 (30–85) → 75 (30–85) | −20.3 % | 65 (30–70) → 60 (30–70) | −29.7 % | 88 → 65 | −15.8 % |

Where 4:2:0 never passes Balanced: `text-colour` (red and blue 9–11 px text), `screenshot-table`,
`drawing-cad`, `drawing-sk-logo`, `photo-coffee` and `photo-motorcycle_left` (saturated edges). Under
Small, only the first three. No threshold was changed for 4:2:0. The guards measure luma structure and
RGB error, and the chroma loss that matters shows up as RGB error on saturated edges. 4× crops:
- `text-colour` at 4:2:0 desaturates and smears red text even at q100. The p99-error guard rejects it (45 code values against a limit of 12), and the search writes 4:4:4 (q93, visually equal to the source).
- `text-dark` at 4:2:0 q83 is indistinguishable from 4:4:4.
- `photo-coffee` at 4:2:0 shows a slight colour fringe on its red rim. It fails Balanced on p99 error at q85 and on worst-tile RMSE at q94–100.

How the limits were set:
- **PSNR alone accepts visible damage.** At 35 dB the text and drawing images pass at q50–75, where 3× crops showed blurred 9–11 px labels. Gradients pass at q30 with obvious 8×8 blocks in contrast-stretched views. The policies add guards that PSNR does not measure.
- **Worst-tile SSIM is a poor damage signal on grain.** Linear-light SSIM on noisy tiles mostly measures how well the noise is reproduced: a dithered sky reaches mean SSIM 0.957 at 43.7 dB. Strict's 0.94 worst-tile limit is why it needs q98–100 on noisy camera images. Balanced and Compact keep SSIM as a mean limit, a 1st-percentile tile limit and a low worst-tile floor (0.40 / 0.30). Text and lines are protected by p99 / max error, tile-RMSE percentiles and the strong-edge guards instead.
- **Blocking guard.** For smooth tiles it compares the error step across 8×8 block boundaries (B) with the step inside blocks (I), as (B − I) / (1 + I), and applies only with at least 64 smooth tiles. Balanced allows 0.30 and Compact 0.45. It sets the Balanced floor on gradients (q85) and stops most same-size re-encodes of already-compressed JPEGs.
- Visual checks of 3× crops: text and CAD labels are clean from about q80–85. Noisy crops lose grain below about q85, which Balanced (q60–90 on noisy camera images) and Compact (q40–75) accept, so expect softened grain in those profiles. Gradients show 8×8 blocking at q40–60, which motivated the blocking guard.
- The policies are engineering checks calibrated on this set, not a perceptual model or a guarantee for measurement images. Strict (`medafold-guard-1`) is unchanged.

### Faint-detail guard (guard-3)

The guard-2 policies missed faint detail on smooth or near-black backgrounds (see the validation below):
linear-light SSIM compresses dark values, and a +10 scratch or +6 text is far below every error limit.
guard-3 adds one metric with two limits, the same for Balanced and Compact.

- **Domain.** CIELAB L\* of the BT.709 luminance, so near-black steps keep their weight (about 0.55 L\*
  per code value at code 23, 0.37 at code 150). The cube root comes from a Newton-built table, so native and
  WASM compute identical values.
- **Detail.** 3×3 high-pass H = L\* − mean of the 3×3 neighbourhood. In each 8×8 tile, σ = 1.4826 ×
  median |H_ref|. A pixel is detail if |H_ref| ≥ max(1.25 L\*, 2σ) and at least two of its 8 neighbours are
  detail of the same sign (lines, strokes and blobs; isolated noise rarely qualifies).
- **Contrast masking.** Only tiles with σ ≤ 1.5 L\* take part. Detail inside texture or strong grain is
  masked by it and left to the error and edge guards.
- **Loss.** Per 32×32 region with at least 16 detail pixels: Σ(H_ref − H_cand)² / ΣH_ref² (0 kept,
  1 gone). Limits: worst region ≤ **0.50**; worst region with mean L\* ≤ 15 (about code 40) ≤ **0.30**.
- **Margins.** Scratch: 0.61 at q88 and 0.51 at q89 (rejected), 0.32 at q90 (accepted). Dark detail:
  0.37 at q87 and 0.33 at q88 (rejected by the dark limit), 0.22 at q89 (accepted). With a dark limit of
  0.45 the dense ladder exposed q87 passing at 0.74 retention; the general limit cannot be raised to 0.6,
  because the scratch's q87 (0.59) would then pass at 0.80 retention.
- **What it moves and why.** In the Small calibration rows that moved, the general limit fires on faint
  whiskers, building and window edges, the phantom's low-contrast ellipse rims and lunar speckle (all
  genuine faint detail). The dark limit fires on the shadows of the noisy camera images: their grain is
  2× upscaled and therefore coherent, which at this sensitivity cannot be told apart from 6-level text.
  Every variant that ignored that grain (k = 2.5, ≥ 3 neighbours, ≥ 32 pixels per region) also lost the
  dark-detail case (back to q40–60). This is the price of the ≥ 0.85 retention target on Small.
- **Cost.** About +0.09 s per 5 MP trial (encode + decode + every metric: 0.24 → 0.33 s, native),
  mostly the reference's L\* being recomputed for every candidate; caching it per search would remove
  about half. The corpus benchmark above was measured with guard-2 and has not been re-run.

## Engineering-detail validation

`gen_detail.py` writes 8 matched pairs that differ only by a small, faint feature an inspection photo may
need to keep. `detail_retention` compresses both images of a pair with the production encoder, at
q40–100, at 4:4:4 and at 4:2:0. Inside the feature's box it measures *retention*: the projection of the
decoded difference onto the original difference. 1.0 means the feature is intact, 0.5 half its contrast,
0 gone.

**Faint-detail guard (guard-3), `image` encoder at 4:4:4.** Qualities 40–75 in steps, then every quality 80–100 (the search bisects, so it can land between steps).
guard-2 is the policy before the faint-detail guard.

| Feature | Retention at q100 | Strict guards (38 dB) | Balanced guard-2 | **Balanced guard-3** (floor 60) | Small guard-2 | **Small guard-3** (floor 40) |
|---|---:|---|---|---|---|---|
| 1 px crack, −18 levels, gravel texture | 0.99 | q96, 1.00 | q65, 0.95 | q70, 0.97 | q50, 0.92 | q70, 0.97 |
| 1 px crack, −14 levels, brick texture | 0.98 | q96, 0.99 | q65, 0.90 | q80, 0.94 | q40, 0.79 | q80, 0.94 |
| 1 px scratch, +10 levels, brushed metal | 0.94 | q95, 0.94 | q60, 0.52 | **q90, 0.84** | q40, 0.41 | **q90, 0.84** |
| 9 px serial number on a photograph | 0.98 | q97, 0.98 | q87, 0.96 | q87, 0.96 | q75, 0.88 | q87, 0.96 |
| 10 px measurement label on a noisy photo | 0.99 | q99, 0.99 | q81, 0.97 | q81, 0.97 | q65, 0.92 | q80, 0.96 |
| 1 px coloured wires on a dark noisy cabinet | 0.98 | q93, 0.99 | q84, 0.97 | q84, 0.97 | q75, 0.95 | q75, 0.95 |
| 3×3 px pit, −30 levels, in a 12 MP photo | 0.98 | q99, 0.98 | q75, 0.87 | q75, 0.87 | q50, 0.99 | q50, 0.99 |
| Near-black text and line, +6–8 levels at code ~20 | 0.93 | q40, 0.18 | q60, 0.72 | **q89, 0.92** | q40, 0.18 | **q89, 0.92** |

(guard-2 columns at qualities 80–100 are from the same dense ladder, so they can differ by one step from
the earlier coarse-ladder table.)

- With guard-3 every feature keeps at least 0.84 of its contrast in both presets: the scratch 0.84 at q90
  (0.83 at q89 and 0.80 at q88 are rejected), the near-black detail 0.92 at q89. The crack on brick rises
  from 0.79 to 0.94 in Small.
- **Strict is unchanged** and still accepts the near-black detail at q40 (0.18): guard-1 has no faint-detail
  guard and is versioned separately. Use Balanced or Small for that protection, or Detail.
- **Still not inspection or measurement evidence.** The validation covers 8 synthetic features. 0.84–0.92 is
  still loss. Grain finer than the guard's sensitivity, and detail inside texture, rely on the guard-2
  checks. And Balanced and Small **resize** to 2560 / 1920 px before encoding, while every guard compares with
  the resized reference: a 1 px feature in a larger photo is attenuated by the resize itself, which no
  JPEG guard can see. Always retain the original files as authoritative engineering evidence. Detail
  provides lossless optimization for supported JPEG and PNG files (every DCT coefficient or sample is
  kept). HEIC compatibility conversions in Auto, Detail included, are lossy JPEG conversions and may
  introduce generation loss.

**Chroma sampling (in-house encoder, measured with guard-2, before the faint-detail guard).** For each preset and sampling, the settled quality is the lowest one from which every higher quality
passes the policy's guards and the preset PSNR, never below the policy floor. The table shows whichever
of the two settled candidates is smaller after Huffman optimization, which is the one the search
delivers when its trials reach both. A 4:4:4 cell in brackets means retention differs by ≥ 0.02.

| Feature | Retention at q100, 4:4:4 / 4:2:0 | Strict guards (38 dB) | **Balanced** (floor 60) | **Small** (floor 40) |
|---|---|---|---|---|
| 1 px crack, −18 levels, gravel texture | 0.99 / 0.99 | q96 4:2:0, 1.00 | q65 4:2:0, 0.95 | q50 4:2:0, 0.92 |
| 1 px crack, −14 levels, brick texture | 0.98 / 0.98 | q96 4:2:0, 0.99 | q65 4:2:0, 0.90 | q40 4:2:0, 0.79 |
| 1 px scratch, +10 levels, brushed metal | 0.94 / 0.94 | q96 4:2:0, 0.96 | q60 4:2:0, 0.52 | q40 4:2:0, 0.41 |
| 9 px serial number on a photograph | 0.98 / 0.97 | q98 4:4:4, 0.98 | q88 4:4:4, 0.96 | q75 4:4:4, 0.88 |
| 10 px measurement label on a noisy photo | 0.99 / 0.87 | q100 4:4:4, 0.99 | q85 4:4:4, 0.98 | q75 4:2:0, 0.85 (4:4:4: q65, 0.92) |
| 1 px coloured wires on a dark noisy cabinet | 0.98 / 0.69 | q94 4:4:4, 0.99 | q85 4:4:4, 0.96 | q75 4:4:4, 0.95 |
| 3×3 px pit, −30 levels, in a 12 MP photo | 0.98 / 0.98 | q100 4:2:0, 0.98 | q75 4:2:0, 0.86 | q50 4:2:0, 0.99 |
| Near-black text and line, +6–8 levels at code ~20 | 0.92 / 0.92 | q40 4:2:0, 0.19 | q60 4:2:0, 0.72 | q40 4:2:0, 0.19 |

- Most features survive Balanced at 0.86 or more and Small at 0.79 or more.
- **Coloured detail is where 4:2:0 matters.** At q100, 4:2:0 keeps only 0.69 of the 1 px coloured wires and 0.87 of the measurement label. For the wires, no 4:2:0 quality passes any policy, so 4:4:4 is delivered with about the retention it had with the `image` encoder (Balanced 0.96 vs 0.97; the two DCTs round differently). For the label, only Small accepts 4:2:0 (q75, 0.85 instead of 0.92 at 4:4:4 q65, 4 % smaller). Luma-only features (cracks, scratch, pit, near-black detail) keep the same retention at 4:2:0, in smaller files.
- **Low-contrast features in smooth or dark areas are not protected.** Balanced halves the scratch, and no guard notices the near-black detail: every policy accepts q40 there, Strict included. That gap is inherited from `medafold-guard-1`, which neither PR #5 nor this PR changes.
- Balanced and Small are therefore **not suitable for inspection or measurement evidence**. Always retain the original files as authoritative engineering evidence. Detail provides lossless optimization for supported JPEG and PNG files (every DCT coefficient or sample is kept). HEIC compatibility conversions in Auto, Detail included, are lossy JPEG conversions and may introduce generation loss.
- A guard for low-contrast or dark-region detail (local contrast in a perceptual domain, for example) is follow-up work. It would need its own calibration against this set.

**Combined: guard-3 with the in-house 4:2:0 / 4:4:4 encoder (re-run on the merged tree).** Same method as
the chroma table above (settled quality per sampling, the smaller file after Huffman optimization is shown):

| Feature | **Balanced** (floor 60) | **Small** (floor 40) |
|---|---|---|
| 1 px crack, −18 levels, gravel texture | q70 4:2:0, 0.97 | q70 4:2:0, 0.97 |
| 1 px crack, −14 levels, brick texture | q80 4:2:0, 0.94 | q80 4:2:0, 0.94 |
| 1 px scratch, +10 levels, brushed metal | q90 4:2:0, 0.84 | q90 4:2:0, 0.84 |
| 9 px serial number on a photograph | q87 4:4:4, 0.96 | q88 4:2:0, 0.96 |
| 10 px measurement label on a noisy photo | q81 4:4:4, 0.97 | q80 4:2:0, 0.85 (4:4:4: q80, 0.96) |
| 1 px coloured wires on a dark noisy cabinet | q84 4:4:4, 0.97 | q75 4:4:4, 0.95 |
| 3×3 px pit, −30 levels, in a 12 MP photo | q75 4:2:0, 0.86 | q50 4:2:0, 0.99 |
| Near-black text and line, +6–8 levels at code ~20 | q89 4:2:0, 0.92 | q89 4:2:0, 0.92 |

The faint-detail guard measures L\* only, so 4:2:0 settles at the same quality as 4:4:4 for luma features
and keeps their retention (scratch 0.84, near-black detail 0.92) in smaller files. Every feature keeps at
least 0.84 in both presets; the coloured measurement label under Small (0.85 at 4:2:0) remains the one
measurable chroma cost.

## Results of PR #2 (the `deployment` baseline above)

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
