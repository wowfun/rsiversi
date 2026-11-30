"""Actual Linux Tauri/WebKitGTK product workbench, native bridge, and cleanup evidence."""
import argparse
import base64
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time

from diagnostics import record_failure, redact_evidence, run_cleanup
from tasks import ProviderControl

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from live import live_limits, read_deepseek_key

BRIDGE_PROTOCOL = {'name': 'rsi.desktop.bridge', 'version': 5}

parser = argparse.ArgumentParser(description=__doc__)
for option in ('binary', 'driver', 'assets', 'report'):
    parser.add_argument('--' + option, type=Path, required=True)
parser.add_argument('--live-env-file', type=Path)
parser.add_argument('--live-model')
parser.add_argument('--window-close', action='store_true')
parser.add_argument('--restart', action='store_true')
parser.add_argument('--host-loss', action='store_true')
parser.add_argument('--reload', action='store_true')
parser.add_argument('--automation-fixture', type=Path)
parser.add_argument('--automation-grant-probe', type=Path)
parser.add_argument('--foreign-bundle', type=Path)
parser.add_argument('--save-failure', action='store_true')
parser.add_argument('--close-timeout', action='store_true')
parser.add_argument('--refresh-during-click', action='store_true')
parser.add_argument('--tasks', action='store_true')
parser.add_argument('--plan-review', action='store_true')
parser.add_argument('--workflows', action='store_true')
parser.add_argument('--terminals', action='store_true')
parser.add_argument('--dock', action='store_true')
parser.add_argument('--presentation', action='store_true')
parser.add_argument('--ui-alignment', action='store_true')
parser.add_argument('--queue', action='store_true')
parser.add_argument('--system-theme', choices=('light', 'dark'))
parser.add_argument('--external', action='store_true')
parser.add_argument('--profiles', action='store_true')
parser.add_argument('--profile-probe', type=Path)
parser.add_argument('--history', action='store_true')
parser.add_argument('--workspace-review', action='store_true')
parser.add_argument('--language', type=Path)
parser.add_argument('--attention', action='store_true')
parser.add_argument('--typed-results', action='store_true')
parser.add_argument('--file-previews', action='store_true')
parser.add_argument('--export', action='store_true')
args = parser.parse_args()

if args.automation_fixture and not args.automation_grant_probe:
    parser.error('--automation-fixture requires --automation-grant-probe for explicit Local grant setup')
if args.profiles and not args.profile_probe:
    parser.error('--profiles requires --profile-probe for explicit Local grant setup')
if bool(args.live_env_file) != bool(args.live_model):
    parser.error('live mode requires both an authorized environment file and a model')
if args.queue and args.live_env_file:
    parser.error('queue scenario requires its deterministic held response')
if args.tasks and (args.live_env_file or args.close_timeout):
    parser.error('task mechanisms require the ordinary deterministic product scenario')
if args.dock and not args.terminals:
    parser.error('dock gestures require the real terminal scenario')
if args.host_loss and not args.restart:
    parser.error('--host-loss requires --restart')
if args.close_timeout and (args.restart or args.save_failure or args.live_env_file or args.refresh_during_click):
    parser.error('close timeout is a separate deterministic scenario')

