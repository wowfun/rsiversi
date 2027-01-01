"""An external site running on the test provider's separate loopback origin."""
from urllib.parse import urljoin

PAGE = b"""<!doctype html><meta charset=utf-8><link rel=icon href="data:,"><title>Sample workspace</title>
<style>body{background:#11483e;color:white;font:18px system-ui;padding:24px}
h1{font-weight:550;letter-spacing:-1px}small{color:#b2dfd2}</style>
<small>Local test page</small><h1>Sample workspace</h1>
<p>This document runs in a private browser tab.</p>
<script>
(async () => {
  const query = new URLSearchParams(location.search);
  const previous = localStorage.getItem('marker') || 'empty';
  localStorage.setItem('marker', 'present');
  const isolated = window === window.top && !window.__RSI_DESKTOP_INVOKE__ && !window.__TAURI_INTERNALS__ && !window.__TAURI__;
  const report = new URL('/guest-ready', location);
  report.searchParams.set('previous', previous);
  report.searchParams.set('isolated', String(isolated));
  report.searchParams.set('case', query.get('case'));
  report.searchParams.set('host',query.get('port'));
  if (query.get('topic') === '\\u793a\\u4f8b' && query.get('note') === 'x'.repeat(3000)) {
    report.searchParams.set('address', 'intact');
  }
  try {
    const response = await fetch('http://127.0.0.1:' + query.get('port') + '/guest-probe', {mode:'no-cors'});
    report.searchParams.set('probe', response.type);
  } catch { report.searchParams.set('probe', 'blocked'); }
  if (query.get("case") === "guards") {
    // A blocked navigation keeps the current document and its timer alive.
    setTimeout(() => {
      report.searchParams.set("redirect","blocked");
      location.replace(report);
    }, 600);
    location.href = 'http://127.0.0.1:' + query.get('port') + '/guest-redirect';
    return;
  }
  location.replace(report);
})();
</script>"""


def serve_guest(request):
    if request.path == '/guest-pending':
        # Keep the response pending until the browser cancels its request.
        request.connection.settimeout(5)
        try:
            request.rfile.read(1)
        except OSError:
            pass
        return
    if request.path == '/guest-disconnect':
        request.close_connection = True
        return
    if request.path.startswith('/guest-page?'):
        data = PAGE
    elif request.path.startswith('/guest-ready?'):
        data = PAGE.split(b'<script>')[0] + b"""<script>
        const args = new URLSearchParams(location.search);
        if (args.has("measure")) {
          const reportWidth = () => history.replaceState(null,"","#" + innerWidth);
          addEventListener("load", reportWidth);
          addEventListener("resize", reportWidth);
        }
        if (args.has("history")) {
          addEventListener("load", () => requestAnimationFrame(() => history.replaceState(null,"","#guest")));
          addEventListener("popstate", () => {
            if (location.hash==="#guest") requestAnimationFrame(() => history.pushState(null,"",location.href));
          });
        }
        if (args.get("case")==="visible") {
          const target = document.createElement("a");
          target.target="_blank";
          target.style="position:fixed;inset:0";
          target.setAttribute("aria-label","Popup policy check");
          let count = 0;
          target.onclick = () => {
            target.href = ["javascript:alert(1)", "http://127.0.0.1:" + args.get("host") + "/guest-popup", location.origin + "/guest-page?case=popup"][count++];
          };
          document.body.append(target);
        }
        </script>"""
    else:
        request.send_error(404)
        return
    request.send_response(200)
    request.send_header('Content-Type', 'text/html; charset=utf-8')
    request.send_header('X-Frame-Options', 'DENY')
    request.send_header('Content-Length', str(len(data)))
    request.end_headers()
    request.wfile.write(data)


