"""End-to-end browser test against the compiled static distribution."""
import functools,http.server,pathlib,threading,struct,zlib
from playwright.sync_api import sync_playwright
root=pathlib.Path(__file__).resolve().parents[1]/'dist'
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self,*args): pass
server=http.server.ThreadingHTTPServer(('127.0.0.1',0),functools.partial(Quiet,directory=str(root)))
threading.Thread(target=server.serve_forever,daemon=True).start()
url=f'http://127.0.0.1:{server.server_port}/'
def chunk(k,v): return struct.pack('>I',len(v))+k+v+struct.pack('>I',zlib.crc32(k+v)&0xffffffff)
pixels=b''.join(b'\0'+bytes([90,110,120])*48 for _ in range(48))
png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',48,48,8,2,0,0,0))+chunk(b'IDAT',zlib.compress(pixels))+chunk(b'IEND',b'')
with sync_playwright() as p:
    browser=p.chromium.launch()
    context=browser.new_context(viewport={'width':1280,'height':900},accept_downloads=True)
    page=context.new_page()
    page.goto(url);page.locator('#engine.ready').wait_for(timeout=60000)
    page.get_by_text('Offline assets installed',exact=True).wait_for(timeout=60000)
    def compress():
        page.locator('#photoFormat').select_option('jpg')
        page.locator('#minPsnr').fill('0')
        page.locator('#sidecar').uncheck()
        page.locator('#files').set_input_files({'name':'fixture.png','mimeType':'image/png','buffer':png})
        page.locator('#start').click()
        page.get_by_text('Ready to save',exact=True).wait_for(timeout=60000)
        with page.expect_download() as download:
            page.get_by_role('button',name='Download',exact=True).click()
        path=download.value.path()
        assert path.read_bytes()[:2]==b'\xff\xd8'
        assert download.value.suggested_filename.startswith('fixture_fold_')
    compress()
    context.set_offline(True)
    page.reload();page.locator('#engine.ready').wait_for(timeout=60000)
    compress()
    page.set_viewport_size({'width':390,'height':844})
    assert page.evaluate('document.documentElement.scrollWidth <= innerWidth')
    browser.close()
server.shutdown()
print('Live WASM conversion, download, offline reload and mobile layout passed')
