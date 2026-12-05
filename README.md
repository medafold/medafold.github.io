# Mediafold
**Local-first, quality-focused photo and video compression workbench**

Mediafold is a static web application intended for recent PCs and smartphones. It uses a Rust media engine compiled to WebAssembly, isolated in a worker, with a small browser JavaScript adapter for DOM, file selection, file handles, cryptographic hashing, download and offline-cache APIs. No C/C++ codec wrappers, FFmpeg runtime, backend, account, telemetry or user-media storage service is required.

## Status — release candidate, not yet production-certified

This package contains application source, build automation, native/WASM/media/browser test suites and deployment instructions. The delivery environment lacks Rust/Cargo and a runnable Chromium binary; it also cannot download Rust dependencies. Consequently **the Rust build and actual codec/browser integration tests were not executed here**. JavaScript syntax, shell syntax, manifest parsing and static archive integrity have been checked. The GitHub workflow is designed to block publication if the build or its tests fail. A green CI run and a pilot on representative real files are release gates, not optional formalities. Do not rely on this as the sole archive or delete originals.

## Quick start: GitHub Pages (no software for end users)

1. Extract this ZIP. The `mediafold/` directory is the repository root.
2. Create an empty GitHub repository (public for most free Pages accounts; review your organization's policy).
3. Import the root contents, including the hidden `.github/` directory, to a branch named **deployment**. The source is never served to visitors.
4. Repository **Settings → Actions → General → Workflow permissions**: allow read/write permissions where organization policy permits. The workflow uses its repository-scoped GITHUB_TOKEN to publish the separate `web` branch.
5. **Settings → Pages → Build and deployment → Source: GitHub Actions**. If restricted, permit the workflow's github-pages environment to deploy from deployment.
6. Push to deployment, or run **Compile and publish Mediafold** from Actions on that branch. The build performs Rust compilation, native and WASM tests, independent video checks with FFmpeg in CI, and Chromium end-to-end offline tests. Successful static output is committed to the **web** branch and deployed with the official Pages workflow.
7. Open the Pages URL from the successful workflow. Wait for “Engine ready” and “Offline assets installed”. The app then runs offline in that browser when the cache remains present.
8. Download the Actions artifact **mediafold-static** to retain the generated site and Cargo.lock. Commit the generated Cargo.lock to deployment after a successful first build, then future builds use --locked. The handoff ZIP does not contain compiled WASM or a generated lockfile because the toolchain wasn't available here.

Example repository initialization (requires Git, only for maintainers):
```sh
cd mediafold
git init -b deployment
git add .
git commit -m "Initial Mediafold source"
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

## Usage

- Drop one or more media files or use **Choose files**.
- On supporting desktop browsers, **open a source folder** queues its supported immediate children and grants write access to the same folder. For files selected individually, **Change** lets you choose the original folder explicitly. The browser never exposes the source parent path. No recursive folder scanning.
- The default profile is Quality first. Set options before selecting Compress files; settings are snapshotted per batch.
- A separate worker isolates a conversion from the UI and is recreated between files to reclaim WASM memory. Cancel terminates the current computation; an in-progress disk write may complete. Files already saved remain saved.
- Each output receives a suffix and random identifier, e.g. IMG_1205_fold_43e82ab1-9c.png. The source is never opened for writing. The app checks that a generated output filename does not exist. The browser API lacks atomic exclusive-create; a concurrent external writer racing precisely between the check and create is not preventable. Use a dedicated output folder if this risk matters.
- Without folder access, each successful result can be downloaded. Browser settings decide the physical download destination. A sidecar may require permission for multiple downloads.
- Export report gathers the processing results, original and output hashes, metadata warnings, and settings into JSON. Save completed outputs and remove files from the queue to free memory.

## Default settings

| Setting | Default |
|---|---|
| Photo format | Automatic: JPEG, or PNG for transparency / PNG / TIFF |
| JPEG quality | 94, increase to 100 if the quality guard requires |
| RGB PSNR threshold | 38 dB relative to decoded and optionally resized input |
| Photo dimensions | Original |
| Video format | H.264 AVC in MP4 |
| Video quantizer | 20 (lower is higher quality) |
| Video dimensions | Original |
| Video effort | Balanced |
| Audio | Copy compatible AAC samples without recompression |
| Embedded metadata | Preserve where supported |
| Color-loss permission | Off |
| Larger output in same compatible format | Skip |
| Provenance sidecar | On |
| Automatic save | On if a writable directory is selected |

Balanced and Compact profiles trade fidelity/resolution for output size and speed. JPEG PSNR is not subjective fidelity, nor a guarantee that small text or measurements stay intact. Video quantizer is a quality-control parameter, not an objective validation; video frame quality is not independently assessed by the application. No guaranteed compression ratio: modern HEIC/HEVC originals are often already efficient. Compatibility re-encoding to JPEG/H.264 may increase size. Choose lossless photo output for measurements, diagrams, overlays and artifacts that must remain pixel-exact; lossless applies to the supported decoded pixel data, not the entire original file.

## Browser and hardware targets

Targets recent electronics (roughly 2021 onward), current Chrome/Edge/Firefox/Safari, WebAssembly, workers, secure contexts and Web Crypto. Folder writing is best on desktop Chromium; it is feature-detected and may be absent on mobile or non-Chromium browsers. iOS browsers may be subject to aggressive memory and cache eviction. Low-RAM devices should use one small file at a time. Recommended desktop: 8 GB RAM, modern multicore processor; mobile 6 GB+ suggested, not a guarantee. 4K video can be extremely slow with software codecs and no threaded-WASM requirement. Keep browser in foreground and try 1920 output for smaller devices. The application uses one worker at a time; it does not promise real-time encoding.

## Privacy and storage

No media upload or API calls. Application files are cached by a service worker for offline use; no user media, generated files, settings, or queue are saved to browser databases or localStorage. In-memory/blob output references are released when cleared. The browser can internally back blobs with temporary storage. Reloading the page loses the unsaved queue. The only external connection needed by users is the first site load and future updates. The website host may log normal HTTP requests for static assets; it receives no selected media.

## Safety, color, metadata and formats

Detailed format restrictions, refusal policy, and verification steps are in [docs/engineering.md](docs/engineering.md). Read before deploying. Originals should always remain authoritative engineering evidence. The sidecar is provenance, not a substitute for embedded metadata or original metadata; hashes are not digital signatures. Some color cases and formats intentionally fail rather than generate a suspicious result.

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
- wasm-bindgen / serde — browser boundary

Dependency licenses and codec patent rights are independent of the source code. Review licenses, patent obligations and redistribution conditions before commercial rollout. FFmpeg appears in independent CI validation only and is not shipped to browsers. Source modifications are permitted for the requesting recipient, subject to third-party dependency terms.
