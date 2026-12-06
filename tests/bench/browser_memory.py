"""Full web-app memory and timing in headless Chromium (test-only).

usage: python3 tests/bench/browser_memory.py DIST_DIR PROFILE IMAGE [IMAGE...]

Serves DIST_DIR, selects the images in one batch (as a user would), waits for
the automatic preview of the first file (source pane + encoded preview), then
presses the start button and waits until the whole batch is finished
(downloads accepted). A sampler reads /proc every 100 ms and records the peak
resident memory of all Chromium processes started by this script, and of the
largest single process (the renderer, which hosts the dedicated worker and its
WASM memory). Desktop Chromium on Linux only: this is not a mobile measurement.
"""
import functools, http.server, json, os, pathlib, sys, threading, time
from playwright.sync_api import sync_playwright

root, profile, files = pathlib.Path(sys.argv[1]), sys.argv[2], [pathlib.Path(f) for f in sys.argv[3:]]

class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args): pass

server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(root)))
threading.Thread(target=server.serve_forever, daemon=True).start()

def descendants(pid):
    kids = {}
    for p in os.listdir('/proc'):
        if not p.isdigit(): continue
        try:
            ppid = int(open(f'/proc/{p}/stat').read().rsplit(')', 1)[1].split()[1])
        except OSError:
            continue
        kids.setdefault(ppid, []).append(int(p))
    out, todo = [], [pid]
    while todo:
        q = todo.pop()
        for c in kids.get(q, []): out.append(c); todo.append(c)
    return out

def rss_kib(pid):
    try:
        for line in open(f'/proc/{pid}/status'):
            if line.startswith('VmRSS:'): return int(line.split()[1])
    except OSError:
        pass
    return 0

peak = {'total': 0, 'largest': 0}
stop = threading.Event()
def sample():
    me = os.getpid()
    while not stop.is_set():
        r = [rss_kib(p) for p in descendants(me)]
        peak['total'] = max(peak['total'], sum(r))
        peak['largest'] = max(peak['largest'], max(r, default=0))
        time.sleep(0.1)

with sync_playwright() as p:
    browser = p.chromium.launch()
    context = browser.new_context(viewport={'width': 1280, 'height': 800}, accept_downloads=True)
    page = context.new_page()
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.goto(f'http://127.0.0.1:{server.server_port}/')
    page.locator('#engine.ready').wait_for(timeout=120000)
    page.locator(f'button[data-profile={profile}]').click()
    page.evaluate("() => { const c = document.querySelector('#sidecar'); if (c.checked) { c.checked = false; c.dispatchEvent(new Event('change', {bubbles: true})); } }")
    idle = {'total': 0, 'largest': 0}
    threading.Thread(target=sample, daemon=True).start()
    time.sleep(1.0)
    idle.update(peak)
    t0 = time.time()
    page.locator('#files').set_input_files([str(f) for f in files])
    page.wait_for_function("""() => { const t = document.querySelector('#preview-note')?.textContent || '';
        return /Actual encoded output|Original retained|retained|Error|error/.test(t) && document.querySelector('#source-media img, #source-media canvas'); }""", timeout=600000)
    t_preview = time.time() - t0
    if page.locator('#start').is_enabled():
        page.locator('#start').click()
        time.sleep(0.5)
    page.wait_for_function("""() => document.querySelector('#cancel').hidden && !/Processing|Queued/.test(document.querySelector('#queue').textContent)""", timeout=1800000)
    t_done = time.time() - t0
    states = page.locator('#queue').inner_text()
    stop.set()
    time.sleep(0.2)
    browser.close()
print(json.dumps({'dist': str(root), 'profile': profile, 'files': [f.name for f in files],
                  'first_preview_s': round(t_preview, 1), 'batch_done_s': round(t_done, 1),
                  'idle_total_mib': round(idle['total'] / 1024), 'peak_total_mib': round(peak['total'] / 1024),
                  'peak_largest_process_mib': round(peak['largest'] / 1024), 'page_errors': errors,
                  'queue': ' | '.join(l for l in states.splitlines() if l.strip())[:400]}))
