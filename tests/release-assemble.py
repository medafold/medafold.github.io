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

print('Release assembly: %d precached assets verified for %s' % (len(assets), rid))
