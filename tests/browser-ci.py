"""Browser integration test against the actually compiled Rust/WASM distribution."""
import functools, hashlib, http.server, pathlib, threading, struct, zlib
from playwright.sync_api import sync_playwright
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
    def ensure_preview():
        page.locator('#result-media img').wait_for(timeout=60000)
        page.wait_for_function("document.querySelector('#result-media img')?.naturalWidth === 48")
    def compress():
        page.locator('#photoFormat').select_option('jpg')
        page.locator('#quality-tab details').nth(0).locator('summary').click()
        page.locator('#minPsnr').fill('0')
        page.locator('#quality-tab details').nth(1).locator('summary').click()
        page.locator('#sidecar').uncheck()
        page.locator('#files').set_input_files({'name':'fixture.png','mimeType':'image/png','buffer':png})
        ensure_preview()
        page.locator('#jpegQuality').fill('82')
        page.wait_for_function("document.querySelector('#preview-note').textContent.includes('Actual encoded output')")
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
        page.locator('button[data-tab=quality]').click()
        with page.expect_download() as download:
            page.locator('#start').click()
        path = download.value.path()
        data = path.read_bytes()
        assert data[:2] == b'\xff\xd8'
        assert hashlib.sha256(data).hexdigest() == before, 'Preview and saved output must be bit-identical'
        assert download.value.suggested_filename.startswith('fixture_fold_')
        page.wait_for_function("document.querySelector('#start').disabled")
    compress()
    context.set_offline(True)
    page.reload()
    page.locator('#engine.ready').wait_for(timeout=60000)
    compress()
    page.set_viewport_size({'width':390,'height':844})
    assert page.evaluate('document.documentElement.scrollWidth <= innerWidth')
    page.locator('#settings-toggle').click()
    assert page.locator('#inspector').is_visible()
    page.locator('button[data-tab=file]').click()
    assert page.locator('#file-info').is_visible()
    page.locator('#close-settings').click()
    assert not page.locator('#inspector').is_visible()
    assert not errors, errors
    browser.close()
server.shutdown()
print('Actual WASM preview, matching download, metadata inspector, offline reload and mobile controls passed')
