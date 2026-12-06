# Mobile validation checklist (photo optimizer)

This is the production-validation step still open on the photo-optimizer PR. It
needs real devices and real camera files, which the automated checks do not
have. Record the results in the PR before merging into `deployment`: a merge
there publishes to production.

## Serving the build to a phone

The app needs a secure context (HTTPS or `localhost`) for its worker, service
worker and Web Crypto. Build with `bash scripts/build.sh`, then serve `dist/`
over HTTPS on the local network, for example behind a reverse proxy with a
trusted certificate or a temporary HTTPS tunnel. A plain `http://` LAN address
will not work.

## Devices

- iOS Safari on an older iPhone with 3–4 GB RAM (the most memory-constrained target) and a current iPhone.
- Android Chrome on a 4 GB device and a current device.
- Optional: iPadOS Safari, Samsung Internet.

## Inputs (real camera files, originals kept elsewhere)

| Case | What to check |
|---|---|
| 12, 24 and 48 MP camera JPEGs, portrait (EXIF orientation 6 or 8) and landscape | Detail, Balanced and Small: completes; output upright in the preview and in a separate viewer; EXIF dimensions and resolution match the output (for example `exiftool -ImageWidth -ImageHeight -ExifImageWidth -ExifImageHeight -XResolution -YResolution`) |
| Batch of 4–6 large photos in one selection | All finish; the tab is not reloaded or killed; outputs download |
| 16-bit PNG with transparency | Detail: exact or Original retained; Balanced with a resize: lossless PNG, alpha intact |
| HEIC from the phone (explicit JPEG output) | Converts; EXIF dimensions match; subject-area tags removed, as documented |
| 12 and 24 MP camera JPEGs within no resize limit, Balanced with re-encoding (Custom: Original size); a 48 MP JPEG must report "Guarded re-encode not attempted" | Completes within the time limit; Info shows the adaptive trials; output kept only if ≥ 5 % smaller, otherwise the exact result with the reason |
| Cancellation during a 48 MP Balanced conversion | Cancel works; the next file processes normally |
| Memory pressure: open several other heavy tabs, then convert a 48 MP photo | If the tab is killed, reload recovers; originals untouched; nothing partial is saved |

## Expected memory (for comparison)

Measured on desktop (`tests/bench/README.md`), per single 48 MP JPEG:

- WASM linear memory, browser sequence (Balanced/Small presets): about 170 MiB, unchanged by guarded re-encoding; 686 MiB before PR #2.
- Largest Chromium process: about 370–450 MiB; 710 MiB before PR #2.
- Same-size re-encode (Custom: Original size, re-encoding on): 286 MiB of WASM memory at 24 MP; skipped above about 28 MP.

Browsers do not publish per-tab memory limits, and they vary by device model
and OS version, so only device runs can settle this. A crash on a device where
`deployment` also crashes is not a regression, but it should be recorded.

## Record

For each device: model, OS and browser version, file, profile, result (encoded,
retained with reason, or error), elapsed time from the preview timer, and
whether the tab survived. Safari's Web Inspector (Timelines, Memory) and Chrome
remote debugging (`chrome://inspect`, Performance monitor) can show memory
while the conversion runs.
