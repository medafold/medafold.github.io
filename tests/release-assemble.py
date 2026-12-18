"""Verify the assembled dist/ produced by scripts/release.py, not a hand-built model.

Checks that every precached asset hash embedded in sw.js matches the bytes on
disk, that every deployable file (except the service worker itself) is
precached, that no build token survives, and that the HTML entry points
reference the immutable release folder.
"""
import hashlib
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
DIST = ROOT / 'dist'
TOKEN = '__MEDAFOLD_ENGINE_BUILD__'


def fail(message):
    print('release-assemble: ' + message, file=sys.stderr)
    sys.exit(1)


release = json.loads((DIST / 'release.json').read_text(encoding='utf-8'))
rid, rel = release['id'], release['path']
if not re.fullmatch('[0-9a-f]{32}', rid) or rel != 'releases/' + rid:
    fail('invalid release.json: %r' % release)

sw = (DIST / 'sw.js').read_text(encoding='utf-8')
match = re.match(r'const RELEASE_ID=("[0-9a-f]{32}");\nconst ASSET_HASHES=(\{.*?\});\n', sw)
if not match:
    fail('sw.js does not start with the embedded release manifest')
if json.loads(match.group(1)) != rid:
    fail('sw.js RELEASE_ID differs from release.json')
assets = json.loads(match.group(2))

for path, expected in assets.items():
    file = DIST / path[2:]
    if not file.is_file():
        fail('manifest lists a missing file: ' + path)
    if hashlib.sha256(file.read_bytes()).hexdigest() != expected:
        fail('hash mismatch for ' + path)

deployable = {
    './' + p.relative_to(DIST).as_posix()
    for p in DIST.rglob('*')
    if p.is_file() and p.name not in ('.nojekyll', 'sw.js') and p.suffix != '.ts'
}
missing = sorted(deployable - assets.keys())
if missing:
    fail('deployable files are not precached: %s' % missing)

for required in ('./index.html', './guide.html', f'./{rel}/app.js', f'./{rel}/worker.js',
                 f'./{rel}/style.css', f'./{rel}/pkg/medafold.js', f'./{rel}/pkg/medafold_bg.wasm',
                 f'./{rel}/pkg/medafold_simd_bg.wasm'):
    if required not in assets:
        fail('required asset not precached: ' + required)

for p in DIST.rglob('*'):
    if p.is_file() and p.suffix in ('.js', '.html', '.css') and TOKEN in p.read_text(encoding='utf-8'):
        fail('unreplaced build token in ' + p.relative_to(DIST).as_posix())

for name, refs in (('index.html', (f'src="./{rel}/app.js"', f'href="./{rel}/style.css"')),
                   ('guide.html', (f'href="./{rel}/style.css"',))):
    html = (DIST / name).read_text(encoding='utf-8')
    for ref in refs:
        if ref not in html:
            fail(f'{name} does not reference {ref}')

if (DIST / 'app.js').exists() or (DIST / 'worker.js').exists() or (DIST / 'pkg').exists():
    fail('mutable top-level app.js/worker.js/pkg must not be deployed')

# The release identity must cover every build input, including the vendored
# encoder: change one byte of a file in each input directory and the id must change.
import importlib.util
spec = importlib.util.spec_from_file_location('release', ROOT / 'scripts' / 'release.py')
release_py = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_py)
base_id = release_py.revision()
read_bytes = pathlib.Path.read_bytes
for probe in ('vendor/rusty_h264-encoder/src/medafold_kernels.rs', 'vendor/rusty_h264-encoder/Cargo.toml',
              'src/video.rs', 'web/worker.js', 'scripts/build.sh', 'Cargo.toml'):
    target = ROOT / probe
    if not target.is_file():
        fail('release identity probe is missing: ' + probe)
    pathlib.Path.read_bytes = lambda self, t=target: read_bytes(self) + (b'\0' if self == t else b'')
    try:
        if release_py.revision() == base_id:
            fail('release identity ignores changes to ' + probe)
    finally:
        pathlib.Path.read_bytes = read_bytes

print('Release assembly: %d precached assets verified for %s' % (len(assets), rid))
