"""Browser integration test against the actually compiled Rust/WASM distribution."""
import functools, json, re, hashlib, http.server, pathlib, subprocess, tempfile, threading, struct, zlib
from playwright.sync_api import expect, sync_playwright
root = pathlib.Path(__file__).resolve().parents[1] / 'dist'
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args): pass
server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(root)))
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f'http://127.0.0.1:{server.server_port}/'
def chunk(k, v): return struct.pack('>I', len(v)) + k + v + struct.pack('>I', zlib.crc32(k + v) & 0xffffffff)
pixels = b''.join(b'\0' + bytes([90, 110, 120])*48 for _ in range(48))
png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 48,48,8,2,0,0,0)) + chunk(b'IDAT', zlib.compress(pixels)) + chunk(b'IEND', b'')
with sync_playwright() as p:
    browser = p.chromium.launch()
    context = browser.new_context(viewport={'width':1280,'height':800}, accept_downloads=True)
    page = context.new_page()
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.goto(url)
    page.locator('#engine.ready').wait_for(timeout=60000)
    page.get_by_text('Offline assets installed', exact=True).wait_for(timeout=60000)
    # Chromium has WebAssembly SIMD: the worker must pick the SIMD128 engine.
    expect(page.locator('#engine')).to_have_attribute('title', re.compile(r'· SIMD128 engine$'))
    def ensure_preview():
        page.locator('#result-media img').wait_for(timeout=60000)
        expect(page.locator('#result-media img')).to_have_js_property('naturalWidth', 48, timeout=60000)
        expect(page.locator('#source-media img')).to_have_js_property('naturalWidth', 48, timeout=60000)
        assert page.locator('#source-media img').evaluate('async img => (await fetch(img.src)).headers.get("Content-Type")') == 'image/png'
        expect(page.locator('#source-label')).to_have_text('SOURCE · SDR')
    def compress():
        page.locator('#photoFormat').select_option('jpg')
        page.locator('#quality-tab details').nth(0).locator('summary').click()
        page.locator('#minPsnr').fill('0')
        page.locator('#files').set_input_files({'name':'fixture.png','mimeType':'image/png','buffer':png})
        ensure_preview()
        page.locator('#jpegQuality').fill('82')
        expect(page.locator('#preview-note')).to_contain_text('Actual encoded output', timeout=60000)
        ensure_preview()
        before = page.locator('#result-media img').evaluate("""async image => {
            const bytes = await (await fetch(image.src)).arrayBuffer();
            return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), b => b.toString(16).padStart(2,'0')).join('');
        }""")
        page.locator('button[data-view=original]').click()
        assert not page.locator('.pane.output').is_visible()
        page.locator('button[data-view=split]').click()
        assert page.locator('.pane.output').is_visible()
        page.locator('button[data-tab=file]').click()
        assert page.locator('#file-info').get_by_text('Embedded metadata').is_visible()
        # JPEG search diagnostics are collapsed by default and stay open across re-renders.
        details = page.locator('#search-details')
        expect(details).not_to_have_attribute('open', '')
        assert not page.locator('#search-details dl').is_visible()
        details.locator('summary').click()
        expect(details).to_contain_text('Quality trials')
        assert page.locator('#search-details dl').is_visible()
        page.locator('button[data-tab=quality]').click()
        with page.expect_download() as download:
            page.locator('#start').click()
        path = download.value.path()
        data = path.read_bytes()
        assert data[:2] == b'\xff\xd8'
        assert hashlib.sha256(data).hexdigest() == before, 'Preview and saved output must be bit-identical'
        assert download.value.suggested_filename.startswith('fixture_fold_')
        expect(page.locator('#start')).to_be_disabled(timeout=60000)
        expect(page.locator('#search-details')).to_have_attribute('open', '')
        return data
    jpeg = compress()
    # A version-only ISO marker must not be mistaken for an HDR-base declaration.
    payload = b'urn:iso:std:iso:ts:21496:-1\0' + bytes(4)
    jpeg_with_marker = jpeg[:2] + b'\xff\xe2' + struct.pack('>H', len(payload)+2) + payload + jpeg[2:]
    page.locator('#clear').click()
    page.locator('#files').set_input_files({'name':'gainmap-primary.jpg','mimeType':'image/jpeg','buffer':jpeg_with_marker})
    ensure_preview()
    expect(page.locator('#preview-note')).to_contain_text('Actual encoded output', timeout=60000)
    context.set_offline(True)
    page.reload()
    page.locator('#engine.ready').wait_for(timeout=60000)
    compress()
    page.set_viewport_size({'width':390,'height':844})
    assert page.evaluate('() => document.documentElement.scrollWidth <= innerWidth')
    page.locator('#settings-toggle').click()
    assert page.locator('#inspector').is_visible()
    # The mobile drawer is modal: dialog semantics and an inert background.
    assert page.locator('#inspector').get_attribute('role') == 'dialog'
    assert page.evaluate("document.querySelector('.workbench').inert && document.querySelector('.bottom-bar').inert")
    page.locator('button[data-tab=file]').click()
    assert page.locator('#file-info').is_visible()
    page.locator('#close-settings').click()
    assert not page.locator('#inspector').is_visible()
    assert not page.evaluate("document.querySelector('.workbench').inert")
    expect(page.locator('#settings-toggle')).to_be_focused()
    page.set_viewport_size({'width':1280,'height':800})
    # Profile buttons expose their pressed state.
    page.locator('button[data-tab=quality]').click()
    page.locator('button[data-profile=compact]').click()
    expect(page.locator('button[data-profile=compact]')).to_have_attribute('aria-pressed', 'true')
    page.locator('button[data-profile=quality]').click()
    # Removing a file keeps keyboard focus in the app instead of dropping it on <body>.
    page.locator('#queue .remove').first.click()
    expect(page.locator('#count')).to_have_text('0')
    assert page.evaluate('document.activeElement && document.activeElement !== document.body')
    # Install icons referenced by the manifest are served and precached.
    for icon in page.evaluate("async () => (await (await fetch('./manifest.webmanifest')).json()).icons.map(i => i.src)"):
        assert page.evaluate('async src => (await fetch(src)).ok', icon), icon
    # Quality-first Auto: exact at original size, original retained when nothing is gained.
    auto = browser.new_context(viewport={'width':1280,'height':800}, accept_downloads=True)
    ap = auto.new_page()
    ap.on('pageerror', lambda e: errors.append(str(e)))
    downloads = []
    ap.on('download', lambda d: downloads.append(d))
    ap.goto(url)
    ap.locator('#engine.ready').wait_for(timeout=60000)
    expect(ap.locator('#photoFormat option[value=auto]')).to_have_text('Auto · preserve format')
    expect(ap.locator('#profile-hint')).to_have_text('Full resolution. Lossless in Auto where supported; HEIC/TIFF/GIF/BMP are converted, and HEIC to JPEG is lossy. JPEGs are not re-encoded.')
    ap.locator('button[data-profile=balanced]').click()
    assert [ap.locator('#'+k).input_value() for k in ('jpegQuality','photoMaxEdge','minPsnr','photoFidelity','jpegSearch')] == ['85','2560','35','balanced','adaptive'], 'Balanced preset values'
    assert ap.locator('#jpegReencode').is_checked()
    expect(ap.locator('#jpegRole')).to_have_text('starting point')
    expect(ap.locator('#profile-hint')).to_contain_text('2560 px')
    ap.locator('button[data-profile=compact]').click()
    assert [ap.locator('#'+k).input_value() for k in ('jpegQuality','photoMaxEdge','minPsnr','photoFidelity','jpegSearch')] == ['75','1920','30','compact','adaptive']
    assert ap.locator('#jpegReencode').is_checked()
    ap.locator('button[data-profile=quality]').click()
    assert [ap.locator('#'+k).input_value() for k in ('jpegQuality','photoMaxEdge','minPsnr','photoFidelity','jpegSearch')] == ['94','0','38','strict','floor']
    assert not ap.locator('#jpegReencode').is_checked()
    expect(ap.locator('#jpegRole')).to_have_text('minimum')
    stored = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 48,48,8,2,0,0,0)) + chunk(b'IDAT', zlib.compress(pixels, 0)) + chunk(b'IEND', b'')
    ap.locator('#files').set_input_files({'name':'stored.png','mimeType':'image/png','buffer':stored})
    ap.locator('#result-media img').wait_for(timeout=60000)
    expect(ap.locator('#file-quality')).to_have_text('Exact samples', timeout=60000)
    with ap.expect_download() as dl:
        ap.locator('#start').click()
    exact = dl.value.path().read_bytes()
    assert exact[:8] == b'\x89PNG\r\n\x1a\n' and len(exact) < len(stored)
    ap.locator('button[data-tab=file]').click()
    expect(ap.locator('#file-info')).to_contain_text('Exact samples (decoded pixels identical)')
    ap.locator('button[data-tab=quality]').click()
    ap.locator('#clear').click()
    n = len(downloads)
    ap.locator('#files').set_input_files({'name':'already.jpg','mimeType':'image/jpeg','buffer':jpeg})
    expect(ap.locator('#result-label')).to_have_text('ORIGINAL RETAINED', timeout=60000)
    ap.locator('#result-media img').wait_for(timeout=60000)
    expect(ap.locator('#result-notice')).to_contain_text('original is kept unchanged')
    same_reference = """async () => {
        const [a, b] = ['#source-media img', '#result-media img'].map(s => document.querySelector(s));
        if (!a?.complete || !b?.complete || !a.naturalWidth || !b.naturalWidth) return false;
        const bytes = async img => new Uint8Array(await (await fetch(img.src)).arrayBuffer()).join();
        const ra = a.getBoundingClientRect(), rb = b.getBoundingClientRect();
        return a.naturalWidth === b.naturalWidth && a.naturalHeight === b.naturalHeight
            && Math.abs(ra.width - rb.width) < 1.5 && Math.abs(ra.height - rb.height) < 1.5
            && await bytes(a) === await bytes(b);
    }"""
    # The notice sits below both panes, so both viewports keep the same height (widths differ only by the 1px divider).
    assert ap.evaluate("() => { const [a, b] = [...document.querySelectorAll('#comparison .media')].map(m => m.getBoundingClientRect()); return Math.abs(a.width - b.width) < 1.5 && Math.abs(a.height - b.height) < 0.5; }")
    ap.wait_for_function(same_reference, timeout=60000)
    expect(ap.locator('#file-savings')).to_have_text('0%')
    ap.locator('#start').click()
    expect(ap.locator('#selected-subtitle')).to_contain_text('Original retained', timeout=60000)
    ap.wait_for_timeout(500)
    assert len(downloads) == n, 'A retained original must not be downloaded'
    expect(ap.locator('#start')).to_be_disabled()
    # Reselecting a processed retained photo must not show the full-size original
    # before the bounded SDR reference shared with the source pane is ready.
    ap.locator('#files').set_input_files({'name':'other.png','mimeType':'image/png','buffer':stored})
    ap.locator('.queue-select[title="other.png"]').click()
    expect(ap.locator('#selected-name')).to_have_text('other.png')
    ap.locator('.queue-select[title="already.jpg"]').click()
    assert ap.evaluate("() => !document.querySelector('#result-media img') || !!document.querySelector('#source-media img')"), 'Retained pane bypassed the SDR reference'
    expect(ap.locator('#result-label')).to_have_text('ORIGINAL RETAINED', timeout=60000)
    ap.wait_for_function(same_reference, timeout=60000)
    auto.close()
    # The engine classifies every file by content before any preview: names and
    # MIME types never decide, and the cache key follows the real media kind.
    def ffmpeg(*args):
        with tempfile.TemporaryDirectory() as d:
            out = pathlib.Path(d) / args[-1]
            subprocess.run(['ffmpeg', '-nostdin', '-y', '-v', 'error', *args[:-1], str(out)], check=True)
            return out.read_bytes()
    mp4 = ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=96x64:rate=12', '-t', '1', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', 'clip.mp4')
    pcm = ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=96x64:rate=12', '-f', 'lavfi', '-i', 'sine=frequency=440:sample_rate=48000', '-t', '1', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-c:a', 'pcm_s16le', 'pcm.mov')
    fast = ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=96x64:rate=300', '-t', '0.5', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', 'fast.mov')
    kinds = browser.new_context(viewport={'width':1280,'height':800}, accept_downloads=True)
    kp = kinds.new_page()
    kp.on('pageerror', lambda e: errors.append(str(e)))
    kdownloads = []
    kp.on('download', lambda d: kdownloads.append(d))
    kp.goto(url)
    kp.locator('#engine.ready').wait_for(timeout=60000)
    # Extension-less MP4 without a MIME type: a video, so nothing is encoded until Preview is pressed.
    kp.locator('#files').set_input_files({'name':'clip','mimeType':'','buffer':mp4})
    expect(kp.locator('#selected-subtitle')).to_contain_text('Video', timeout=60000)
    expect(kp.locator('#preview-note')).to_contain_text('Press Preview when ready', timeout=60000)
    kp.locator('#preview').click()
    expect(kp.locator('#preview-note')).to_contain_text('Actual encoded output', timeout=120000)
    kp.locator('#quality-tab details').nth(0).locator('summary').click()
    kp.locator('#videoQp').fill('30')
    expect(kp.locator('#preview-note')).to_contain_text('Press Preview when ready', timeout=60000)
    # A JPEG named .mp4 with a video MIME type is a photo: it previews automatically,
    # and a photo setting change invalidates its cached preview.
    kp.locator('#clear').click()
    kp.locator('#files').set_input_files({'name':'photo.mp4','mimeType':'video/mp4','buffer':jpeg})
    expect(kp.locator('#selected-subtitle')).to_contain_text('Photograph', timeout=60000)
    kp.locator('#photoFormat').select_option('png')
    expect(kp.locator('#result-caption')).to_contain_text('PNG', timeout=60000)
    kp.locator('#photoFormat').select_option('jpg')
    expect(kp.locator('#result-caption')).to_contain_text('JPG', timeout=60000)
    # A result that lost the original's audio is never saved automatically.
    kp.locator('#clear').click()
    kp.locator('#files').set_input_files({'name':'pcm.mov','mimeType':'video/quicktime','buffer':pcm})
    expect(kp.locator('#selected-subtitle')).to_contain_text('Video', timeout=60000)
    n = len(kdownloads)
    kp.locator('#start').click()
    expect(kp.locator('#selected-subtitle')).to_contain_text('Review: no audio', timeout=120000)
    expect(kp.locator('#result-notice')).to_contain_text('no audio')
    kp.wait_for_timeout(500)
    assert len(kdownloads) == n, 'A result without the original audio must not be saved automatically'
    # An unsupported file in the queue must not block saving a reviewed result.
    kp.locator('#files').set_input_files({'name':'notes','mimeType':'','buffer':b'just some text, not media'})
    with kp.expect_download(timeout=60000) as dl:
        kp.locator('#start').click()
    assert dl.value.suggested_filename.endswith('.mp4')
    expect(kp.locator('#queue')).to_contain_text('Unsupported', timeout=60000)
    # Failures and unsupported files stay in the status line after the batch.
    expect(kp.locator('#notice')).to_contain_text('1 file(s) not supported. notes: ')
    kp.locator('#clear').click()
    # A lone unsupported file: its reason is shown as soon as it is identified; there is nothing to compress.
    kp.locator('#files').set_input_files({'name':'notes','mimeType':'','buffer':b'just some text, not media'})
    expect(kp.locator('#notice')).to_contain_text('notes: Unrecognized file content', timeout=60000)
    expect(kp.locator('#start')).to_be_disabled()
    kp.locator('#clear').click()
    kp.locator('#files').set_input_files([{'name':'clip.mp4','mimeType':'video/mp4','buffer':mp4},{'name':'notes','mimeType':'','buffer':b'just some text, not media'}])
    kp.locator('#start').click()
    expect(kp.locator('#notice')).to_contain_text('1 file(s) not supported. notes: ', timeout=120000)
    kp.locator('#clear').click()
    kp.locator('#files').set_input_files({'name':'fast.mov','mimeType':'video/quicktime','buffer':fast})
    expect(kp.locator('#selected-subtitle')).to_contain_text('Video', timeout=60000)
    kp.locator('#start').click()
    expect(kp.locator('#notice')).to_contain_text('fast.mov: Supported video range: 1–240 fps', timeout=120000)
    expect(kp.locator('#selected-subtitle')).to_contain_text('Error')
    kinds.close()
    assert not errors, errors
    # Without WebAssembly SIMD the worker falls back to the scalar engine, which
    # must load and convert. The detection is forced false by rewriting the
    # served worker (no service worker here, so no precache hash to defeat).
    scalar = browser.new_context(service_workers='block')
    def no_simd(route):
        body = route.fetch().text()
        forced = body.replace('const simd=WebAssembly.validate(', 'const simd=false&&WebAssembly.validate(')
        assert forced != body, 'SIMD detection not found in worker.js'
        route.fulfill(body=forced, content_type='text/javascript')
    scalar.route(re.compile(r'/worker\.js$'), no_simd)
    wasm_requests = []
    scalar.on('request', lambda r: r.url.endswith('.wasm') and wasm_requests.append(r.url.rsplit('/', 1)[1]))
    sp = scalar.new_page()
    sp.on('pageerror', lambda e: errors.append(str(e)))
    sp.goto(url)
    sp.locator('#engine.ready').wait_for(timeout=60000)
    expect(sp.locator('#engine')).to_have_attribute('title', re.compile(r'· scalar engine$'))
    assert wasm_requests == ['medafold_bg.wasm'], wasm_requests
    sp.locator('#files').set_input_files({'name':'scalar.png','mimeType':'image/png','buffer':png})
    sp.locator('#result-media img').wait_for(timeout=60000)
    expect(sp.locator('#result-media img')).to_have_js_property('naturalWidth', 48, timeout=60000)
    scalar.close()
    assert not errors, errors
    # A deliberately stalled worker must time out without relaxing CSP or
    # blocking the UI. Virtual clock keeps this test fast.
    stalled = browser.new_context(service_workers='block')
    stalled_page = stalled.new_page()
    stalled_page.clock.install()
    release_id = json.loads((root/'release.json').read_text())['id']
    stalled_page.add_init_script('window.testRevision = '+json.dumps(release_id)+';'+"""
      window.Worker = class {
        constructor() { queueMicrotask(() => this.onmessage?.({data:{type:'ready',revision:window.testRevision}})); }
        postMessage(m) { queueMicrotask(() => this.onmessage?.({data:{type:'progress',id:m.id,stage:'Decoding source image'}})); }
        terminate() { window.terminatedWorkers = (window.terminatedWorkers || 0) + 1; }
      };
    """)
    stalled_page.goto(url)
    expect(stalled_page.locator('#engine')).to_have_class('status ready')
    stalled_page.locator('#files').set_input_files({'name':'stalled.png','mimeType':'image/png','buffer':png})
    stalled_page.clock.run_for(1000)
    expect(stalled_page.locator('#preview-note')).to_contain_text('Decoding source image')
    stalled_page.clock.fast_forward(61_000)
    expect(stalled_page.locator('#preview-note')).to_contain_text('Decoding source image')
    assert stalled_page.evaluate('window.terminatedWorkers || 0') == 0, 'No idle cutoff'
    stalled_page.clock.fast_forward(120_000)
    expect(stalled_page.locator('#preview-note')).to_contain_text('Timed out')
    assert stalled_page.evaluate('window.terminatedWorkers || 0') == 1
    stalled_page.clock.fast_forward(20_000)
    assert stalled_page.evaluate('window.terminatedWorkers || 0') == 1, 'No automatic retry'
    stalled_page.locator('#quality-tab details').nth(0).locator('summary').click()
    stalled_page.locator('#timeBudget').select_option('1')
    stalled_page.clock.run_for(1000)
    stalled_page.clock.fast_forward(61_000)
    expect(stalled_page.locator('#preview-note')).to_contain_text('Timed out after 60 s')
    assert stalled_page.evaluate('window.terminatedWorkers || 0') == 2
    expect(stalled_page.locator('#preview')).to_have_text('Refresh preview')
    expect(stalled_page.locator('#preview-elapsed')).to_be_hidden()
    stalled.close()
    browser.close()
    # A non-localhost http origin is not a secure context: the app must say so
    # and never start the engine, instead of failing later with a TypeError.
    insecure_browser = p.chromium.launch(args=['--host-resolver-rules=MAP medafold.test 127.0.0.1'])
    insecure = insecure_browser.new_page()
    insecure.goto(f'http://medafold.test:{server.server_port}/')
    expect(insecure.locator('#engine')).to_contain_text('Secure context required')
    insecure.locator('#files').set_input_files({'name':'insecure.png','mimeType':'image/png','buffer':png})
    expect(insecure.locator('#preview-note')).to_contain_text('HTTPS', timeout=10000)
    expect(insecure.locator('#engine')).to_contain_text('Secure context required')
    insecure_browser.close()
server.shutdown()
print('SIMD128 engine selection and scalar fallback, content classification, kind-aware preview cache, no auto-save on lost audio, strict Auto exact output, retained originals, preset values, actual WASM preview, matching download, metadata inspector, offline reload, mobile controls and failure reporting passed')