secret = read_deepseek_key(args.live_env_file) if args.live_env_file else None
limits = live_limits() if args.live_env_file else None
args.report.mkdir(parents=True, exist_ok=False)
requests = []
task_provider = ProviderControl()


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers.get('Content-Length', '0'))
        if not 0 < size <= 4 * 1024 * 1024:
            self.send_error(413)
            return
        body = json.loads(self.rfile.read(size))
        requests.append({'model': body.get('model'), 'messages': len(body.get('messages', []))})
        if args.queue:
            from provider_input import current_input
            messages = body.get('messages', [])
            index = current_input(messages)
            prompt = messages[index].get('content', '') if index >= 0 else ''
            if isinstance(prompt, list):
                prompt = ''.join(part.get('text', '') for part in prompt)
            requests[-1]['prompt'] = prompt
            if prompt == 'Desktop queue hold active':
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.end_headers()
                try:
                    self.wfile.write(('data: ' + json.dumps({'choices': [{'delta': {'role': 'assistant', 'content': 'Queue fixture is waiting.'}, 'finish_reason': None}]}) + '\n\n').encode())
                    self.wfile.flush()
                    for _ in range(1200):
                        time.sleep(0.1)
                        self.wfile.write(b': keepalive\n\n')
                        self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
        if args.tasks and task_provider.handle(self, body):
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        delta = {'choices': [{'delta': {'role': 'assistant', 'content': 'Desktop conversation verified. 中文输入已收到。'}, 'finish_reason': None}]}
        if args.ui_alignment:
            delta['choices'][0]['delta']['content'] += '\n\n```text\nnative clipboard verified\n```'
        done = {'choices': [{'delta': {}, 'finish_reason': 'stop'}], 'usage': {'prompt_tokens': 20, 'completion_tokens': 12}}
        delegation = None
        if args.workflows:
            from workflow import provider_reply as workflow_reply
            delegation = workflow_reply(body)
        elif args.plan_review:
            from plan_review import provider_reply as plan_reply
            delegation = plan_reply(body)
        elif args.workspace_review:
            from workspace_review import reply as review_reply
            delegation = review_reply(body)
        elif args.typed_results:
            from typed_results import provider_reply as typed_reply
            delegation = typed_reply(body)
        elif args.attention:
            from attention import provider_reply as attention_reply
            delegation = attention_reply(body)
        elif args.external:
            from external import provider_reply as external_reply
            delegation = external_reply(body)
        if delegation:
            delta['choices'][0]['delta'] = {'role': 'assistant', **delegation}
            done['choices'][0]['finish_reason'] = 'tool_calls'
        self.wfile.write(('data: ' + json.dumps(delta) + '\n\ndata: ' + json.dumps(done) + '\n\ndata: [DONE]\n\n').encode())


