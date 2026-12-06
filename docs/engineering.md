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
| JPEG | JPEG, PNG, WebP | Single still; preserve EXIF/ICC and standard JPEG XMP where supported. CMYK/YCCK and multi-picture (MPO) files need explicit color approximation; an MPF index describing only the primary image is ordinary. |
| PNG | PNG/JPEG/WebP | Refuse APNG; no transparent JPEG; high bit depth stays PNG (automatic) unless explicit approximation; an unreadable iCCP profile is refused rather than treated as sRGB. |
| WebP | JPEG/PNG/WebP | Refuse animation; lossless WebP output. |
| TIFF | PNG/JPEG/WebP | First image only; specialized TIFF tags may be omitted, so originals essential. |
| HEIC/HEIF | JPEG/PNG/WebP | Primary still image only; multiple display images refused; auxiliary images/gain maps are not represented. HEVC intra decoder compatibility varies. |
| AVC or HEVC in MP4/MOV | AVC MP4 | One video track; compatible MPEG-4 audio; timecode/timed-metadata tracks omitted with a note; no subtitle/data tracks, encrypted data or fragmented files; even dimensions; 8-bit 4:2:0; longest edge at most 4096 px and at most 9 Mpx, 10 minutes, 350 MiB. Additional codec/container features may fail. |
| RAW, GIF, AVIF, MKV, WebM, AVCHD, ProRes, AV1 video, unsupported HEIF sequences | None | Explicit unsupported input; original stays unchanged. |

For non-fragmented MP4, the muxer reconstructs media samples and chunk offsets and copies original AAC samples. It retains the movie and track headers (including times/rotation), simple edit lists, audio timing, ordinary user metadata and safe sample-entry color/aspect tags. Video is coded with I/P frames in display order and reconstructed timing (variable-frame-rate clips with B-frames are supported). The output is fast-start: moov precedes mdat, and audio and video samples are interleaved by decode time. Camera timecode (`tmcd`) and timed-metadata (`meta`/`mebx`) tracks are omitted with an explicit note, and references to them are removed; subtitle, text and other data tracks are still refused rather than silently removed. Encoding stops early if the output would exceed the 500 MB memory budget. Unknown format/codec details must be checked against representative files.

Inputs are identified by content (image signature, HEIF `ftyp` brand), not by file extension; automatic output format is also decided from the decoded content. Videos are routed by the `.mp4/.mov/.m4v` extension.

## Embedded metadata
- A JPEG segment holds at most 64 KB. EXIF or XMP larger than that is refused for JPEG output (choose PNG/WebP or disable metadata preservation) instead of being truncated or written as a corrupt segment. XMP is placed after the JFIF and Exif segments.
- Photo ICC is attached separately from the EXIF retention switch; color profiles are essential to visual fidelity. File conversion never deliberately strips supported ICC profiles. An incompatible profile/pixel layout is rejected. SDR HEIC NCLX with Rec.709/P3 primaries and known transfer can produce an ICC matrix/TRC profile.
- HEIF physical transformations are applied. EXIF orientation is normalized and the embedded thumbnail pointer is removed to avoid double orientation or stale preview. EXIF may still contain legacy pixel-dimension and proprietary offset data; GPS/date/camera fields are best effort, not guaranteed.
- Standard JPEG XMP is retained when encoding JPEG; extended XMP, IPTC, custom APP markers, TIFF tags, HEIF auxiliary images, camera MakerNotes relocation and Live Photo pairings are not fully handled. Reported limitations matter for scientific/engineering media.
- HDR transfer and Dolby Vision are rejected by strict color mode where detected. opt-in approximation does not implement an HDR tone mapper; the app does not recommend enabling it for precision work. 10-bit SDR HEIC can be quantized to eight bits; original retained separately. 10/12-bit video is refused.
- The video color box is carried for supported SDR; codec-level VUI and HDR/SEI metadata are not guaranteed to survive. Strict color mode is conservative, not proof of equivalence. ICC and HDR support must be validated with real color-target captures.
- Browser File.lastModified is recorded exactly as an ISO UTC timestamp in sidecar. Filesystem creation time is not exposed, and standard web APIs cannot restore filesystem modification time. Embedded timestamps are independent of filesystem timestamps. Preserving file dates automatically would require an optional native helper (out of scope).

