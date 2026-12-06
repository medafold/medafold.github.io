# Engineering notes and release gates

## Architecture
1. The browser adapter holds File references and snapshots settings.
2. A worker loads the statically hosted WASM module; selected media enters its memory, not the network.
3. Rust decodes the input with bounded file/pixel limits. Photo quality is verified on a decoded output candidate; video is handled in YUV 4:2:0 to avoid needless RGB conversion. Rust returns output bytes and an explicit status/warnings.
4. Browser SHA-256 records source/output byte identities. A Blob and unique name are prepared.
5. If the user granted directory permission, an output file is created. Otherwise download is explicit. Optional JSON sidecar is written separately. No file is replaced intentionally.
6. Worker terminates and output references remain available until removed. Clearing/reloading loses unsaved results.

## Format handling
| Input | Output | Restrictions |
|---|---|---|
| JPEG | JPEG, PNG, WebP | Single still; preserve EXIF/ICC and standard JPEG XMP where supported. |
| PNG | PNG/JPEG/WebP | Refuse APNG; no transparent JPEG; high bit depth PNG only unless explicit approximation. |
| WebP | JPEG/PNG/WebP | Refuse animation; lossless WebP output. |
| TIFF | PNG/JPEG/WebP | First image only; specialized TIFF tags may be omitted, so originals essential. |
| HEIC/HEIF | JPEG/PNG/WebP | Primary still image only; multiple display images refused; auxiliary images/gain maps are not represented. HEVC intra decoder compatibility varies. |
| AVC or HEVC in MP4/MOV | AVC MP4 | One video track; compatible MPEG-4 audio; no extra timed metadata, encrypted data or fragmented files; even dimensions; 8-bit 4:2:0; max 4K, 10 minutes, 350 MiB. Additional codec/container features may fail. |
| RAW, GIF, AVIF, MKV, WebM, AVCHD, ProRes, AV1 video, unsupported HEIF sequences | None | Explicit unsupported input; original stays unchanged. |

For non-fragmented MP4, the muxer reconstructs media samples and chunk offsets and copies original AAC samples. It retains the movie and track headers (including times/rotation), simple edit lists, audio timing, ordinary user metadata and safe sample-entry color/aspect tags. Video is coded with I/P frames in display order and reconstructed timing. The output moov is at the end; it is not optimized for progressive streaming. No unsupported track is silently removed. Unknown format/codec details must be checked against representative files.

## Quality-first photo engine (`src/photo_opt`)
Pure Rust, no `unsafe`, no new runtime dependencies. The intent is derived from the actual settings (never from the preset label):

| Settings | Intent | JPEG source | PNG source | Other sources |
|---|---|---|---|---|
| Auto, original size | `optimize_exact` | Huffman-only optimization; coefficients verified | IDAT re-compression; samples verified | Original retained |
| Auto, max edge, image within limit | `optimize_adaptive` | Same as Auto, original size | same | Original retained |
| Auto, max edge, image above limit | `optimize_adaptive` | Container gate, resize, guarded JPEG search (quality floor) | Container gate, resize, existing PNG encoder | WebP: container gate, resize, lossless; others retained |
| JPEG / PNG / WebP | `explicit_transform` | Existing conversion semantics (larger output kept for review) | same | same |

