#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Use the lock file after the first successful resolution. CI archives it.
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
# A lock file resolved before a dependency change (for example the vendored
# encoder patch in Cargo.toml) fails every --locked step: say how to fix it.
if ! cargo metadata --locked --format-version 1 >/dev/null 2>&1; then
    echo "Cargo.lock no longer matches Cargo.toml (a dependency or [patch] changed)." >&2
    echo "Run 'cargo update -p rusty_h264-encoder' (or delete Cargo.lock) and rerun scripts/build.sh." >&2
    exit 1
fi
# Include source, dependency lock and CI run identity in the compiled revision.
export MEDAFOLD_BUILD_ID="$(python3 scripts/release.py revision)"
# Preflight: check both compilation targets
failed=0
cargo check --locked --all-targets || failed=1
cargo check --locked --target wasm32-unknown-unknown --lib || failed=1
if [[ "$failed" != "0" ]]; then
    echo "Rust compilation checks failed."
    exit 1
fi
# Run tests and compile production WASM
cargo test --locked --lib
cargo build --locked --release --target wasm32-unknown-unknown
# Second engine with WebAssembly SIMD128 (same source and output bytes; the
# worker loads it where the browser supports SIMD). Own target directory, so
# the two RUSTFLAGS do not invalidate each other's cache.
RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+simd128" CARGO_TARGET_DIR=target/simd128 \
  cargo build --locked --release --target wasm32-unknown-unknown
version="$(cargo tree --locked -i wasm-bindgen --prefix none | sed -n '1s/^wasm-bindgen v//p' | cut -d' ' -f1)"
if ! command -v wasm-bindgen >/dev/null || [[ "$(wasm-bindgen --version)" != "wasm-bindgen $version" ]]; then
  cargo install wasm-bindgen-cli --version "$version" --locked
fi
rm -rf dist
mkdir -p dist/pkg
cp web/* dist/
wasm-bindgen target/wasm32-unknown-unknown/release/medafold.wasm --target web --out-dir dist/pkg --out-name medafold
simd_pkg="$(mktemp -d)"
wasm-bindgen target/simd128/wasm32-unknown-unknown/release/medafold.wasm --target web --out-dir "$simd_pkg" --out-name medafold
# Both engines must share one JS glue: the worker picks only the .wasm file.
cmp dist/pkg/medafold.js "$simd_pkg/medafold.js"
cp "$simd_pkg/medafold_bg.wasm" dist/pkg/medafold_simd_bg.wasm
rm -rf "$simd_pkg"
touch dist/.nojekyll
python3 scripts/release.py assemble
release="dist/releases/$MEDAFOLD_BUILD_ID"
node --check "$release/app.js"
node --check "$release/worker.js"
node --check dist/sw.js
node tests/wasm-smoke.mjs
python3 tests/photo-fixtures.py
node tests/timeout-unit.mjs
node tests/errors-unit.mjs
node tests/release-unit.mjs
python3 tests/release-assemble.py