def verify_history(script, until, click):
    """Exercise WebKitGTK's address changes outside a main document load."""
    ready = script("""
        window.guestFailures = 0;
        addEventListener("rsi-browser", ({detail}) => {
            if (detail.failed) window.guestFailures++;
            if (detail.busy && detail.url?.endsWith("/guest-pending")) window.guestPending = true;
        });
        return document.querySelector(".rsi-browser-address").value;
    """)

    def visit(url):
        script("""
            const field = document.querySelector(".rsi-browser-address");
            field.value = arguments[0];
            field.form.requestSubmit();
        """, [url])

    def settled(url, failures=0):
        until(lambda: script("""
            const hidden = document.querySelector(".rsi-browser-error").hidden;
            return document.querySelector(".rsi-browser-content").ariaBusy === "false" &&
              document.querySelector(".rsi-browser-viewport").hidden === !!arguments[1] &&
              document.querySelector(".rsi-browser-address").value === arguments[0] &&
              (arguments[1] ? !hidden && window.guestFailures === arguments[1] : hidden);
        """, [url, failures]), 5)

    visit(ready + '#notes')
    settled(ready + '#notes')
    click('[data-browser-action="back"]')
    settled(ready)
    click('[data-browser-action="forward"]')
    settled(ready + '#notes')
    visit(ready + '&history')
    settled(ready + '&history#guest')
    visit(ready + '&history#later')
    settled(ready + '&history#later')
    click('[data-browser-action="back"]')
    settled(ready + '&history#guest')
    until(lambda: script("return document.querySelector('[data-browser-action=forward]').disabled"), 5)

    # The page's layout width can exceed the visible dock even when the viewport shrinks.
    def reported_width():
        return script("return Number(document.querySelector('.rsi-browser-address').value.split('#')[1]) || 0")

    visit(ready + '&measure')
    full = until(reported_width, 5)
    click('[data-dock-action="split"]')
    until(lambda: 0 < reported_width() < full, 5)
    click('[data-dock-action="split"]')
    until(lambda: reported_width() == full, 5)

    visit(urljoin(ready, '/guest-pending'))
    until(lambda: script('return window.guestPending'), 5)
    failed = urljoin(ready, '/guest-disconnect')
    visit(failed)
    settled(failed, 1)
    click('[data-browser-action="reload"]')
    settled(failed, 2)
    visit(ready)
    settled(ready)


def verify_focus_handoff(script, until, painted):
    """Only the guest receives pointer input. XTest sends all assertions to native focus."""
    from contextlib import closing
    from native_pointer import drag
    from native_window import XDisplay

    results = {}
    with closing(XDisplay()) as keys:
        assert keys.focus(b'RSIversi')
        for surface, selector, visible in (
            ('popover', '[data-action="permission-options"]', ':popover-open'),
            ('settings', '[data-action="open-settings"]', 'dialog[open]'),
            ('close', '[data-close-browser-tab]', None),
        ):
            if surface == 'settings':
                script("document.querySelector('[data-action=toggle-navigation]').click()")
                until(lambda: script("return !!document.querySelector('[data-action=open-settings]')"), 5)
            painted()
            x, y = script("""
                const rect = document.querySelector('.rsi-browser-viewport').getBoundingClientRect();
                return [screenX + rect.x + rect.width/2, screenY + outerHeight - innerHeight + rect.y + rect.height/2];
            """)
            drag(x, y, 0, 0)
            until(lambda: script("return !document.hasFocus()"), 5)
            script("""
                window.unexpectedKeys = [];
                document.querySelector(arguments[0]).click();
            """, [selector])
            until(lambda: script("""
                const shown = arguments[0] ? document.querySelector(arguments[0]) :
                    !document.querySelector('[data-close-browser-tab]');
                return !!shown && document.hasFocus();
            """, [visible]), 5)
            keys.chord('Tab')
            until(lambda: script("return window.unexpectedKeys.includes('Tab')"), 5)
            keys.chord('Escape')
            until(lambda: script("return window.unexpectedKeys.includes('Escape')"), 5)
            if visible:
                until(lambda: script("return !document.querySelector(arguments[0])", [visible]), 5)
            if surface == 'settings':
                script("document.querySelector('[data-action=toggle-navigation]').click()")
            results[surface] = script("return window.unexpectedKeys")
            assert results[surface] == ['Tab', 'Escape'], results
    return results