Modules:
- `policy` — intent, signature detection (extension is not trusted), transferable metadata list.
- `png/` — strict chunk parser (CRC, IHDR combinations, PLTE/tRNS order, contiguous IDAT; APNG, interlace, dSIG, unknown critical or unsafe-to-copy chunks and data after IEND are unsupported) and strict zlib inflater (exact length, Adler-32). Default path (8/16-bit greyscale, RGB, grey+alpha, RGBA): one pass of the existing `image`/`png` encoder (default compression, adaptive filters); its IDAT stream is checked by Medafold's inflater and spliced between the original chunks. Fallback for palette and 1/2/4-bit images with ≤ 1 MiB of filtered data: Medafold's own DEFLATE encoder (hash chains, lazy matching, fixed effort, block splitting by cost, length-limited Huffman codes) on the original filters and filter None; larger palette/low-bit images report `resource_budget` without an attempt. All chunks other than IDAT are copied byte for byte in place and compared after assembly; samples are verified by an independent decoder.
- `jpeg/` — baseline (SOF0, 8-bit Huffman, single interleaved or grayscale scan) parser and entropy decoder/encoder with restart intervals, Annex K.2 optimal tables (16-bit limit), lock-step coefficient verification of the new scan against the original. Progressive, arithmetic, lossless, hierarchical, 12-bit, CMYK/Adobe-transform-2 and multi-scan files are retained.
- `verify` — SHA-256 and an independent decode (the `image` crate's decoders, not the optimizer's own code) comparing dimensions, colour type, sample digest, ICC and EXIF digests.
- `quality` — PSNR, linear-luma SSIM (mean and worst 8×8 tile), p99/max absolute error, worst tile RMSE, Sobel strong-edge error, smooth-region RMSE. Policy `medafold-guard-1`: SSIM ≥ 0.990, worst tile SSIM ≥ 0.94, p99 ≤ 10, max ≤ 32 (with p99), tile RMSE ≤ 12, edge error ≤ 0.15 (worst tile 0.30), smooth RMSE ≤ 4.0, plus the user PSNR.
- `search` — the selected quality is a floor: q first; only if a guard fails, q+3, q+7, 100 until one passes. q = 100 tries only 100. At most 4 trials (3 above 24 MP). Used for explicit JPEG and for resized Auto JPEG; never for images that need no resize. Guards run on the encoder's own output; only the accepted candidate is then Huffman-optimized (coefficients verified identical, so the guarded pixels are the written pixels). Trial byte counts are before that step.
- `exif` — in-place EXIF geometry update. Before writing, the whole TIFF structure is mapped (header; IFD0, Exif, GPS and Interoperability IFDs and IFD1; the value range of every entry). A value may only be written inside the bytes of exactly one entry; an out-of-line value that points into the header or a directory, overlaps another entry's data (maker note included) or is shared by two entries is an error, as are overlapping or repeated directories. After writing, the structure is re-parsed and every byte outside the recorded writes must be unchanged. Updated fields when pixels are resized or re-oriented (explicit and Auto): ImageWidth/ImageLength and PixelX/YDimension set to the output size; X/YResolution and FocalPlaneX/YResolution rescaled by the resize ratio so the physical size is unchanged (axes swapped for 90° orientations); SubjectArea/SubjectLocation mapped through the orientation and resize; Orientation set to 1. An unexpected type, count or offset is an error: Auto retains the original, explicit conversion omits EXIF with a note. XMP that describes dimensions or resolution (tiff:ImageWidth, exif:PixelXDimension, XResolution, SubjectArea, …) is never carried into a resized image: Auto retains, explicit omits it with a note.
- `resample` — streaming Lanczos3 resize, bit-identical to `image::imageops::resize` (same taps, weights, f32 summation order, clamping and rounding; tested on 8/16-bit grey, grey+alpha, RGB, RGBA) but holding one f32 row instead of a width × new-height × 4 f32 buffer. Pixels are resized first and rotated afterwards, so no full-resolution rotated copy is made either. Used for every resize and the source reference. The complete transformation is therefore not universally bit-identical to the previous rotate-then-resize: without an orientation it is identical; with orientations 2–8 the passes run in a different order or direction relative to the upright image, and a differential test over all eight orientations (8/16-bit, opaque and transparent) bounds the difference at one code value per sample (0.18 % of samples differed in the test).
- `strip` — with metadata preservation off, exact results drop EXIF (replaced by a one-entry orientation EXIF when the orientation is not 1), XMP, IPTC, COM and PNG tEXt/zTXt/iTXt/tIME/eXIf; ICC, JFIF/Adobe and colour chunks stay. The result is re-verified (samples, ICC, orientation) by the independent decoder.
- Container gate (Auto resize only): JPEG must walk cleanly from SOI to a final EOI for any coding process, with no appended bytes, gain maps/MPF, unrecognized or signed (APP11/JUMBF) segments; every APPn/COM segment in the file is inspected, including those between progressive scans and before EOI. PNG must pass the strict chunk parser and contain only allowlisted chunks (see below). WebP must walk chunk by chunk to exactly the declared RIFF size (padding included) and contain only VP8/VP8L/VP8X/ALPH/ICCP/EXIF (and XMP only when preservation is off); animation and unknown application chunks retain the original. EXIF that will be carried must pass a dry run of the geometry update. Truncation is an error; anything else retains the original. Metadata that the re-encode cannot carry retains the original while preservation is on.
- `budget` — 48 MP / 12000 px product limits; 80 MiB filtered PNG data for the exact path; 448 MiB working estimate for the adaptive path. Limits depend only on input size, never on elapsed time.

Decisions are recorded in `Info.photoAudit` (decision, reason code, intent, method, verification kind, source format/size/bit depth, actual JPEG quality, accepted bytes, trials, metrics, thresholds, policy version, metadata status, limitations). No Auto path (exact or resized) writes an output that is not strictly smaller; equal-or-larger results become `retained_original` with empty output bytes. Spec-invalid input (bad CRC, truncated scan or zlib stream, missing EOI/IEND) is an error and produces nothing, even when a lenient decoder could render it.