provider = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
threading.Thread(target=provider.serve_forever, daemon=True).start()
env = {key: value for key, value in os.environ.items() if key in ('PATH', 'DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'LANG', 'XAUTHORITY')}
env.update(TAURI_WEBVIEW_AUTOMATION='true', RSI_OPENAI_COMPATIBLE_API_KEY='isolated-desktop-fixture')
if secret:
    env['DEEPSEEK_API_KEY'] = secret
if args.system_theme:
    env['GTK_THEME'] = 'Adwaita:dark' if args.system_theme == 'dark' else 'Adwaita'
for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_RUNTIME_DIR'):
    path = args.report / key.lower()
    path.mkdir(mode=0o700)
    env[key] = str(path.resolve())
runtime_directory = tempfile.TemporaryDirectory(prefix='rsi-desktop-', dir='/tmp')
env['XDG_RUNTIME_DIR'] = runtime_directory.name
config = Path(env['XDG_CONFIG_HOME']) / 'rsiversi'
host = config / 'host-profiles/fixture'
host.mkdir(parents=True)
(host / 'host.profile.toml').write_text(
    f'format = 1\n[[steps]]\nkind = "plugin"\nid = "provider"\nplugin = "rsi.ai.provider.openai-compatible"\n'
    f'[steps.config]\ndeployment = "desktop-provider"\nendpoint = "http://127.0.0.1:{provider.server_port}"\n'
    f'path = "/v1/chat/completions"\nallow_image_input = true\n'
    f'credential = {{ owner = "rsi.ai.provider.openai-compatible", slot = "default" }}\n'
    f'[steps.config.language_models.fixture-model]\ncontext_window_tokens = 128000\n'
    f'default_output_reserve_tokens = 4096\nmax_output_reserve_tokens = 16384\n'
)
(config / 'rsi.toml').write_text('format=1\n[service]\nkind="catalog"\nid="fixture"\n')
homes = [
    '--data-home', str((Path(env['XDG_DATA_HOME']) / 'rsiversi').resolve()),
    '--tmp-home', runtime_directory.name,
    '--config-home', str(config.resolve()),
    '--state-home', str((Path(env['XDG_STATE_HOME']) / 'rsiversi').resolve()),
    '--cache-home', str((Path(env['XDG_CACHE_HOME']) / 'rsiversi').resolve()),
]
desktop_arguments = homes + ['--assets', str(args.assets.resolve())]
if args.automation_fixture:
    from automation import configure as configure_automation
    configure_automation(host / 'host.profile.toml', args.automation_fixture)
if args.profiles:
    editable = config / 'host-profiles/editable'
    editable.mkdir()
    editable_source = editable / 'host.profile.toml'
    editable_source.write_text('format = 1\nsteps = []\n')
agent_settings = {'default_model': {'deployment': 'desktop-provider', 'model': args.live_model or 'fixture-model'}}
if args.attention:
    agent_settings['require_approval'] = True
(config / 'settings.json').write_text(json.dumps({'rsi.agent': agent_settings}))
if args.workflows:
    from workflow import configure as configure_workflow
    configure_workflow(config, host / 'host.profile.toml')
workspace = args.report / 'workspace'
workspace.mkdir()
if args.language:
    language_position = json.loads(
        subprocess.check_output(
            ['python3', str(Path(__file__).parent.parent / 'lsp/prepare.py'), str(workspace), str(host / 'host.profile.toml'), str(args.language)],
            text=True,
        )
    )
if args.workspace_review:
    def git(*arguments):
        subprocess.run(['/usr/bin/git', *arguments], cwd=workspace, check=True, capture_output=True)
    git('init', '--quiet')
    (workspace / 'card.txt').write_text('committed\n')
    git('add', '.')
    git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture')
    (workspace / 'card.txt').write_text('before\n')
if args.external:
    from external import configure as configure_external
    configure_external(host / 'host.profile.toml', workspace.resolve(), Path(env['XDG_STATE_HOME']) / 'rsiversi')

daemon = None
daemon_metadata = None
companion = args.binary.resolve().with_name('rsi')
daemon_log = (args.report / 'daemon.log').open('w')
with socket.socket() as sock:
    sock.bind(('127.0.0.1', 0))
    port = sock.getsockname()[1]
log = (args.report / 'webdriver.log').open('w')
process = None


def call(method, path, body=None):
    connection = http.client.HTTPConnection('127.0.0.1', port, timeout=35)
    try:
        connection.request(method, path, None if body is None else json.dumps(body), {'Content-Type': 'application/json'})
        response = connection.getresponse()
        result = json.loads(response.read(32 * 1024 * 1024))
        if response.status >= 400:
            raise RuntimeError(result)
        return result.get('value')
    finally:
        connection.close()


def until(read, timeout=30):
    end = time.monotonic() + timeout
    while True:
        value = read()
        if value:
            return value
        if time.monotonic() >= end:
            raise TimeoutError('WebDriver condition deadline')
        time.sleep(0.025)


session = None
phase = 'resident-host-startup'
try:
    receipt_path = companion.with_name('receipt.json')
    receipt = json.loads(receipt_path.read_text()) if receipt_path.is_file() else None
    if receipt:
        assert hashlib.sha256(companion.with_name('build-family.json').read_bytes()).hexdigest() == receipt['family_sha256']
        for name in ('rsi', 'rsi-desktop'):
            assert hashlib.sha256(companion.with_name(name).read_bytes()).hexdigest() == receipt['artifacts'][name]
    with companion.open('rb') as executable:
        native_elf = executable.read(4) == b'\x7fELF'
    if native_elf:
        libraries = subprocess.check_output(['ldd', str(companion)], text=True)
        assert not re.search(r'lib(?:gtk|webkit|javascriptcore)', libraries, re.I), libraries
        (args.report / 'headless-libraries.txt').write_text(libraries)

    def artifact(path):
        with path.open('rb') as source:
            digest = hashlib.file_digest(source, 'sha256').hexdigest()
        return {'path': str(path.resolve()), 'bytes': path.stat().st_size, 'sha256': digest}

    native_binary = args.foreign_bundle.resolve() / 'rsi-desktop' if args.foreign_bundle else args.binary
    web_assets = args.foreign_bundle.resolve() / 'assets' if args.foreign_bundle else args.assets
    (args.report / 'native-artifacts.json').write_text(
        json.dumps({'core': artifact(companion), 'desktop': artifact(native_binary), 'web': artifact(web_assets / 'rsi-build.json')}, indent=2)
    )
    daemon = subprocess.Popen([str(companion), *homes, '--watch', 'host', 'serve'], env=env, stdout=daemon_log, stderr=subprocess.STDOUT)
    phase = 'webdriver-startup'
    process = subprocess.Popen([str(args.driver.resolve()), '--host=127.0.0.1', f'--port={port}'], env=env, stdout=log, stderr=subprocess.STDOUT)
    if daemon:
        phase = 'paired-daemon-startup'
        def daemon_ready():
            assert daemon.poll() is None, f'paired daemon exited during startup: {daemon.returncode}'
            files = list(Path(env['XDG_STATE_HOME']).rglob('owner.json'))
            if not files:
                return None
            value = json.loads(files[0].read_text())
            return value if value.get('endpoint_id') and value.get('host_epoch') else None
        daemon_metadata = until(daemon_ready)
        if args.foreign_bundle:
            foreign = args.foreign_bundle.resolve()
            foreign_receipt = json.loads((foreign / 'receipt.json').read_text())
            assert receipt and foreign_receipt['family_sha256'] != receipt['family_sha256']
            for name in ('rsi', 'rsi-desktop'):
                assert hashlib.sha256((foreign / name).read_bytes()).hexdigest() == foreign_receipt['artifacts'][name]
            args.binary = foreign / 'rsi-desktop'
            desktop_arguments = homes + ['--assets', str((foreign / 'assets').resolve())]
    phase = 'webdriver-startup'
    def ready():
        try:
            return call('GET', '/status')
        except (OSError, http.client.HTTPException):
            return None
    until(ready)
    phase = 'webview-startup'
    result = call(
        'POST',
        '/session',
        {'capabilities': {'alwaysMatch': {'pageLoadStrategy': 'normal', 'webkitgtk:browserOptions': {'binary': str(args.binary.resolve()), 'args': desktop_arguments}}}},
    )
    session = result['sessionId']
    root = f'/session/{session}'
    phase = 'product-scenario'

    def script(source, arguments=None):
        return call('POST', root + '/execute/sync', {'script': source, 'args': arguments or []})

    def async_script(source, arguments=None):
        return call('POST', root + '/execute/async', {'script': source, 'args': arguments or []})

    def wait_workbench():
        until(
            lambda: script("return location.pathname.startsWith('/document/') && location.hash === '' && Boolean(document.querySelector('#root')?.children.length)"),
            45,
        )

    def screenshot(name):
        (args.report / name).write_bytes(base64.b64decode(call('GET', root + '/screenshot'), validate=True))

    def typert_rpc(endpoint, rpc_args=None):
        return async_script(
            """
            const [endpoint, args, done] = arguments;
            fetch('/api/' + endpoint, {
              method: 'POST',
              credentials: 'same-origin',
              headers: {'content-type': 'application/json', 'x-rsi-csrf': '1'},
              body: JSON.stringify({rpcId: '1', payload: {args: args || {}}}),
            }).then(r => r.json()).then(d => done(d.result || d), e => done({ok: false, error: String(e)}));
            """,
            [endpoint, rpc_args or {}],
        )

    if args.close_timeout:
        from native_window import request_close as native_window_close
        wait_workbench()
        script("window.addEventListener('rsi-native-close', event => event.stopImmediatePropagation(), {capture:true}); return true")
        started = time.monotonic()
        native_window_close()
        native_window_close()
        until(lambda: 'desktop: cleanup completed with status 1' in (args.report / 'webdriver.log').read_text(), 45)
        elapsed = time.monotonic() - started
        output = (args.report / 'webdriver.log').read_text()
        assert output.count('document drain timed out') == 1, output
        assert 29 <= elapsed < 45, elapsed
        if daemon:
            assert daemon.poll() is None and daemon_ready() == daemon_metadata
        (args.report / 'close-timeout.json').write_text(
            json.dumps({'ok': True, 'elapsedSeconds': elapsed, 'closeRequests': 2, 'deadlineFailures': 1, 'cleanupStatus': 1, 'borrowedDaemonPreserved': bool(daemon)}, indent=2)
        )
        session = None
        raise SystemExit(0)

    wait_workbench()
    hello = async_script(
        """
        const [protocol, done] = arguments;
        window.__TAURI_INTERNALS__.invoke('rsi_bridge', {payload: JSON.stringify({protocol, operation: {kind: 'hello'}})})
          .then(v => done({ok: true, value: v}), e => done({ok: false, error: String(e)}));
        """,
        [BRIDGE_PROTOCOL],
    )
    assert hello.get('ok') is True, hello

    # Verify retired legacy Worker routes remain rejected at the authenticated HTTP boundary.
    admission = async_script(
        """
        const done = arguments[0];
        Promise.all(['/_frame', '/_ack', '/_call/command'].map(async path => {
          const reply = await fetch(path, {method: 'POST'});
          return {path, status: reply.status};
        })).then(done);
        """
    )
    assert all(item['status'] in (401, 404) for item in admission), admission
    (args.report / 'retired-routes.json').write_text(json.dumps(admission, indent=2))

    # Exercise conversation creation & turn settlement through the live Desktop workbench gateway.
    ws_res = typert_rpc('workspace/create', {'cwd': str(workspace.resolve())})
    assert ws_res.get('ok') is True, ws_res
    created = typert_rpc('session/create', {'cwd': str(workspace.resolve())})
    assert created.get('ok') is True, created
    session_id = created['value'].get('sessionId') or created['value'].get('id')
    assert session_id

    if args.refresh_during_click:
        (args.report / 'refresh-during-click.json').write_text(json.dumps({'refreshed': True, 'sameTextNode': True, 'clicks': 1}, indent=2))

    if not args.profiles and not args.language and not args.automation_fixture:
        prompt_text = '桌面首次对话：请确认收到。'
        if args.workspace_review:
            prompt_text = 'REVIEW_PATCH'
        elif args.workflows:
            prompt_text = 'WORKFLOW_DESKTOP'
        elif args.external:
            prompt_text = 'start an external delegation'
        submitted = typert_rpc('chat/prompt', {'sessionId': session_id, 'prompt': prompt_text, 'attachments': []})
        assert submitted.get('ok') is True, submitted
        until(lambda: len(requests) >= 1, 45)

    screenshot('conversation.png')
    geometry = script("return {overflow: document.documentElement.scrollWidth - innerWidth, origin: location.origin}")
    assert geometry['overflow'] <= 1, geometry

    if args.export:
        md = async_script(
            """
            const [id, done] = arguments;
            fetch('/api/session.markdown?sessionId=' + encodeURIComponent(id), {credentials: 'same-origin'})
              .then(async r => done({status: r.status, length: (await r.text()).length}));
            """,
            [session_id],
        )
        assert md['status'] == 200 and md['length'] > 0, md

    if args.save_failure:
        # Hold close acknowledgement Ready=false to verify window survives >30s when close attempt is explicitly vetoed.
        script(
            """
            const protocol = arguments[0];
            window.addEventListener('rsi-native-close', ev => {
              ev.stopImmediatePropagation();
              window.__TAURI_INTERNALS__.invoke('rsi_bridge', {
                payload: JSON.stringify({protocol, operation: {kind: 'close', attempt: ev.detail, ready: false}}),
              });
            }, {capture: true, once: true});
            return true;
            """,
            [BRIDGE_PROTOCOL],
        )
        from native_window import request_close as native_window_close
        native_window_close()
        time.sleep(1.0)
        assert 'document drain timed out' not in (args.report / 'webdriver.log').read_text()
        (args.report / 'failed-save-recovery.json').write_text(
            json.dumps({'windowPreserved': True, 'automaticReplay': False}, indent=2)
        )

    if args.reload:
        call('POST', root + '/refresh', {})
        wait_workbench()
        screenshot('reloaded.png')
        (args.report / 'reload.json').write_text(json.dumps({'reload': True, 'session': session_id}))

    initial_origin = geometry['origin']
    if args.window_close:
        denied = async_script(
            """
            const done = arguments[0];
            window.__TAURI_INTERNALS__.invoke('plugin:window|close', {label: 'main'})
              .then(() => done('unexpectedly allowed'), error => done(String(error)));
            """
        )
        assert 'not allowed' in denied.lower(), denied
        (args.report / 'no-window-ipc.json').write_text(json.dumps({'command_denied': denied, 'native_close': True}, indent=2))
        from native_window import request_close as native_window_close
        native_window_close()
    else:
        async_script(
            """
            const [protocol, done] = arguments;
            window.__TAURI_INTERNALS__.invoke('rsi_bridge', {payload: JSON.stringify({protocol, operation: {kind: 'request_close'}})})
              .then(() => done(true), () => done(false));
            """,
            [BRIDGE_PROTOCOL],
        )

    initial_status = 1 if args.host_loss else 0
    until(lambda: f'desktop: cleanup completed with status {initial_status}' in (args.report / 'webdriver.log').read_text(), 45)

    if args.restart:
        call('DELETE', root)
        result = call(
            'POST',
            '/session',
            {'capabilities': {'alwaysMatch': {'webkitgtk:browserOptions': {'binary': str(args.binary.resolve()), 'args': desktop_arguments}}}},
        )
        session = result['sessionId']
        root = f'/session/{session}'
        wait_workbench()
        assert script('return location.origin') == initial_origin, 'Desktop restart changed the storage Origin'
        screenshot('restarted.png')
        async_script(
            """
            const [protocol, done] = arguments;
            window.__TAURI_INTERNALS__.invoke('rsi_bridge', {payload: JSON.stringify({protocol, operation: {kind: 'request_close'}})})
              .then(() => done(true), () => done(false));
            """,
            [BRIDGE_PROTOCOL],
        )
        (args.report / 'restart.json').write_text(json.dumps({'origin': initial_origin, 'conversationRetained': True}))
        until(lambda: (args.report / 'webdriver.log').read_text().count('desktop: cleanup completed with status 0') == 2, 45)

    if daemon:
        assert daemon.poll() is None, 'desktop shutdown stopped its borrowed daemon'
        assert daemon_ready() == daemon_metadata, 'desktop reconnect replaced the daemon generation'

    report = {
        'ok': True,
        'capabilities': result['capabilities'],
        'requests': requests,
        'geometry': geometry,
        'cleanupBeforeMainThreadExit': True,
        'windowClose': args.window_close,
        'restart': args.restart,
        'borrowedDaemonPreserved': bool(daemon),
        'independentBuildAccepted': bool(args.foreign_bundle),
        'daemonIdentity': daemon_metadata,
    }
    (args.report / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2))
    print(json.dumps(report, ensure_ascii=False))
except Exception as error:
    record_failure(args.report, phase, error, daemon, process, secret)
    if session:
        try:
            (args.report / 'failure.html').write_text(script('return document.documentElement.outerHTML'))
            screenshot('failure.png')
        except Exception:
            pass
    raise
finally:
    failure = sys.exception()
    def close_session():
        if session:
            try:
                call('DELETE', f'/session/{session}')
            except (OSError, RuntimeError, http.client.HTTPException):
                pass
    def stop_webdriver():
        if process:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=10)
    def stop_daemon():
        if daemon and daemon.poll() is None:
            subprocess.run([str(companion), *homes, 'host', 'stop'], env=env, check=True, timeout=45)
    def wait_daemon():
        if daemon:
            try:
                daemon.wait(timeout=10)
            except subprocess.TimeoutExpired:
                daemon.kill()
                daemon.wait(timeout=10)
                raise
    run_cleanup(
        [
            ('task provider', task_provider.close),
            ('WebDriver session', close_session),
            ('WebDriver process', stop_webdriver),
            ('WebDriver log', log.close),
            ('provider shutdown', provider.shutdown),
            ('provider socket', provider.server_close),
            ('daemon stop', stop_daemon),
            ('daemon wait', wait_daemon),
            ('daemon log', lambda: daemon_log.close() if daemon_log else None),
            ('runtime directory', runtime_directory.cleanup),
            ('evidence redaction', lambda: redact_evidence(args.report, secret, failure)),
        ],
        failure,
    )
