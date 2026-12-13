# Medafold
**Local-first, quality-focused photo and video compression workbench**

Medafold is a static web application intended for recent PCs and smartphones. It uses a Rust media engine compiled to WebAssembly, isolated in a worker, with a small browser JavaScript adapter for DOM, file selection, file handles, cryptographic hashing, download and offline-cache APIs. No C/C++ codec wrappers, FFmpeg runtime, backend, account, telemetry or user-media storage service is required.

## Status — release candidate, not yet production-certified

This package contains application source, build automation, native/WASM/media/browser test suites and deployment instructions. The delivery environment lacks Rust/Cargo and a runnable Chromium binary; it also cannot download Rust dependencies. Consequently **the Rust build and actual codec/browser integration tests were not executed here**. JavaScript syntax, shell syntax, manifest parsing and static archive integrity have been checked. The GitHub workflow is designed to block publication if the build or its tests fail. A green CI run and a pilot on representative real files are release gates, not optional formalities. Do not rely on this as the sole archive or delete originals.

## Quick start: GitHub Pages (no software for end users)

1. Extract this ZIP. The `medafold/` directory is the repository root.
2. Create an empty GitHub repository (public for most free Pages accounts; review your organization's policy).
3. Import the root contents, including the hidden `.github/` directory, to a branch named **deployment**. The source is never served to visitors.
4. Repository **Settings → Actions → General → Workflow permissions**: allow read/write permissions where organization policy permits. The workflow uses its repository-scoped GITHUB_TOKEN to publish the separate `web` branch.
5. **Settings → Pages → Build and deployment → Source: GitHub Actions**. If restricted, permit the workflow's github-pages environment to deploy from deployment.
6. Push to deployment, or run **Compile and publish Medafold** from Actions on that branch. The build performs Rust compilation, native and WASM tests, independent video checks with FFmpeg in CI, and Chromium end-to-end offline tests. Successful static output is committed to the **web** branch and deployed with the official Pages workflow.
7. Open the Pages URL from the successful workflow. Wait for “Engine ready” and “Offline assets installed”. The app then runs offline in that browser when the cache remains present.
8. Download the Actions artifact **medafold-static** to retain the generated site and Cargo.lock. Commit the generated Cargo.lock to deployment after a successful first build, then future builds use --locked. The handoff ZIP does not contain compiled WASM or a generated lockfile because the toolchain wasn't available here.

Example repository initialization (requires Git, only for maintainers):
```sh
cd medafold
git init -b deployment
git add .
git commit -m "Initial Medafold source"
git remote add origin https://github.com/YOUR_ACCOUNT/YOUR_REPOSITORY.git
git push -u origin deployment
```
Do not push source to the generated web branch. Do not edit web branch manually; it is rebuilt. No GitHub repository or Pages site has been created by this handoff.

## Local build for developers

Rust stable with wasm32-unknown-unknown, Node 22, Python 3, Git, and Internet access for the first dependency/tool download. The build script installs the exact resolved wasm-bindgen CLI version, if needed.

```sh
rustup target add wasm32-unknown-unknown
bash scripts/build.sh
python3 -m http.server 8080 --directory dist
```

Open http://localhost:8080. Do not open index.html with file://; WASM modules, workers and service workers need a secure origin (HTTPS or localhost). Hosting is static; a localhost server is only needed for developer testing. End users do not install Rust, Node, Python, FFmpeg or any plugins.

## Usage — preview-first workspace

- Add or drop one or more files. The desktop workspace contains a file queue, a comparison area and an always-accessible inspector. On phones, use the Settings button to open the inspector.
- Pick Detail (lossless in Auto), Balanced or Small (guarded JPEG compression) using the icon-led profiles; adjust format/quality directly or expand Advanced and Metadata & saving for deeper options.
- Photos automatically produce a real encoded preview when you select a file or adjust compression settings. The left pane shows a bounded, color-profiled SDR reference from the same Rust decode; the right pane shows the actual encoded candidate. The encoder quality guard and configurable elapsed-time limit apply. No files are written during preview.
- HEIF/TIFF source references are rendered in Rust/WASM as color-profiled PNG thumbnails (maximum longest edge 1800 pixels). Other source images use native browser rendering. Fit / 100% inspects the displayed pixels, not necessarily full-resolution HEIF/TIFF source pixels.
- Video input: H.264/HEVC MP4, MOV and M4V, including iPhone camera clips. 10-bit HDR (HLG/PQ, Dolby Vision 8.x base layer) is tone-mapped to SDR BT.709 because the H.264 output is 8-bit SDR; Info says so. iPhone timed metadata (location, orientation, Live Photo data), timecode and text tracks are copied, not dropped. QuickTime PCM audio, ProRes, Cinematic/multi-video-track and fragmented files are still refused.
- For video, Preview video explicitly encodes the full clip and can take minutes. Native playback support varies by platform and input codec; if both videos are playable, Sync links play/pause and seeking. This is not guaranteed real-time video transcoding.
- Info shows browser-exposed file attributes, capture time and camera when found in basic EXIF, GPS IFD presence, output EXIF/ICC/XMP payload checks for photos, MP4 creation time when present, output dimensions, and warnings. This is a bounded audit, not exhaustive vendor-specific metadata verification.
- Use Compress / Save result for one file or Compress all for a batch. An unchanged selected preview is reused bit-for-bit. With the default auto-save, single results download if no folder is granted; a batch can be saved/downloaded after review. A writable source/output folder permits automatic saving.
- Open folder queues its supported immediate children and grants access to that folder. Individual file selection does not reveal a parent directory; choose the desired folder explicitly. Mobile browsers may offer download-only saving.
- A worker isolates conversion, and cancellation terminates active computation. An in-progress file write may finish. Completed outputs remain available. Clear/remove files to release references and memory.
- Every output uses a suffix and random identifier, checks that the target does not exist, and does not intentionally open originals for writing. The browser has no atomic exclusive-create operation; use a dedicated output folder if an independent concurrent writer might race.
- Export Report for original modification times, SHA-256 hashes, result metadata, warnings, and settings. Embedded timestamps differ from filesystem timestamps; browsers cannot restore creation or modification timestamps. Multiple downloads may require browser permission.

## Default settings

| Setting | Default |
|---|---|
| Photo format | Auto · preserve format: lossless optimization at original size; otherwise the original is retained |
| JPEG quality mode (Advanced) | *Use as minimum* (`floor`): the selected quality is used unless a guard fails, then the search moves up and bisects back to the lowest passing quality. Balanced/Small use *Find smallest file* (`adaptive`): the quality is only the starting estimate, raised to the policy floor (Balanced 60, Compact 40) if lower. Info → *JPEG search details* lists every trial (size, PSNR, rejecting guard), the requested PSNR and why the delivered result won |
| JPEG quality | 94 (Detail, a minimum); 85 / 75 (Balanced / Small, starting estimates). Used for explicit JPEG output and for Auto JPEG candidates; the actual quality is shown in Info |
| Shrink JPEGs without resizing | Off (Detail); on for Balanced and Small: Auto may replace a JPEG with a guarded re-encode at the same size when it is at least 5 % smaller than lossless optimization |
| JPEG quality checks (Advanced) | Strict (`medafold-guard-1`, Detail); Balanced and Compact policies for the matching profiles. Applied to every lossy JPEG candidate |
| RGB PSNR threshold | 38 dB (Detail), 35 dB (Balanced), 30 dB (Small), relative to decoded and optionally resized input; 0 disables PSNR only, the other quality safeguards remain |
| Photo dimensions | Original |
| Video format | H.264 AVC in MP4 |
| Video quantizer | 20 (lower is higher quality) |
| Video dimensions | Original |
| Video effort | Balanced |
| Audio | Copy compatible AAC samples without recompression |
| Embedded metadata | Preserve where supported |
| Color-loss permission | Off |
| Processing time limit | Automatic: photo preview 3 min, photo encoding 10 min, video 30 min; adjustable 1–60 min |
| Larger output | Auto never writes a larger or equal file in the source format (the original is retained); HEIC/TIFF compatibility conversions are kept with a size note. An explicitly chosen format keeps the candidate for review, with a size warning |
| Provenance sidecar | On |
| Automatic save | On for writable directories; single-file download otherwise |

## Quality-first photo optimization

The Auto photo format preserves the source format. Detail never trades fidelity for size; Balanced and Small look for the **smallest tested JPEG that passes every fidelity guard** (4–6 qualities are evaluated and guard results are not guaranteed monotonic in quality, so this is not necessarily the smallest possible):

- **Auto, original size (Detail profile).** JPEGs of any Huffman coding process (baseline, extended sequential, progressive; any number of scans, restart markers, 1–4 components including CMYK) are re-packed losslessly: every quantized DCT coefficient, quantization table and metadata segment is kept, and the coefficients are written back as optimized baseline or progressive JPEG, whichever is smallest (progressive is typically another 3–6 % smaller than optimized baseline). The result is decoded again and verified coefficient by coefficient, and the decoded pixels are verified identical with an independent decoder. Every header segment (including unrecognized APPn and JUMBF/C2PA, whose signature over the original bytes no longer matches) and all data after the end-of-image marker are kept byte for byte, the appended data directly after the new EOI. Multi-picture (MPF) files such as Ultra HDR gain-map photos are supported: the MPF primary size and appended-image offsets are rewritten for the new layout and verified to point at the same bytes. PNG image data (Adam7-interlaced images are reassembled and written non-interlaced, samples identical) is re-compressed in one pass by the existing `image`/`png` encoder (palette and sub-8-bit images, up to 1 MiB of filtered data, use Medafold's own bounded DEFLATE encoder instead) and spliced back between the original chunks; the decoded samples (any bit depth, palette, alpha) and every other chunk are kept byte for byte and verified with an independent decoder. With metadata preservation off, EXIF (except orientation), XMP, IPTC, comments and PNG text/time chunks are removed from the exact result; ICC/colour data and display orientation stay, and samples are re-verified. If metadata cannot be removed safely (for example a Samsung trailer or motion-photo video after EOI), the exact result is still delivered, with its metadata and a note saying why. These are bounded methods: "no gain found" means no smaller exact encoding was found within that budget, not that none exists. If nothing is gained, or the file uses features the optimizer does not handle (arithmetic-coded, lossless, hierarchical or 12-bit JPEG, APNG, WebP, an unreadable MPF index), the result is **Original retained**: 0% saving, no new file, no download.
- **HEIC/HEIF and TIFF in Auto.** These have no format-preserving optimizer and are not broadly viewable, so Auto converts them for compatibility: HEIC to JPEG through the guarded quality search (PNG if transparent), TIFF to lossless PNG, resized to the selected maximum edge. The result is kept even if larger than the original (with a note).
- **Auto with a maximum edge (Balanced 2560 px, Small 1920 px).** Images already within the limit first get the Detail treatment (exact optimization or Original retained). With *Shrink JPEGs without resizing* on (the Balanced and Small default), a JPEG within the limit is then also re-encoded at its own size through the guarded search, after the same container check as a resize; the re-encode replaces the exact result (or the original) only if it passes every guard and is at least 5 % smaller, otherwise the exact result stands with the reason in Info. It is skipped above about 28 MP RGB (estimated working memory over 320 MiB; a 48 MP re-encode measured 566 MiB of WASM memory and 14–29 s), where only a size limit compresses the file. PNG and WebP are never re-encoded lossily. Choosing a profile that resizes or re-encodes is the permission to re-encode, so content the re-encode cannot carry no longer blocks it: appended data (motion-photo videos, Samsung SEF trailers, anything after the JPEG EOI, PNG IEND or WebP container), multi-picture auxiliary images and SDR-base gain maps, unrecognized or signed segments (JUMBF/C2PA), metadata after the first JPEG scan, IPTC/comments/extended XMP, and PNG/WebP chunks the encoder does not write are dropped, and the result carries one short note naming what was left out (*Left out of the new file: …*). Motion-photo XMP that would point at a dropped video is omitted. HDR gain maps are dropped (an HDR-base JPEG keeps its base rendition, with a note). Only animated PNG/WebP retain the original, because a re-encode would make them still images. JFIF and PNG `pHYs` physical density and pixel aspect are carried per axis (rescaled with the image, swapped for 90° orientations), and EXIF dimensions, resolutions and subject coordinates are updated to the written pixels; EXIF or XMP geometry that cannot be updated is omitted with a note. Images are resized in their own format with pixels physically rotated upright. JPEG goes through the bounded quality search (at most 6 trials, 4 above 24 MP): in adaptive mode it moves down while the candidate passes and up when it fails, bisecting towards the lowest passing quality (never below 60 for Balanced, 40 for Compact; a lower starting estimate starts at that floor), and keeps the tested passing file that is smallest after Huffman optimization; file size never cuts the search short, only its trial cap; every candidate must pass PSNR, SSIM (mean, 1st-percentile and worst 8×8 tile), p99/max error, tile RMSE (99th percentile and worst), strong-edge error, smooth-region banding, smooth-region blocking and (Balanced/Compact) faint-detail guards of the selected fidelity policy. Candidates come from Medafold's own baseline JPEG encoder: 4:2:0 chroma first, 4:4:4 at a quality where 4:2:0 fails a guard (for example saturated text or colour edges). This is generation loss. PNG and WebP use the existing lossless encoders; no palette or lossy quantization. A resized result that is not smaller than the original is not written (Original retained).
- **Explicit JPEG/PNG/WebP.** Conversion semantics are unchanged, including larger outputs kept for review. The JPEG quality search mode and fidelity policy apply here too; PNG uses the existing single-pass encoder.
- **Fidelity policies.** *Strict* is the unchanged `medafold-guard-1` (every 8×8 tile must meet the limits). *Balanced* and *Compact* were calibrated on photographs, noisy camera images (pristine and phone-JPEG sources), fine text, technical drawings, gradients and a screenshot ([calibration](tests/bench/README.md#guard-calibration)): most tiles are held near the strict limits by percentile guards, worst tiles by looser damage floors, and text, lines and edges by error and edge guards. Since `medafold-guard-3` they also hold a faint-detail guard: in CIELAB L\*, coherent fine structure on quiet or near-black backgrounds (scratches, hairline cracks, faint text) must keep most of its contrast ([faint-detail guard](tests/bench/README.md#faint-detail-guard-guard-3)). On that set, with the preset PSNR limits, the lowest passing JPEG quality has a per-category median of q85–90 for Balanced and q65–90 for Small, where the Strict guards needed q88–98. Guards are engineering checks, not a perceptual or measurement guarantee.
- See [Metadata guarantees](docs/engineering.md#metadata-guarantees-photo-optimizer) for exactly what each path keeps, updates, removes or refuses. **Metadata preservation off is not a privacy sanitizer**: retained originals are untouched, and colour profiles, orientation, JFIF/Adobe segments, PNG colour/physical chunks and safe-to-copy unknown PNG chunks remain, as does anything visible in the pixels.
- The Info tab shows the decision, method, verification kind, actual JPEG quality, every quality trial and the measured fidelity.

Balanced and Small profiles trade fidelity/resolution for output size; their lossy JPEG results are bounded by the guards, not lossless. They are still not suitable for inspection or measurement evidence. On the [detail validation set](tests/bench/README.md#engineering-detail-validation) the faint-detail guard keeps at least 0.84 of each feature's contrast in both presets (a faint scratch on brushed metal, near-black text, hairline cracks), where guard-2 kept as little as 0.18. But that is still loss, the set is 8 synthetic features, and the presets first **resize** to 2560 / 1920 px, which attenuates 1 px detail before any guard looks at it. Strict (`medafold-guard-1`) is unchanged and does not protect near-black detail. Always retain the original files as authoritative engineering evidence. Detail provides lossless optimization for supported JPEG and PNG files. HEIC compatibility conversions may introduce generation loss. JPEG PSNR is not subjective fidelity, nor a guarantee that small text or measurements stay intact. Video quantizer is a quality-control parameter, not an objective validation; video frame quality is not independently assessed by the application. The per-file deadline includes reading, decode, reference generation, encoding and hashing. It terminates the worker, rejects late results and does not automatically retry the timed-out file. Browser background suspension can delay actual termination; keep the tab foregrounded. No guaranteed compression ratio: modern HEIC/HEVC originals are often already efficient. Compatibility re-encoding to JPEG/H.264 may increase size. Choose lossless photo output for measurements, diagrams, overlays and artifacts that must remain pixel-exact; lossless applies to the supported decoded pixel data, not the entire original file.

## Browser and hardware targets

Targets recent electronics (roughly 2021 onward), current Chrome/Edge/Firefox/Safari, WebAssembly, workers, secure contexts and Web Crypto. Folder writing is best on desktop Chromium; it is feature-detected and may be absent on mobile or non-Chromium browsers. iOS browsers may be subject to aggressive memory and cache eviction. Low-RAM devices should use one small file at a time. Recommended desktop: 8 GB RAM, modern multicore processor; mobile 6 GB+ suggested, not a guarantee. 4K video can be extremely slow with software codecs and no threaded-WASM requirement. Keep browser in foreground and try 1920 output for smaller devices. The application uses one worker at a time; it does not promise real-time encoding.

## Privacy and storage

No media upload or API calls. Application files are cached by a service worker for offline use; no user media, generated files, settings, or queue are saved to browser databases or localStorage. In-memory/blob output references are released when cleared. The browser can internally back blobs with temporary storage. Reloading the page loses the unsaved queue. The only external connection needed by users is the first site load and future updates. The website host may log normal HTTP requests for static assets; it receives no selected media.

## Safety, color, metadata and formats

Detailed format restrictions, refusal policy, and verification steps are in [docs/engineering.md](docs/engineering.md). Read before deploying. Originals should always remain authoritative engineering evidence. The sidecar is provenance, not a substitute for embedded metadata or original metadata; hashes are not digital signatures. Both photo panes share the same decoded SDR interpretation and embedded ICC; color profiles remain even if optional metadata is disabled. ISO 21496-1 gain-map JPEGs are inspected for their binary rendition direction, including version-only primary markers and full auxiliary records. Recognized SDR-base gain-map JPEGs are converted without HDR enhancement; when only a version marker is present, the independently decodable base JPEG is used with a warning. Explicitly HDR-base inputs and unsupported HDR transfer curves still require an appropriate HDR conversion engine; an explicit approximation option is available for supported base-only JPEGs. Nonstandard unprofiled PNG color is refused unless approximation is explicitly enabled. Some color cases and formats intentionally fail rather than generate a suspicious result. The reference is bounded to 1800 px, not a full-resolution proof or a complete HDR color-management system.

## Layout

```
src/                   Rust media core (photo / video / WASM interface)
web/                   Static HTML/CSS + browser boundary, service worker
scripts/               Build and independent verification
tests/                 WASM, browser and media verification
.github/workflows/     deployment → build/tests → web → Pages
docs/                  engineering notes and acceptance checklist
```

## Dependencies

- image 0.25.8 — JPEG decoding, PNG, WebP, TIFF, resizing (Rust); guarded JPEG candidates use the in-house encoder
- heic-rs 0.1.5 — HEIF/HEIC decoding and metadata (Rust)
- rust_h264 0.6.1 and rust_h265 0.4.1 — source video decoding (Rust)
- rusty_h264-encoder/common 0.16.1 — AVC encoding (Rust)
- wasm-bindgen / serde — browser boundary

Dependency licenses and codec patent rights are independent of the source code. Review licenses, patent obligations and redistribution conditions before commercial rollout. FFmpeg appears in independent CI validation only and is not shipped to browsers. Source modifications are permitted for the requesting recipient, subject to third-party dependency terms.