Limitations: the JPEG optimizer does not convert to progressive or apply trellis quantization; PNG optimization does not reduce bit depth, palette or colour type (that would change the stored samples); the JPEG search uses the existing 4:4:4 `image` encoder with standard tables, so a resized JPEG can be larger than a highly tuned original; Auto then retains the original. Metrics compare against the prepared (resized, upright) image, not the full-resolution original. The fidelity metrics are objective guards, not a perceptual or engineering guarantee.

## Metadata guarantees (photo optimizer)
"Kept" means byte for byte; "retained original" means no file is written and the source is untouched. These guarantees apply to the Auto paths; explicit JPEG/PNG/WebP conversion follows the existing conversion rules in the next section.

| Path | Preservation on | Preservation off |
|---|---|---|
| Auto exact, JPEG | Every segment kept in order; only DHT tables and the entropy-coded scan change; coefficients verified | EXIF replaced by a one-entry orientation EXIF (only when orientation ≠ 1); XMP, extended XMP, IPTC/Photoshop and COM removed; JFIF, ICC and Adobe kept. Metadata located after the scan → retained original |
| Auto exact, PNG | Every chunk other than IDAT kept in order; samples verified | tEXt, zTXt, iTXt, tIME removed; eXIf replaced by an orientation-only eXIf (when ≠ 1); colour (PLTE, tRNS, iCCP, sRGB, gAMA, cHRM), pHYs and safe-to-copy unknown chunks kept |
| Auto resize, JPEG | Retained original unless every segment is transferable: EXIF (geometry updated: dimensions, resolutions, subject coordinates, orientation 1; the thumbnail pointer is removed), ICC, standard XMP without geometry properties; JFIF and Adobe headers are regenerated by the encoder. XMP together with a non-default orientation, XMP with dimension/resolution properties, EXIF whose geometry cannot be updated, extended XMP, IPTC, COM, non-square JFIF pixel aspect, or any segment after the first scan → retained original | Only ICC is carried; EXIF, XMP, IPTC, COM are dropped and listed |
| Auto resize, JPEG JFIF density | Square density rescaled by the resize ratio (physical size unchanged); non-square pixel aspect or anisotropic density, or a density that cannot be written → retained original. JFIF/JFXX thumbnails are not carried | same |
| Auto resize, PNG | Allowlist: IHDR, PLTE, IDAT, IEND, tRNS, iCCP, sRGB, gAMA, cHRM, eXIf, square pHYs (metre units rescaled), and tEXt/zTXt/iTXt/tIME only when they may be dropped (preservation off). Anything else (sCAL, pCAL, oFFs, sBIT, sPLT, hIST, HDR chunks such as cICP/mDCv/cLLi, non-square pHYs, unknown chunks) → retained original | same allowlist; text/time chunks dropped and listed |
| Auto resize, WebP | Chunk allowlist (VP8, VP8L, VP8X, ALPH, ICCP, EXIF); lossless re-encode; ICC and EXIF (geometry updated) carried; XMP, animation or unknown chunks → retained original | ICC only; EXIF and XMP dropped; animation or unknown chunks → retained original |

Known gaps that are not hidden by these rules: maker notes are opaque vendor data and are carried unchanged, so vendor-specific dimension or crop fields inside them can describe the original; HEIF sources (explicit conversion only) have an unknown container transform, so EXIF subject coordinates are removed and per-axis resolutions must be equal; retained originals keep everything. Metadata preservation off is therefore a size and tidiness option, **not a privacy sanitizer**: it does not touch retained originals and keeps colour profiles, orientation, JFIF/Adobe segments, PNG colour/physical chunks and safe-to-copy unknown PNG chunks, and it cannot remove information visible in the pixels.

