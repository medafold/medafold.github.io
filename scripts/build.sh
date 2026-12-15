#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Use the lock file after the first successful resolution. CI archives it.
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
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
version="$(cargo tree --locked -i wasm-bindgen --prefix none | sed -n '1s/^wasm-bindgen v//p' | cut -d' ' -f1)"
if ! command -v wasm-bindgen >/dev/null || [[ "$(wasm-bindgen --version)" != "wasm-bindgen $version" ]]; then
  cargo install wasm-bindgen-cli --version "$version" --locked
fi
rm -rf dist
mkdir -p dist/pkg
cp web/* dist/
wasm-bindgen target/wasm32-unknown-unknown/release/medafold.wasm --target web --out-dir dist/pkg --out-name medafold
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
