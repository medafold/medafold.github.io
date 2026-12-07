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
# 7. Explicit-JPEG search on the calibration set (profiles jpg-balanced, jpg-small: adaptive search
#    from q85 / q75 with the Balanced / Compact guards)
cargo run --release --example photo_benchmark -- WORK/calib/manifest.csv WORK/calib-search jpg-balanced,jpg-small
```

`photo_benchmark` writes `native.csv` / `native.jsonl` with the columns required by the plan
(`id, category, source_sha256, …, independent_decode_ok, notes, platform, build_profile`).
`effective_retained_bytes` is the original size for a retained original and the emitted size otherwise;
`savings_pct = 100 × (1 − effective/source)`. Retained originals count as 0 %, never 100 %.
`jpeg_sampling` (`4:2:0`, `4:4:4` or `grayscale`) and `jpeg_content` describe an accepted guarded JPEG.
`output_sha256` (native and `wasm_bench.mjs`) is the emitted file's hash, for native/WASM comparison.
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

## Results: in-house JPEG encoder with 4:2:0 chroma (this branch)

The guarded JPEG search used to encode its candidates with the `image` crate's encoder, which writes
only 4:4:4. Candidates now come from an in-house baseline encoder front end
(`src/photo_opt/jpeg/encoder.rs`): fixed-point BT.601 YCbCr, 4:2:0 / 4:2:2 box downsampling with
libjpeg's alternating bias, libjpeg's integer DCT, the Annex K tables scaled by quality,
quantization with the `image` encoder's rule, interleaved MCUs, and Huffman coding through the
existing `entropy::Writer`. At each quality a colour candidate is tried at 4:2:0 first. 4:4:4 is
tried at the same quality only if 4:2:0 fails a guard, and only while that failed candidate is
smaller than both the size limit and the best passing file. Every candidate is decoded by the
`image` crate and checked against every guard, unchanged. Baseline: PR #5 head (`99f65f2`), which
uses the `image` encoder at 4:4:4. Both were run in the same session with the same machine,
corpus and method (native release build, median of 3 runs).

| Profile | Files | Savings: baseline | Savings: this branch | Median / p95 ms: baseline | Median / p95 ms: this branch | Same-size re-encodes accepted |
|---|---|---:|---:|---|---|---|
| detail | all (82) | 3.26 % | 3.26 % (identical bytes) | 18 / 130 | 17 / 162 | – |
| balanced | all (82) | 29.17 % | **29.67 %** | 33 / 151 | 55 / 276 | 12 → **20** |
| balanced | JPEG (39) | 43.82 % | **45.19 %** | 35 / 203 | 121 / 368 | |
| balanced | PNG (43) | 20.82 % | 20.82 % (identical bytes) | 32 / 134 | 28 / 157 | |
| small | all (82) | 37.78 % | **38.69 %** | 31 / 192 | 63 / 262 | 12 → **27** |
| small | JPEG (39) | 58.21 % | **60.73 %** | 31 / 198 | 124 / 350 | |
| small | PNG (43) | 26.14 % | 26.14 % (identical bytes) | 28 / 131 | 28 / 138 | |
| balanced-original | JPEG (39) | 5.77 % | **17.89 %** | 40 / 203 | 111 / 388 | 12 → **21** |

Invariants over all 328 rows: 0 errors, 0 Auto outputs ≥ source, and every encoded row decodes
independently. Detail and all PNG output are byte-identical to the baseline. Peak RSS is unchanged
(max 105 / 84 MiB for Balanced / Small).

**Same-size re-encodes of standard JPEGs** (the goal of this change). Balanced newly beats the exact
result on the q85 standard and optimized JPEGs of all four photographs by 5.5–7.7 %, at q80–81 4:2:0.
Small newly beats 15 JPEGs: q75/q85 standard, optimized and progressive, by 7.6–17.8 %. Those beaten
before shrink further: `chelsea-q95` −17.8 % (Balanced) and −20.3 % (Small), `chelsea-exif-orient6`
−23.1 % / −25.3 %, and `sk-retina` −30.2 % / −40.6 %. Accepted guarded JPEGs: Balanced 21 at
q72–90, 36.1–45.3 dB; Small 28 at q58–80, 33.3–42.1 dB. Per-file worst case against the baseline:
+1.9 % (`coffee-q95`, Balanced: q85 4:4:4 vs q84 4:4:4, because the search took a different path).
At the same quality, 4:4:4 candidates are within ±0.2 % of the baseline's. 18 (Balanced) and 11
(Small) JPEGs are still not re-encoded at the same size, because no candidate passing the guards is
≥ 5 % smaller. They are the q60 standard files of the four photographs, plus their q75 files (Balanced;
motorcycle in Small), the q85 progressive files (Balanced), four Go test files, `sk-rocket` and
`sk-hubble_deep_field`.

**Camera-like images** (`gen_camera.py`: 4:2:0 q92 JPEG with EXIF orientation 6, and a PNG):

| Image | Profile | Baseline | This branch | Quality, PSNR, trials | Native time, peak RSS | WASM time, peak linear memory |
|---|---|---|---|---|---|---|
| 12 MP JPEG | Balanced, original size | Exact result kept (−0.7 %) | **−15.2 %**, 3000×4000 | q88 4:2:0, 44.1 dB, 7 | 7.7 s (was 1.7 s), 88 MiB | 9.6 s (was 4.0 s), 145 MiB (unchanged) |
| 24 MP JPEG | Balanced, original size | Exact result kept (−0.9 %) | **−18.8 %**, 4000×6000 | q87 4:2:0, 45.5 dB, 7 | 13.8 s (was 3.6 s), 165 MiB | 18.4 s (was 6.8 s), 286 MiB (unchanged) |
| 48 MP JPEG | Balanced, original size | Exact result | Exact result: above the 320 MiB working-set cap, unchanged | – | 3.1 s | 4.8 s |
| 12 / 24 / 48 MP JPEG | Balanced (resized) | −59.8 / −77.1 / −83.9 % | −59.8 / −77.1 / −83.9 % | q81 / q81 / q83 4:4:4, 7 trials each | 2.6 / 2.9 / 4.2 s (was 2.3 / 2.2 / 2.8 s) | WASM memory unchanged |
| 12 / 24 / 48 MP JPEG | Small (resized) | −77.7 / −85.4 / −90.1 % | −77.7 / −85.4 / **−90.5 %** | q76 / q81 / q81 4:4:4 | 1.5 / 2.1 / 2.4 s (was 1.2 / 1.3 / 1.5 s) | WASM memory unchanged |
| 12 MP PNG | all | – | identical bytes | lossless | unchanged | unchanged |

"Original size" is `balanced-original` (Custom → Original size), the Auto same-size re-encode.
The 12 and 24 MP camera JPEGs, which the baseline could not beat, now beat the exact result by
15–19 % at q87–88 4:2:0 with ≥ 44 dB. Downscaled camera output is sharp and full of fine colour detail.
There, 4:2:0 fails a guard at every quality the search reaches, so the result stays 4:4:4 and the
4:2:0 attempts cost 0.3–1.4 s more. WASM peak linear memory is unchanged in every row; the encoder
streams one MCU row at a time (O(width) besides its output). The one exception is the browser
sequence for the 12 MP Balanced JPEG, 64 → 78 MiB, most likely allocator growth over the extra
trials. It stays below the 24 MP figure (98 MiB).

**Production WASM** (`wasm_bench.mjs`, Node, same corpus): sizes as native. Balanced JPEG median /
p95 51 / 359 → 160 / 488 ms, Small 46 / 352 → 132 / 542 ms; PNG and Detail unchanged.
**Determinism:** all 104 JPEG outputs that both builds wrote (Detail, Balanced and Small, 49 of them
guarded candidates from the new encoder) have identical SHA-256 on native x86-64 and wasm32. The
encoder uses integer arithmetic only; `output_is_pinned` pins a digest of its output for three
samplings × three qualities. The only native/WASM difference is still the resized stress PNG
(Lanczos `sin`, unchanged by this branch, see below).

**Full web app in headless Chromium** (`browser_memory.py`, Balanced): largest process / all Chromium /
batch done, baseline → this branch. 48 MP JPEG: 384 → 372 MiB / 878 → 862 MiB / 9.3 → 9.9 s.
24 MP JPEG: 294 → 296 MiB / 784 → 786 MiB / 8.0 → 7.2 s. Batch of the 12/48/24 MP JPEGs and the
12 MP PNG: 377 → 377 MiB / 870 → 869 MiB / 23.2 → 24.1 s. No page errors.

**Calibration on chroma-subsampled candidates.** The sweep below reran every reference image at
4:4:4, 4:2:2 and 4:2:0. At 4:4:4 the lowest passing qualities match the previous `image`-encoder
sweep in every Balanced cell and in all but two text cells (Small range 60–88 vs 55–88, Strict
median 95 vs 98). The quantization rule is the same, and the DCTs differ only in last-bit rounding. Lowest
passing quality, as a median (range); "never ×n" counts images where no quality passes. The bytes
compare 4:2:0 with 4:4:4, each at its own lowest passing quality, where both pass:

| Category | Balanced: 4:4:4 → 4:2:0 | 4:2:0 bytes | Small: 4:4:4 → 4:2:0 | 4:2:0 bytes | Strict: 4:4:4 → 4:2:0 | 4:2:0 bytes |
|---|---|---:|---|---:|---|---:|
| photo (10) | 85 (75–90) → 85 (75–94), never ×2 | +1.3 % | 75 (55–85) → 77.5 (55–85) | −1.3 % | 95 (80–98) → 92 (80–96), never ×3 | −4.4 % |
| camera, noisy PNG (8) | 77.5 (60–90) → 86.5 (65–90) | −4.8 % | 50 (40–75) → 67.5 (50–75) | +3.9 % | 98 → 98 | −24.4 % |
| camera, after q92 4:2:0 (8) | 85 → 82.5 (80–88) | −15.2 % | 70 (60–80) → 62.5 (55–80) | −21.0 % | 89 (88–92) → 90 (88–92) | −10.0 % |
| text (6) | 85 (75–94) → 85 (75–85), never ×1 | −4.0 % | 75 (60–88) → 75 (60–80), never ×1 | −4.2 % | 95 → 94, never ×1 | −5.2 % |
| drawing (6) | 85 (60–88) → 75 (60–85), never ×2 | −6.0 % | 75 (55–80) → 65 (50–92), never ×1 | −1.1 % | 90 → 86.5, never ×2 | −4.2 % |
| screenshot (1) | 88 → never | – | 85 → never | – | 98 → never | – |
| gradient (5) | 85 (30–85) → 75 (30–85) | −20.3 % | 65 (30–70) → 60 (30–70) | −29.7 % | 88 → 65 | −15.8 % |

4:2:2 passes at about the same qualities as 4:2:0 (in the CSV); the search does not use it. Where
4:2:0 never passes Balanced: `text-colour` (red and blue 9–11 px text), `screenshot-table`,
`drawing-cad`, `drawing-sk-logo`, `photo-coffee` and `photo-motorcycle_left` (saturated edges; p99 or
worst-tile RMSE). Under Small: the first three only.

Do the guards still catch colour-edge and text damage on 4:2:0? Yes. 4× crops showed:
- `text-colour` at 4:2:0 desaturates and smears red text even at q100. The p99-error guard rejects
  it (45 code values against a limit of 12), and the search writes 4:4:4 (q93, visually equal to the
  source).
- `text-dark` at 4:2:0 q83 is indistinguishable from 4:4:4.
- The red rim of `photo-coffee` at 4:2:0 shows a slight colour fringe and fails Balanced: p99 at
  q85, worst-tile RMSE at q94–100.
- No guard threshold was changed. The guards measure luma structure and RGB error, so chroma loss
  that matters shows up as RGB error on saturated edges.

The explicit-JPEG search (`jpg-balanced`, `jpg-small` on the calibration set, against the baseline's
4:4:4 search): total −9.3 % (Balanced) and −10.3 % (Small).

| Category | Balanced | Small |
|---|---:|---:|
| camera after q92 4:2:0 | −17.0 % | −22.5 % |
| gradients | −26.2 % | −35.6 % |
| camera, noisy PNG | −7.1 % | −7.1 % |
| photos | −2.3 % | −3.0 % |
| text | −2.4 % | −2.5 % |
| drawings | −2.4 % | −2.4 % |
| screenshot | 0.0 % | 0.0 % |

No image is larger than with the baseline. The cost is encodes: photos 58 → 90, camera images
91 → 131 (Balanced). The content class (share of identical adjacent pixel pairs, `graphic` at
≥ 350 ‰) is reported in the notes and the CSV but does not steer the search. Gating 4:4:4 on it
was tried first. It lost up to 40 % on clean noisy images, where 4:2:0 passes only at a high
quality and 4:4:4 at a much lower one, and 20 % on the 12 MP camera JPEG at Small. The size-based
rule above replaced it.

**Not done:** no trellis quantization, per-image tables or progressive output; no perceptual chroma
metric. The guards above were calibrated on this set, not on real phone photos.

## Results: guarded compression for Balanced and Small (PR #5)

Same machine, corpus and method as the PR #2 results below (native release build, median of 3 measured
runs per file). Baseline = `deployment` (PR #2) with its presets, run in the same session.

| Profile | Files | Savings: `deployment` | Savings: this PR | Median / p95 ms: `deployment` | Median / p95 ms: this PR |
|---|---|---:|---:|---|---|
| detail | all (82) | 3.26 % | 3.26 % (identical bytes) | 17 / 129 | 15 / 116 |
| balanced | all (82) | 16.63 % | **29.17 %** | 16 / 116 | 32 / 122 |
| balanced | JPEG (39) | 9.26 % | **43.82 %** | 13 / 41 | 33 / 178 |
| balanced | PNG (43) | 20.82 % | 20.82 % (identical bytes) | 31 / 116 | 27 / 119 |
| small | all (82) | 21.20 % | **37.78 %** | 19 / 124 | 27 / 122 |
| small | JPEG (39) | 12.52 % | **58.21 %** | 13 / 43 | 28 / 200 |
| small | PNG (43) | 26.14 % | 26.14 % (identical bytes) | 34 / 124 | 26 / 120 |

Invariants over all 246 rows: 0 Auto outputs ≥ source, 0 errors, every exact row re-decoded
independently with identical samples, every encoded row decodes. Detail output is byte-identical to
`deployment` on all 82 files, and PNG output is byte-identical in every profile.

**Guarded JPEG results.** `deployment` accepted one guarded JPEG per profile (the resized stress file, at
q97 and q100, PSNR ≥ 45.2 dB). This PR accepts 13 per profile: the same stress file, now at q84 (Balanced)
and q77 (Small), plus 12 same-size re-encodes.

| Profile | Accepted | Quality | RGB PSNR | Per-file saving vs. the exact result |
|---|---:|---|---|---|
| Balanced (start q85, ≥ 35 dB, Balanced policy) | 13 | q72–93 (median 84) | 36.1–47.4 dB | 11–70 % |
| Small (start q75, ≥ 30 dB, Compact policy) | 13 | q58–80 (median 76) | 33.3–45.2 dB | 34–75 % |

Not re-encoded at the same size, each with the reason in the notes:
- 24 JPEGs already at q85 or lower: standard, optimized and progressive variants, and Go test files. Both profiles keep the exact result or the original, for one of two reasons. Either the passing candidate from the 4:4:4 encoder (see below) is larger than the source (12–43 % larger where a candidate passed), or the first trial fails smooth-region blocking while already too large, which ends the search after one trial.
- Files the container gate refuses: an Adobe Ducky APP12 segment, and a COM segment while metadata preservation is on.

Same-size searches that cannot win are cut short. A failing candidate already at least as large as the
size it must beat ends the search, which cut the trial total from 202 to 130 (Balanced) and from 212 to
115 (Small) with identical output bytes.

**Latency.** JPEGs now get a search where they used to get only lossless optimization: Balanced JPEG
median 13 → 33 ms and p95 41 → 178 ms; resized stress file 1.8 s (2.8 s worst run), Small 1.1 s.
PNG and Detail timings are unchanged within noise.

**Camera-like JPEGs** (`gen_camera.py`: 4:2:0 q92 with EXIF orientation 6):

| Image | Profile | `deployment` | This PR | Quality, PSNR, trials | Time, peak RSS |
|---|---|---|---|---|---|
| 12 MP | Balanced | Original retained (q90–97 failed or too large) | **−59.8 %**, 1920×2560 | q81, 41.5 dB, 6 | 2.1 s, 59 MiB |
| 24 MP | Balanced | −39.7 %, q97 | **−77.1 %**, 1707×2560 | q81, 40.8 dB, 6 | 2.0 s, 92 MiB |
| 48 MP | Balanced | −60.7 %, q97 | **−83.9 %**, 1920×2560 | q83, 41.4 dB, 6 | 2.6 s, 166 MiB |
| 12 MP | Small | Original retained | **−77.7 %**, 1440×1920 | q76, 38.6 dB, 5 | 1.0 s, 50 MiB |
| 24 MP | Small | −40.9 %, q100 | **−85.4 %**, 1280×1920 | q81, 38.8 dB, 6 | 1.2 s, 86 MiB |
| 48 MP | Small | −61.0 %, q100 | **−90.1 %**, 1440×1920 | q82, 39.2 dB, 5 | 1.5 s, 161 MiB |

WASM linear memory for these (browser sequence: source pane, preview, conversion) is unchanged from
PR #2: 64 / 98 / 170 MiB at 12 / 24 / 48 MP for both presets.

**Worst case: same-size re-encode of camera JPEGs** (`balanced-original`, Custom → Original size). None
is replaced. At 12 and 24 MP the first candidate (q85) fails smooth-region blocking and is already larger
than 95 % of the exact result, so one trial runs (native 1.6 / 3.3 s vs. Detail 0.8 / 1.4 s). Measured
before the memory cap, a 48 MP same-size search needed 566 MiB of WASM memory and 14 s (Balanced) or
29 s (Small, which saved 24 %). Auto therefore skips the same-size re-encode when its estimated working
set exceeds 320 MiB (about 28 MP RGB) and keeps the exact result with a note. 24 MP peaks at 286 MiB.

**Limitation at PR #5: 4:4:4 only.** The `image` crate's JPEG encoder writes every component at
full resolution (4:4:4), so a phone's 4:2:0 JPEG had to be beaten at a lower quality, which on
same-size re-encodes was often impossible within the guards (the rows above). The in-house encoder
front end with 4:2:0 (section above) removes this limitation.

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

`guard_calibration` encodes each image with the production encoder at q30–100 (17 steps), decodes it
independently, and writes every metric and each policy's verdict. The table shows the lowest quality
from which that quality and every higher one pass, as a per-category median (range). "Never" means no
quality passes. The table is 4:4:4 (the PR #5 sweep with the `image` encoder; the in-house encoder gives the
same values except two text cells). 4:2:0 and 4:2:2 results are in the 4:2:0 section above.

| Category | N | 35 dB alone | **Balanced** (guards + 35 dB) | 30 dB alone | **Small** (Compact guards + 30 dB) | Strict guards |
|---|---:|---|---|---|---|---|
| photo | 10 | 75 (30–85) | 85 (75–90) | 35 (30–80) | 75 (55–85) | 95 (80–98) |
| camera, noisy PNG | 8 | 50 (30–75) | 77.5 (60–90) | 30 | 50 (40–75) | 98 (98–100) |
| camera, after a q92 4:2:0 JPEG | 8 | 50 (30–75) | 85 | 30 | 70 (60–80) | 89 (88–92) |
| text | 6 | 70 (50–88) | 85 (75–94) | 45 (30–70) | 75 (55–88) | 98 (80–98) |
| drawing | 6 | 57.5 (30–75) | 85 (60–88) | 30 (30–55) | 75 (55–80) | 90 (70–94) |
| screenshot | 1 | 75 | 88 | 40 | 85 | 98 |
| gradient | 5 | 30 | 85 (30–85) | 30 | 65 (30–70) | 88 (30–100) |

How the limits were set:
- **PSNR alone accepts visible damage.** At 35 dB the text and drawing images pass at q50–75, where 3× crops showed blurred 9–11 px labels. Gradients pass at q30 with obvious 8×8 blocks in contrast-stretched views. The policies add guards that PSNR does not measure.
- **Worst-tile SSIM is a poor damage signal on grain.** Linear-light SSIM on noisy tiles mostly measures how well the noise is reproduced: a dithered sky reaches mean SSIM 0.957 at 43.7 dB. Strict's 0.94 worst-tile limit is why it needs q98–100 on noisy camera images. Balanced and Compact keep SSIM as a mean limit, a 1st-percentile tile limit and a low worst-tile floor (0.40 / 0.30). Text and lines are protected by p99 / max error, tile-RMSE percentiles and the strong-edge guards instead.
- **Blocking guard.** For smooth tiles it compares the error step across 8×8 block boundaries (B) with the step inside blocks (I), as (B − I) / (1 + I), and applies only with at least 64 smooth tiles. Balanced allows 0.30 and Compact 0.45. It sets the Balanced floor on gradients (q85) and stops most same-size re-encodes of already-compressed JPEGs.
- Visual checks of 3× crops: text and CAD labels are clean from about q80–85. Noisy crops lose grain below about q85, which Balanced (q60–90 on noisy camera images) and Compact (q40–75) accept, so expect softened grain in those profiles. Gradients show 8×8 blocking at q40–60, which motivated the blocking guard.
- The policies are engineering checks calibrated on this set, not a perceptual model or a guarantee for measurement images. Strict (`medafold-guard-1`) is unchanged.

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