## Embedded metadata
- Photo ICC is attached separately from the EXIF retention switch; color profiles are essential to visual fidelity. File conversion never deliberately strips supported ICC profiles. An incompatible profile/pixel layout is rejected. SDR HEIC NCLX with Rec.709/P3 primaries and known transfer can produce an ICC matrix/TRC profile.
- HEIF physical transformations are applied. EXIF orientation is normalized and the embedded thumbnail pointer is removed to avoid double orientation or stale preview. EXIF dimension, resolution and subject-coordinate tags are updated to the written image (see `exif` above); maker notes may still contain vendor dimension and offset data; GPS/date/camera fields are best effort, not guaranteed.
- Standard JPEG XMP is retained when encoding JPEG; extended XMP, IPTC, custom APP markers, TIFF tags, HEIF auxiliary images, camera MakerNotes relocation and Live Photo pairings are not fully handled. Reported limitations matter for scientific/engineering media.
- HDR transfer and Dolby Vision are rejected by strict color mode where detected. opt-in approximation does not implement an HDR tone mapper; the app does not recommend enabling it for precision work. 10-bit SDR HEIC can be quantized to eight bits; original retained separately. 10/12-bit video is refused.
- The video color box is carried for supported SDR; codec-level VUI and HDR/SEI metadata are not guaranteed to survive. Strict color mode is conservative, not proof of equivalence. ICC and HDR support must be validated with real color-target captures.
- Browser File.lastModified is recorded exactly as an ISO UTC timestamp in sidecar. Filesystem creation time is not exposed, and standard web APIs cannot restore filesystem modification time. Embedded timestamps are independent of filesystem timestamps. Preserving file dates automatically would require an optional native helper (out of scope).

## Release criteria (must be completed before operational rollout)
- [ ] CI compiles Rust to native and wasm32, runs all tests, produces reproducible lockfile.
- [ ] Real iPhone HEIC 8/10-bit SDR, rotation, portrait, wide-gamut ICC, HDR with gain map, and multi-image examples: compare source to output on color-managed displays. Verify HDR rejection where appropriate.
- [ ] Engineering photos: text, drawings, tiny labels, low-light noise, fine texture, alpha, monochrome, ICC-bearing files. Inspect at 100% and compare source/output in an independent tool.
- [ ] Source and destination files: assert all original hashes unchanged; pre-existing filenames preserved; case-insensitive filenames and permission denial; write abort and retries; check report and sidecar names.
- [ ] Metadata sample set: independent ExifTool comparison for EXIF dates, GPS, orientation, ICC, XMP, and QuickTime creation timestamps; compare capture dimensions and check omitted fields. Confirm output is not represented as forensic equivalent.
- [ ] Source video: real H.264 and HEVC MOV/MP4 clips with rotation, audio, B-frames and variable frame rates. Run full independent decoder and audio byte comparison, verify frame count, duration, sync, color, and metadata. Refused HDR, high bit depth, unusual tracks, invalid/truncated inputs must not produce a file. Compare subjective quality and VMAF/SSIM externally.
- [ ] Browser coverage: Windows 11 Chrome/Edge, macOS Safari, Firefox, Android Chrome, iOS Safari (photo optimizer on phones: [mobile-validation.md](mobile-validation.md)). Offline refresh once installed, storage evictions, file picker fallback, directory access permission, cancellation, unexpected reload, slow CPU, long jobs and mobile memory limits.
- [ ] 4K workload profiling. Confirm performance limits appropriate to target devices. Lower limits if needed; do not silently downscale original dimensions.
- [ ] Dependency security/license review with Cargo audit, pin lockfile and review updates; fuzz codec front door and ISO-BMFF parser. (A deterministic mutation test, `mutated_inputs_never_panic`, covers the in-house JPEG/PNG/WebP/EXIF photo parsers and the Auto path; coverage-guided fuzzing is still outstanding.)
- [ ] Reassess commercial HEVC/AVC patent licensing and privacy implications of preserving GPS and device-identifying tags.

## Known engineering compromises
- No globally atomic exclusive-create or restoration of filesystem times using web APIs. The output unique-ID strategy and pre-write existence check avoid normal collisions. Failed file writes can leave an empty created file; no unrelated path is deleted.
- No automatic automatic save without explicit user permission, no first-ever access completely offline unless already installed/served from a local trusted origin.
- The runtime is pure-Rust media processing within WASM, but uses JS as the necessary browser adapter. The standards-based Web Crypto browser API hashes bytes and the service worker caches static assets. The UI is HTML/CSS, not authored entirely in Rust.
- No backend and no persistent user-media store. Large blobs may be internally memory/disk backed by browser. Queue outputs are bounded at batch checkpoints and the worker is recycled. Very large files may still be refused by a resource-constrained browser.
- The ZIP is source, not a compiled build. Rust and browser testing could not be performed in the generation environment. The test suite is supplied to expose integration issues; it is not evidence that they passed.

## API references for maintainers
- https://docs.rs/image/0.25.8/image/
- https://docs.rs/heic-rs/0.1.5/heic_rs/
- https://docs.rs/rust_h264/0.6.1/rust_h264/
- https://docs.rs/rust_h265/0.4.1/rust_h265/
- https://docs.rs/crate/rusty_h264-encoder/0.16.1
- https://developer.mozilla.org/en-US/docs/Web/API/File_System_API
- https://developer.mozilla.org/en-US/docs/Web/API/Service_Worker_API
