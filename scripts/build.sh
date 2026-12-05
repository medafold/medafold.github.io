#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Use the lock file after the first successful resolution. CI archives it.
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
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
python3 - <<'PY'
import hashlib,json,pathlib
p=pathlib.Path('dist')
assets=sorted(str(x.relative_to(p)) for x in p.rglob('*') if x.is_file() and x.name not in ('.nojekyll','assets.js','sw.js'))
h=hashlib.sha256()
for x in assets+['sw.js']:
    h.update(x.encode()); h.update((p/x).read_bytes())
(p/'assets.js').write_text('self.BUILD_ID='+json.dumps(h.hexdigest()[:16])+';self.ASSETS='+json.dumps(['./'+x for x in assets])+ ';\n')
PY
node --check dist/app.js
node --check dist/worker.js
node --check dist/sw.js
node tests/wasm-smoke.mjs
