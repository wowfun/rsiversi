"""Check the recorded preview ancestor policy with WebKitGTK on loopback."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading

import gi

gi.require_version('Gtk', '3.0')
gi.require_version('WebKit2', '4.1')
from gi.repository import GLib, Gtk, WebKit2


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--policy', type=Path, required=True)
parser.add_argument('--assets', type=Path, required=True)
parser.add_argument('--report', type=Path, required=True)
args = parser.parse_args()
policy = json.loads(args.policy.read_text())
assert policy['frame-ancestors'] == '{workbench}'
viewer = (args.assets / 'preview-local.html').read_bytes()
requested = set()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        if self.path.startswith('/viewer/'):
            requested.add(self.path)
            headers = policy.copy()
            if self.path == '/viewer/control':
                del headers['frame-ancestors']
            self.send_response(200)
            self.send_header('Content-Security-Policy', '; '.join(f'{k} {v}' for k, v in headers.items()))
            body = viewer
        elif self.path in ('/local', '/foreign', '/control'):
            self.send_response(200)
            body = parent.replace('CHILD', policy['frame-ancestors'] + '/viewer' + self.path).encode()
        else:
            self.send_error(404)
            return
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body)


parent = """<!doctype html><body><script>
const frame = document.createElement('iframe');
frame.sandbox = 'allow-scripts';
addEventListener('message', e => {
    if (e.source === frame.contentWindow && e.data === 'probe-rendered') document.title = e.origin === 'null' ? 'painted' : 'wrong-origin';
});
frame.onload = () => {
    frame.contentWindow.postMessage({name:'probe.txt', mime:'text/plain',
        bytes:new TextEncoder().encode('local viewer')}, '*');
    setTimeout(() => { if (!document.title) document.title = 'no-paint'; }, 1500);
};
frame.src = 'CHILD';
document.body.append(frame);
</script>"""


def origin(server):
    return 'http://127.0.0.1:' + str(server.server_port)


def run_case(server, name):
    loop = GLib.MainLoop()
    outcomes = []

    def changed(view, _):
        if view.get_title() in ('painted', 'no-paint', 'wrong-origin'):
            outcomes.append(view.get_title())
            loop.quit()

    signal = view.connect('notify::title', changed)
    deadline = GLib.timeout_add_seconds(10, loop.quit)
    view.load_uri(origin(server) + '/' + name)
    loop.run()
    view.disconnect(signal)
    assert outcomes, f'WebKitGTK did not finish the {name} case'
    GLib.source_remove(deadline)
    assert '/viewer/' + name in requested
    return outcomes[0]


window = Gtk.Window()
view = WebKit2.WebView.new_with_context(WebKit2.WebContext.new_ephemeral())
view.get_user_content_manager().add_script(WebKit2.UserScript.new("""
    if (window !== top && location.pathname.startsWith('/viewer/')) {
        const observer = new MutationObserver(() => {
            if (document.querySelector('pre')?.textContent !== 'local viewer') return;
            observer.disconnect();
            parent.postMessage('probe-rendered', '*');
        });
        observer.observe(document.body, {childList: true, subtree: true});
    }
""", WebKit2.UserContentInjectedFrames.ALL_FRAMES, WebKit2.UserScriptInjectionTime.END, None, None))
window.add(view)
window.show_all()
with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as local, ThreadingHTTPServer(('127.0.0.1', 0), Handler) as foreign:
    policy['frame-ancestors'] = origin(local)
    for server in (local, foreign):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        cases = {name: run_case(server, name) for name, server in
                 [('local', local), ('foreign', foreign), ('control', foreign)]}
        assert cases == {'local': 'painted', 'foreign': 'no-paint', 'control': 'painted'}, cases
        engine = f'{WebKit2.get_major_version()}.{WebKit2.get_minor_version()}.{WebKit2.get_micro_version()}'
        args.report.write_text(json.dumps({'engine': engine, 'cases': cases}, indent=2))
    finally:
        window.destroy()
        local.shutdown()
        foreign.shutdown()
