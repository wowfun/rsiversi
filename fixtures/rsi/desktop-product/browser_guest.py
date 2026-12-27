"""An external site running on the test provider's separate loopback origin."""

PAGE = b"""<!doctype html><meta charset=utf-8><title>Sample workspace</title>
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
    if request.path.startswith('/guest-page?'):
        data = PAGE
    elif request.path.startswith('/guest-ready?'):
        data = PAGE.split(b'<script>')[0] + b"""<script>
        const args = new URLSearchParams(location.search);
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
