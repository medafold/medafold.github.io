# Medafold
**Local-first, quality-focused photo and video compression workbench**

Medafold is a static web application intended for recent PCs and smartphones. It uses a Rust media engine compiled to WebAssembly, isolated in a worker, with a small browser JavaScript adapter for DOM, file selection, file handles, cryptographic hashing, download and offline-cache APIs. No C/C++ codec wrappers, FFmpeg runtime, backend, account, telemetry or user-media storage service is required.

## Status

Release candidate. Every pull request and every push to `deployment` is built and tested in CI: Rust formatting and Clippy (native and wasm32), 30+ Rust unit tests, WASM smoke tests, service-worker and watchdog unit tests, assembled-release verification, independent FFmpeg checks of H.264/HEVC conversion, and Chromium end-to-end tests (real WASM preview and download, offline reload, mobile layout, insecure-origin handling). Only a green run is published.

Automated tests use synthetic fixtures. Before relying on Medafold for important media, pilot it on representative real files from your devices (see the release criteria in [docs/engineering.md](docs/engineering.md)). Always keep your originals: Medafold never modifies them, and its outputs are not forensic copies.

## Deploying to GitHub Pages (no software for end users)

1. Fork or push this repository to GitHub with the source on a branch named **deployment** (the default branch here). The generated site is never committed to `deployment`.
2. **Settings → Pages → Build and deployment → Source: GitHub Actions.** If environments are restricted, allow the `github-pages` environment to deploy from `deployment`.
3. **Settings → Actions → General → Workflow permissions:** allow read/write so the publish job, which runs on every push to `deployment`, can mirror the generated site to a `web` branch. The workflow itself runs with read-only permissions; only that job and the Pages deploy job are granted write access.
4. Push to `deployment` (or run **Compile and publish Medafold** manually). CI builds, tests, deploys the static site to Pages, and attaches the `medafold-static` artifact (site plus `Cargo.lock`).
5. Open the Pages URL. Wait for “Engine ready” and “Offline assets installed”; the app then also works offline in that browser while its cache remains.

`Cargo.lock` is committed and builds use `--locked`; update dependencies deliberately with `cargo update` in a pull request. The Rust toolchain is pinned in `rust-toolchain.toml`. Do not edit the generated `web` branch; it is rebuilt from scratch on every deploy.

## Local build for developers

Requirements: rustup (the pinned toolchain, wasm32 target, Clippy and rustfmt install automatically from `rust-toolchain.toml`), Node 22, Python 3, Git, and Internet access for the first dependency download. The build script installs the exact wasm-bindgen CLI version matching `Cargo.lock` if needed.

```sh
bash scripts/build.sh                      # check, unit-test, build WASM, assemble dist/, run Node test suites
python3 -m http.server 8080 --directory dist
```

Open http://localhost:8080. Do not open index.html with file://; WASM modules, workers and service workers need a secure origin (HTTPS or localhost). Hosting is static; a localhost server is only needed for developer testing. End users do not install Rust, Node, Python, FFmpeg or any plugins.

## Usage — preview-first workspace

- Add or drop one or more files. The desktop workspace contains a file queue, a comparison area and an always-accessible inspector. On phones, use the Settings button to open the inspector.
- Pick Detail, Balanced or Small using the icon-led profiles; adjust format/quality directly or expand Advanced and Metadata & saving for deeper options.
- Photos automatically produce a real encoded preview when you select a file or adjust compression settings. The left pane shows a bounded, color-profiled SDR reference from the same Rust decode; the right pane shows the actual encoded candidate. The encoder quality guard and configurable elapsed-time limit apply. No files are written during preview.
- Every photo's source reference is rendered in Rust/WASM from the same decode as the encoder, as a color-profiled PNG (maximum longest edge 1800 pixels). If that fails, the browser's native rendering is shown and labelled as not a comparison reference. The 100% toggle inspects the displayed pixels, which for large photos is the 1800 px reference rather than full resolution.
- For video, Preview video explicitly encodes the full clip and can take minutes. Native playback support varies by platform and input codec; if both videos are playable, Sync links play/pause and seeking. This is not guaranteed real-time video transcoding.
- Info shows browser-exposed file attributes, capture time and camera when found in basic EXIF, GPS IFD presence, output EXIF/ICC/XMP payload checks for photos, MP4 creation time when present, output dimensions, and warnings. This is a bounded audit, not exhaustive vendor-specific metadata verification.
- Use Compress / Save result for one file or Compress all for a batch. An unchanged selected preview is reused bit-for-bit. With the default auto-save, single results download if no folder is granted; a batch can be saved/downloaded after review. A writable source/output folder permits automatic saving.
- Open folder queues up to 100 supported files from that folder (subfolders are not scanned; the app tells you when files were left out) and grants access to that folder. Individual file selection does not reveal a parent directory; choose the desired folder explicitly. Mobile browsers may offer download-only saving.
- A worker isolates conversion, and cancellation terminates active computation. An in-progress file write may finish. Completed outputs remain available. Clear/remove files to release references and memory.
- Every output uses a suffix and random identifier, checks that the target does not exist, and does not intentionally open originals for writing. The browser has no atomic exclusive-create operation; use a dedicated output folder if an independent concurrent writer might race.
- Report downloads `medafold_report_YYYY-MM-DD.json` with original modification times, SHA-256 hashes, result metadata, warnings, and settings. Embedded timestamps differ from filesystem timestamps; browsers cannot restore creation or modification timestamps. Multiple downloads may require browser permission.