## Release criteria (must be completed before operational rollout)
- [x] CI compiles Rust to native and wasm32, enforces fmt/Clippy, runs all tests on every pull request, builds with the committed lockfile and pinned toolchain.
- [ ] Real iPhone HEIC 8/10-bit SDR, rotation, portrait, wide-gamut ICC, HDR with gain map, and multi-image examples: compare source to output on color-managed displays. Verify HDR rejection where appropriate.
- [ ] Engineering photos: text, drawings, tiny labels, low-light noise, fine texture, alpha, monochrome, ICC-bearing files. Inspect at 100% and compare source/output in an independent tool.
- [ ] Source and destination files: assert all original hashes unchanged; pre-existing filenames preserved; case-insensitive filenames and permission denial; write abort and retries; check report and sidecar names.
- [ ] Metadata sample set: independent ExifTool comparison for EXIF dates, GPS, orientation, ICC, XMP, and QuickTime creation timestamps; compare capture dimensions and check omitted fields. Confirm output is not represented as forensic equivalent.
- [ ] Source video: real H.264 and HEVC MOV/MP4 clips with rotation, audio, B-frames and variable frame rates. Run full independent decoder and audio byte comparison, verify frame count, duration, sync, color, and metadata. Refused HDR, high bit depth, unusual tracks, invalid/truncated inputs must not produce a file. Compare subjective quality and VMAF/SSIM externally.
- [ ] Browser coverage: Windows 11 Chrome/Edge, macOS Safari, Firefox, Android Chrome, iOS Safari. Offline refresh once installed, storage evictions, file picker fallback, directory access permission, cancellation, unexpected reload, slow CPU, long jobs and mobile memory limits.
- [ ] 4K workload profiling. Confirm performance limits appropriate to target devices. Lower limits if needed; do not silently downscale original dimensions.
- [ ] Dependency security/license review with Cargo audit, pin lockfile and review updates; fuzz codec front door and ISO-BMFF parser.
- [ ] Reassess commercial HEVC/AVC patent licensing and privacy implications of preserving GPS and device-identifying tags.

## Known engineering compromises
- No globally atomic exclusive-create or restoration of filesystem times using web APIs. The output unique-ID strategy and pre-write existence check avoid normal collisions. Failed file writes can leave an empty created file; no unrelated path is deleted.
- No automatic save without explicit user permission, no first-ever access completely offline unless already installed/served from a local trusted origin.
- The runtime is pure-Rust media processing within WASM, but uses JS as the necessary browser adapter. The standards-based Web Crypto browser API hashes bytes and the service worker caches static assets. The UI is HTML/CSS, not authored entirely in Rust.
- No backend and no persistent user-media store. Large blobs may be internally memory/disk backed by browser. Queue outputs are bounded at batch checkpoints and the worker is recycled. Very large files may still be refused by a resource-constrained browser.
- CI builds and tests every change (see the Testing section of the README), but all automated fixtures are synthetic. Real-device and real-file validation in the release criteria below remains required.

## API references for maintainers
- https://docs.rs/image/0.25.8/image/
- https://docs.rs/heic-rs/0.1.5/heic_rs/
- https://docs.rs/rust_h264/0.6.1/rust_h264/
- https://docs.rs/rust_h265/0.4.1/rust_h265/
- https://docs.rs/crate/rusty_h264-encoder/0.16.1
- https://developer.mozilla.org/en-US/docs/Web/API/File_System_API
- https://developer.mozilla.org/en-US/docs/Web/API/Service_Worker_API
