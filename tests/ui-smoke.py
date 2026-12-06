"""UI-only smoke test. Mocks the worker transport; never validates codecs."""
import http.server, threading, pathlib, functools, tempfile, os
from playwright.sync_api import sync_playwright
root=pathlib.Path(__file__).resolve().parents[1]/'web'
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self,*args):pass
server=http.server.ThreadingHTTPServer(('127.0.0.1',0),functools.partial(Quiet,directory=str(root)))
threading.Thread(target=server.serve_forever,daemon=True).start()
url=f'http://127.0.0.1:{server.server_port}/'
mock="""postMessage({type:'ready'});self.onmessage=({data:m})=>{postMessage({type:'result',id:m.id,info:{extension:'jpg',width:32,height:32,notes:['Mock result for UI testing only'],psnr:42,skipped:false},originalHash:'a',hash:'b',output:new Uint8Array([255,216,255,217])});};"""
with sync_playwright() as p:
    browser=p.chromium.launch(args=['--no-sandbox','--disable-dev-shm-usage'])
    page=browser.new_page(viewport={'width':1280,'height':900},service_workers='block')
    page.context.route('**/worker.js',lambda r:r.fulfill(status=200,content_type='text/javascript',body=mock))
    page.goto(url);page.locator('#engine.ready').wait_for()
    page.screenshot(path=str(root.parent.parent/'medafold-desktop.png'),full_page=True)
    page.locator('#files').set_input_files({'name':'sample.png','mimeType':'image/png','buffer':b'1234567890'})
    assert page.locator('#count').inner_text()=='1'
    page.locator('#preset').select_option('compact')
    assert page.locator('#jpegQuality').input_value()=='75' and page.locator('#jpegReencode').is_checked()
    page.locator('#start').click()
    page.get_by_text('Ready to save',exact=True).wait_for()
    assert page.locator('#output-total').inner_text()=='4 B'
    page.get_by_role('button',name='Remove').click()
    assert page.locator('#count').inner_text()=='0'
    page.set_viewport_size({'width':390,'height':844})
    page.screenshot(path=str(root.parent.parent/'medafold-mobile.png'),full_page=True)
    assert page.evaluate('document.documentElement.scrollWidth <= innerWidth')
    browser.close()
server.shutdown()
print('UI smoke passed (mock worker only), desktop and 390px mobile viewport')