## Default settings

| Setting | Default |
|---|---|
| Photo format | Automatic: JPEG; PNG for transparency, high bit depth, or PNG/TIFF sources (decided from content, not file name) |
| JPEG quality | 94; if the quality guard fails, the lowest passing quality up to 100 is searched |
| RGB PSNR threshold | 38 dB relative to decoded and optionally resized input |
| Photo dimensions | Original |
| Video format | H.264 AVC in MP4 |
| Video quantizer | 20 (lower is higher quality) |
| Video dimensions | Original |
| Video effort | Balanced |
| Audio | Copy compatible AAC samples without recompression |
| Embedded metadata | Preserve where supported |
| Color-loss permission | Off |
| Processing time limit | Automatic: photo preview 3 min, photo encoding 10 min, video 30 min; adjustable 1–60 min |
| Larger output in any format | Keep candidate for review, with a size warning |
| Provenance sidecar | On |
| Automatic save | On for writable directories; single-file download otherwise |

Balanced and Compact profiles trade fidelity/resolution for output size and speed. JPEG PSNR is not subjective fidelity, nor a guarantee that small text or measurements stay intact. Video quantizer is a quality-control parameter, not an objective validation; video frame quality is not independently assessed by the application. The per-file deadline includes reading, decode, reference generation, encoding and hashing. It terminates the worker, rejects late results and does not automatically retry the timed-out file. Browser background suspension can delay actual termination; keep the tab foregrounded. No guaranteed compression ratio: modern HEIC/HEVC originals are often already efficient. Compatibility re-encoding to JPEG/H.264 may increase size. Choose lossless photo output for measurements, diagrams, overlays and artifacts that must remain pixel-exact; lossless applies to the supported decoded pixel data, not the entire original file.

## Browser and hardware targets

Targets recent electronics (roughly 2021 onward), current Chrome/Edge/Firefox/Safari, WebAssembly, workers, secure contexts and Web Crypto. Folder writing is best on desktop Chromium; it is feature-detected and may be absent on mobile or non-Chromium browsers. iOS browsers may be subject to aggressive memory and cache eviction. Low-RAM devices should use one small file at a time. Recommended desktop: 8 GB RAM, modern multicore processor; mobile 6 GB+ suggested, not a guarantee. 4K video can be extremely slow with software codecs and no threaded-WASM requirement. Keep browser in foreground and try 1920 output for smaller devices. The application uses one worker at a time; it does not promise real-time encoding.

## Privacy and storage

No media upload or API calls. Application files are cached by a service worker for offline use; no user media, generated files, settings, or queue are saved to browser databases or localStorage. In-memory/blob output references are released when cleared. The browser can internally back blobs with temporary storage. Reloading the page loses the unsaved queue. The only external connection needed by users is the first site load and future updates. The website host may log normal HTTP requests for static assets; it receives no selected media.

## Safety, color, metadata and formats

