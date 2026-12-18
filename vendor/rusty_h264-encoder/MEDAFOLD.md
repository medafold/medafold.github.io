# Vendored `rusty_h264-encoder` 0.16.1

Medafold builds its H.264 encoder from this directory (`[patch.crates-io]` in the
root `Cargo.toml`) instead of from crates.io, so the encoder's hot paths are
Medafold's to fix. Everything here is the published crate
(`rusty_h264-encoder-0.16.1.crate`, BSD-2-Clause, see `LICENSE`) except:

| File | Change |
|---|---|
| `src/medafold_kernels.rs` | New. SATD and SAD cost kernels, SIMD (SSE2 / NEON / wasm SIMD128) and scalar. |
| `src/mb16.rs` | `satd_px` and `sad_strided` call those kernels on the no-`asm` path (every Medafold build). The now-unused `satd_4x4_sum` import is removed. |
| `src/lib.rs` | `mod medafold_kernels;`, and `Encoder::discard_pending()`, which empties the mb-tree lookahead queue so an encode abandoned after an error can drop the encoder without tripping its forgotten-flush `debug_assert!`. |
| `Cargo.toml` | Examples, tests and benches of the published crate are not vendored (their targets are removed); `wide` (already a dependency of `rusty_h264-common`) is a direct dependency; `dead_code` is allowed for one unread upstream field. |

The kernels return exactly the values of the code they replace, so the encoder
writes the same bytes as the crates.io build for the same settings. That is
pinned three ways: `medafold_kernels::tests` (run by Medafold's own
`cargo test --lib`, which compiles the file as `vendored_kernels`) compares both
the SIMD and the scalar path with the upstream reference on random and extreme
data; `tests/video-smoke.mjs` checks that the SIMD128 and scalar WASM engines
write identical video; and the encoder output of the benchmark clips was
compared byte for byte with the crates.io build before any setting was changed.

Why: on the Balanced preset the encoder's portable SATD copied every residual
into a zeroed scratch array before transforming it. With the motion search
calling it for every candidate, that kernel alone was about half of all
instructions of a conversion, and in the browser (wasm32, where the crate's
assembly kernels do not exist) it ran without SIMD at all.

## Checking this directory against crates.io

```bash
curl -sSfL https://static.crates.io/crates/rusty_h264-encoder/rusty_h264-encoder-0.16.1.crate | tar xz -C /tmp
diff -r /tmp/rusty_h264-encoder-0.16.1/src vendor/rusty_h264-encoder/src
```

The only differences must be the ones listed above.

## Updating

Replace `src/`, `build.rs`, `README.md` and `LICENSE` with the new release, drop
its example/test/bench targets from `Cargo.toml`, re-apply the three call-site
changes, and run `cargo test --lib vendored_kernels` plus the byte comparison of
`tests/bench/video_bd.py` against the unpatched release.
