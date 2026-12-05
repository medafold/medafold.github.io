"""Assemble one immutable, content-verified static Medafold release."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

TOKEN = '__MEDAFOLD_ENGINE_BUILD__'
ROOT = Path(__file__).resolve().parents[1]

def revision():
    h = hashlib.sha256()
    paths = [ROOT/'Cargo.toml', ROOT/'Cargo.lock']
    for directory in ('src','web','scripts'):
        paths.extend(p for p in (ROOT/directory).rglob('*') if p.is_file() and '__pycache__' not in p.parts)
    for p in sorted(paths):
        h.update(str(p.relative_to(ROOT)).encode() + b'\0')
        h.update(p.read_bytes())
    h.update(subprocess.check_output(['rustc','-vV']))
    for key in ('GITHUB_RUN_ID','GITHUB_RUN_ATTEMPT'):
        h.update(key.encode() + b'=' + os.environ.get(key,'').encode()+b'\0')
    return h.hexdigest()[:32]

def assemble():
    dist = ROOT/'dist'
    rid = os.environ['MEDAFOLD_BUILD_ID']
    if not re.fullmatch('[0-9a-f]{32}',rid):
        raise ValueError('Invalid release identity')
    release = dist/'releases'/rid
    release.mkdir(parents=True, exist_ok=False)
    for name in ('app.js','worker.js'):
        src = dist/name
        text = src.read_text()
        if text.count(TOKEN) != 1:
            raise ValueError('Missing or ambiguous build token in '+name)
        (release/name).write_text(text.replace(TOKEN,rid))
        src.unlink()
    shutil.move(str(dist/'pkg'), str(release/'pkg'))
    rel = 'releases/'+rid
    for name in ('index.html','guide.html'):
        p=dist/name
        txt=p.read_text()
        txt=txt.replace('src="./app.js"',f'src="./{rel}/app.js"')
        txt=txt.replace('href="./style.css"',f'href="./{rel}/style.css"')
        p.write_text(txt)
    shutil.move(str(dist/'style.css'),str(release/'style.css'))
    (dist/'release.json').write_text(json.dumps({'id':rid,'path':rel})+'\n')
    assets={}
    for p in sorted(dist.rglob('*')):
        if not p.is_file() or p.name in ('.nojekyll','sw.js') or p.suffix=='.ts':
            continue
        assets['./'+p.relative_to(dist).as_posix()]=hashlib.sha256(p.read_bytes()).hexdigest()
    sw=dist/'sw.js'
    body=sw.read_text()
    # Embed manifest in the service worker itself. Never import a mutable manifest.
    sw.write_text('const RELEASE_ID='+json.dumps(rid)+';\nconst ASSET_HASHES='+json.dumps(assets,separators=(',',':'))+';\n'+body)
    print('Assembled release',rid,len(assets),'verified assets')

if __name__=='__main__':
    if sys.argv[1:] == ['revision']:
        print(revision())
    elif sys.argv[1:] == ['assemble']:
        assemble()
    else:
        raise SystemExit('usage: release.py revision|assemble')