Detailed format restrictions, refusal policy, and verification steps are in [docs/engineering.md](docs/engineering.md). Read before deploying. Originals should always remain authoritative engineering evidence. The sidecar is provenance, not a substitute for embedded metadata or original metadata; hashes are not digital signatures. Both photo panes share the same decoded SDR interpretation and embedded ICC; color profiles remain even if optional metadata is disabled. ISO 21496-1 gain-map JPEGs are inspected for their binary rendition direction, including version-only primary markers and full auxiliary records. Recognized SDR-base gain-map JPEGs are converted without HDR enhancement; when only a version marker is present, the independently decodable base JPEG is used with a warning. Explicitly HDR-base inputs and unsupported HDR transfer curves still require an appropriate HDR conversion engine; an explicit approximation option is available for supported base-only JPEGs. Nonstandard unprofiled PNG color is refused unless approximation is explicitly enabled. Some color cases and formats intentionally fail rather than generate a suspicious result. The reference is bounded to 1800 px, not a full-resolution proof or a complete HDR color-management system.

## Testing

| Suite | What it covers | Where it runs |
|---|---|---|
| `cargo fmt --check`, `cargo clippy -D warnings` | Formatting and lints, native and wasm32 | CI |
| `cargo test --lib` (`src/*.rs`) | Parsers, color/metadata policy, gain maps, quality search, format detection, regression fixtures in `tests/fixtures/` | `scripts/build.sh` |
| `tests/wasm-smoke.mjs` | The compiled WASM engine: conversion, progress bridge, reference rendering, ISO gain-map fixtures | `scripts/build.sh` |
| `tests/timeout-unit.mjs` | Real `app.js` watchdog: deadlines, late results, cancellation, release handshake | `scripts/build.sh` |
| `tests/release-unit.mjs` | Real `sw.js`: atomic verified install, retention, offline navigation, eviction recovery | `scripts/build.sh` |
| `tests/release-assemble.py` | The assembled `dist/`: precache manifest hashes, coverage, no leftover build tokens | `scripts/build.sh` |
| `scripts/verify-media.sh` + `tests/video-smoke.mjs` | H.264/HEVC MP4, a timecode MOV and a VFR B-frame clip through the WASM engine, checked with FFmpeg: clean decode (`-xerror`), frame count, bit-identical audio, fast-start box order, audio/video interleaving | CI |
| `tests/browser-ci.py` | Chromium end to end: real preview equals the download, metadata inspector, offline reload, mobile drawer, insecure origin, stalled-worker timeout | CI |

Run everything locally after `bash scripts/build.sh`:

```sh
bash scripts/verify-media.sh               # needs ffmpeg
pip install playwright==1.63.0 && python -m playwright install --with-deps chromium
python3 tests/browser-ci.py
```

## Troubleshooting

- **“Secure context required”**: open the site over HTTPS or `http://localhost`, never `file://` or a LAN IP over plain HTTP.
- **“Update required” / release mismatch**: a newer release was deployed while the tab was open. Save your results, then reload online.
- **“Offline install failed”**: the release could not be verified and cached. Reload online later; the app still works while online. “Offline install unavailable” means the browser does not allow a service worker here (for example private browsing).
- **Timed out**: raise Advanced → Processing time limit, or reduce output resolution. Keep the tab in the foreground.
- **A file is refused**: the message names the reason (for example HDR, CMYK, animated, multi-image, or a metadata block too large for JPEG). Most color refusals can be overridden with “Allow color approximation” when an approximate result is acceptable.

## Contributing and security

Open pull requests against `deployment`; CI must be green before merging. Keep the engine's conservative policy: refuse with a clear message rather than silently lose color, metadata or images, and add a regression test for every fix. Report security issues privately to the repository owners rather than in a public issue.

## License

No license file is included yet, so default copyright applies. The repository owners should choose and add a license before inviting outside contributions or redistribution. Dependency licenses (all permissive: MIT, Apache-2.0, BSD, Zlib) and codec patent rights are separate; see Dependencies below.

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

- image 0.25.8 — JPEG, PNG, WebP, TIFF, resizing (Rust)
- heic-rs 0.1.5 — HEIF/HEIC decoding and metadata (Rust)
- rust_h264 0.6.1 and rust_h265 0.4.1 — source video decoding (Rust)
- rusty_h264-encoder/common 0.16.1 — AVC encoding (Rust)
- wasm-bindgen / serde / serde-wasm-bindgen — browser boundary

Dependency licenses and codec patent rights are independent of the source code. Review licenses, patent obligations and redistribution conditions before commercial rollout. FFmpeg appears in independent CI validation only and is not shipped to browsers.
