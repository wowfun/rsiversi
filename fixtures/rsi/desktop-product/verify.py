"""Actual Linux Tauri/WebKitGTK product workbench, native bridge, and cleanup evidence."""
import argparse
import base64
import http.client
from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time

from browser_guest import serve_guest
from active_memory import ActiveWorkspace
from artifacts import native_artifacts
from provider_input import LIVE_MARKER, configure_provider, live_prompt, live_receipt, provider_cleanup, provider_credentials
from diagnostics import record_failure, redact_evidence, run_cleanup

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from live import live_limits, read_deepseek_key
from product_home import create_product_home

BRIDGE_PROTOCOL = json.loads((Path(__file__).resolve().parents[3] / 'crates/rsi/desktop-bridge/wire-contract.json').read_text())

parser = argparse.ArgumentParser(description=__doc__)
for option in ('binary', 'driver', 'assets', 'report'):
    parser.add_argument('--' + option, type=Path, required=True)
parser.add_argument('--live-env-file', type=Path)
parser.add_argument('--live-model')
parser.add_argument('--window-close', action='store_true')
parser.add_argument('--restart', action='store_true')
scenario = parser.add_mutually_exclusive_group()
scenario.add_argument('--idle-memory', action='store_true')
scenario.add_argument('--active-memory', action='store_true')
scenario.add_argument('--cold-workflow', action='store_true')
parser.add_argument('--host-loss', action='store_true')
parser.add_argument('--reload', action='store_true')
parser.add_argument('--automation-fixture', type=Path)
parser.add_argument('--automation-grant-probe', type=Path)
parser.add_argument('--foreign-bundle', type=Path)
parser.add_argument('--close-veto', action='store_true')
scenario.add_argument('--close-timeout', action='store_true')
parser.add_argument('--refresh-during-click', action='store_true')
scenario.add_argument('--tasks', action='store_true')
scenario.add_argument('--chat-import', action='store_true')
scenario.add_argument('--plan-review', action='store_true')
scenario.add_argument('--ptc', action='store_true')
parser.add_argument('--terminals', action='store_true')
parser.add_argument('--dock', action='store_true')
parser.add_argument('--presentation', action='store_true')
parser.add_argument('--ui-alignment', action='store_true')
scenario.add_argument('--ibus-pinyin', action='store_true')
scenario.add_argument('--queue', action='store_true')
scenario.add_argument('--peer-run', action='store_true')
parser.add_argument('--system-theme', choices=('light', 'dark'))
scenario.add_argument('--external', action='store_true')
parser.add_argument('--profiles', action='store_true')
parser.add_argument('--profile-probe', type=Path)
parser.add_argument('--history', action='store_true')
scenario.add_argument('--workspace-review', action='store_true')
scenario.add_argument('--language', type=Path)
scenario.add_argument('--attention', action='store_true')
scenario.add_argument('--typed-results', action='store_true')
parser.add_argument('--file-previews', action='store_true')
parser.add_argument('--native-browser', action='store_true')
parser.add_argument('--sandbox-slice', action='store_true')
parser.add_argument('--export', action='store_true')
parser.add_argument('--action-cards', action='store_true')
args = parser.parse_args()

if args.automation_fixture and not args.automation_grant_probe:
    parser.error('--automation-fixture requires --automation-grant-probe for explicit Local grant setup')
if args.profiles and not args.profile_probe:
    parser.error('--profiles requires --profile-probe for explicit Local grant setup')
if bool(args.live_env_file) != bool(args.live_model):
    parser.error('live mode requires both an authorized environment file and a model')
if args.live_env_file and any((args.cold_workflow, args.active_memory, args.queue, args.peer_run, args.plan_review, args.typed_results, args.attention,
                               args.ptc, args.tasks, args.native_browser, args.external, args.workspace_review, args.language, args.ibus_pinyin)):
    parser.error('live mode has its own prompt and cannot run a scripted scenario')
if args.dock and not args.terminals:
    parser.error('dock gestures require the real terminal scenario')
if args.peer_run and args.host_loss:
    parser.error('The peer task needs the same running Host through Desktop shutdown')
if args.host_loss and not args.restart:
    parser.error('--host-loss requires --restart')
if args.close_timeout and (args.restart or args.close_veto or args.live_env_file or args.refresh_during_click):
    parser.error('close timeout is a separate deterministic scenario')

secret = read_deepseek_key(args.live_env_file) if args.live_env_file else None
limits = live_limits() if args.live_env_file else None
args.report.mkdir(parents=True, exist_ok=False)
requests = []
peer = None
active_workspace = ActiveWorkspace() if args.active_memory or args.cold_workflow else None
if args.tasks:
    from tasks import FILE, ProviderControl, check_reminder, verify as verify_tasks
    task_provider = ProviderControl()


class Provider(BaseHTTPRequestHandler):
    do_GET = serve_guest

    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers.get('Content-Length', '0'))
        if not 0 < size <= 4 * 1024 * 1024:
            self.send_error(413)
            return
        body = json.loads(self.rfile.read(size))
        request = {'model': body.get('model'), 'messages': len(body.get('messages', []))}
        requests.append(request)
        if active_workspace:
            active_workspace.respond(self, body)
            return
        if args.queue:
            from queue_scenario import HOLD, latest_prompt
            prompt = latest_prompt(body.get('messages', []))
            request['prompt'] = prompt
            if prompt == HOLD:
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
        if args.action_cards:
            from action_cards import FENCE
            delta['choices'][0]['delta']['content'] += FENCE
        if args.ui_alignment:
            delta['choices'][0]['delta']['content'] += '\n\n```text\nnative clipboard verified\n```'
        done = {'choices': [{'delta': {}, 'finish_reason': 'stop'}], 'usage': {'prompt_tokens': 20, 'completion_tokens': 12}}
        delegation = None
        if args.ptc:
            from ptc import provider_reply as ptc_reply
            delegation = ptc_reply(body)
        elif args.plan_review:
            from plan_review import provider_reply as plan_reply
            delegation = plan_reply(body, request)
        elif args.workspace_review:
            from workspace_review import reply as review_reply
            delegation = review_reply(body)
        elif args.typed_results:
            from typed_results import provider_reply as typed_reply
            delegation = typed_reply(body, request)
        elif args.attention:
            from attention import provider_reply as attention_reply
            delegation = attention_reply(body, request)
        elif args.external:
            from external import provider_reply as external_reply
            delegation = external_reply(body)
        if delegation:
            delta['choices'][0]['delta'] = {'role': 'assistant', **delegation}
            done['choices'][0]['finish_reason'] = 'tool_calls'
        self.wfile.write(('data: ' + json.dumps(delta) + '\n\ndata: ' + json.dumps(done) + '\n\ndata: [DONE]\n\n').encode())


env = {key: value for key, value in os.environ.items() if key in ('PATH', 'DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'LANG', 'XAUTHORITY', 'FONTCONFIG_FILE')}
env['TAURI_WEBVIEW_AUTOMATION'] = 'true'
if args.ibus_pinyin:
    env.update(GTK_IM_MODULE='ibus', IBUS_ADDRESS=os.environ['IBUS_ADDRESS'])
if args.system_theme:
    env['GTK_THEME'] = 'Adwaita:dark' if args.system_theme == 'dark' else 'Adwaita'
product_home, product_root = create_product_home(args.report.parent)
for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME'):
    path = product_root / key.lower()
    path.mkdir(mode=0o700)
    env[key] = str(path.resolve())
runtime_directory = tempfile.TemporaryDirectory(prefix='rsi-desktop-')
env['XDG_RUNTIME_DIR'] = runtime_directory.name
if args.idle_memory or active_workspace or args.native_browser:
    (Path(env['HOME']) / 'Documents').mkdir()
    (Path(env['XDG_CONFIG_HOME']) / 'user-dirs.dirs').write_text('XDG_DOCUMENTS_DIR="$HOME/Documents"\n')
config = Path(env['XDG_CONFIG_HOME']) / 'rsiversi'
profile, provider = configure_provider(config, args, limits, Provider)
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
    configure_automation(profile, args.automation_fixture)
if args.profiles:
    editable = config / 'host-profiles/editable'
    editable.mkdir()
    editable_source = editable / 'host.profile.toml'
    editable_source.write_text('format = 1\nsteps = []\n')
if args.ptc:
    from ptc import configure as configure_ptc
    configure_ptc(config, profile)
workspace = args.report / 'workspace'
workspace.mkdir()
if args.sandbox_slice:
    from native_bridge import prepare_sandbox
    prepare_sandbox(workspace, BRIDGE_PROTOCOL)
if args.language:
    language_position = json.loads(
        subprocess.check_output(
            ['python3', str(Path(__file__).parent.parent / 'lsp/prepare.py'), str(workspace), str(profile), str(args.language)],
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
if args.workspace_review or args.tasks:
    (workspace / 'card.txt').write_text('before\n')
if args.external:
    from external import configure as configure_external
    configure_external(profile, workspace.resolve(), Path(env['XDG_STATE_HOME']) / 'rsiversi')

daemon = None
daemon_metadata = None
companion = args.binary.resolve().with_name('rsi')
daemon_log = (args.report / 'daemon.log').open('w')
with socket.socket() as sock:
    sock.bind(('127.0.0.1', 0))
    port = sock.getsockname()[1]
log = (args.report / 'webdriver.log').open('w')
process = None


_wd_conn = [None]


def call(method, path, body=None):
    payload = None if body is None else json.dumps(body)
    for attempt in range(2):
        conn = _wd_conn[0]
        if conn is None:
            conn = http.client.HTTPConnection('127.0.0.1', port, timeout=35)
            conn.connect()
            try:
                conn.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            except OSError:
                pass
            _wd_conn[0] = conn
        try:
            conn.request(method, path, payload, {'Content-Type': 'application/json', 'Connection': 'keep-alive'})
            response = conn.getresponse()
            raw = response.read(32 * 1024 * 1024)
            if response.will_close:
                conn.close()
                _wd_conn[0] = None
            result = json.loads(raw)
            if response.status >= 400:
                raise RuntimeError(result)
            return result.get('value')
        except (OSError, http.client.HTTPException):
            try:
                conn.close()
            except OSError:
                pass
            _wd_conn[0] = None
            if attempt == 1:
                raise


def until(read, timeout=30, interval=0.004):
    end = time.monotonic() + timeout
    while True:
        value = read()
        if value:
            return value
        if time.monotonic() >= end:
            raise TimeoutError('WebDriver condition deadline')
        time.sleep(interval)


session = None
phase = 'resident-host-startup'
try:
    artifacts = native_artifacts(args.binary, args.assets, args.foreign_bundle)
    (args.report / 'native-artifacts.json').write_text(json.dumps(artifacts, indent=2))
    with companion.open('rb') as executable:
        native_elf = executable.read(4) == b'\x7fELF'
    if native_elf:
        libraries = subprocess.check_output(['ldd', str(companion)], text=True)
        assert not re.search(r'lib(?:gtk|webkit|javascriptcore)', libraries, re.I), libraries
        (args.report / 'headless-libraries.txt').write_text(libraries)

    def start_daemon():
        return subprocess.Popen([str(companion), *homes, '--watch', 'host', 'serve'],
                                env=dict(env, **provider_credentials(secret)),
                                stdout=daemon_log, stderr=subprocess.STDOUT)

    def daemon_ready(previous_epoch=None):
        assert daemon.poll() is None, f'paired daemon exited during startup: {daemon.returncode}'
        owner = next(Path(env['XDG_STATE_HOME']).rglob('owner.json'), None)
        if not owner:
            return None
        try:
            value = json.loads(owner.read_text())
        except FileNotFoundError:
            return None
        if value.get('endpoint_id') and value.get('host_epoch') and value['host_epoch'] != previous_epoch:
            return value

    daemon = start_daemon()
    phase = 'webdriver-startup'
    process = subprocess.Popen(
        [str(args.driver.resolve()), '--host=127.0.0.1', f'--port={port}'],
        env={**env, 'WEBKIT_DISABLE_COMPOSITING_MODE': '1', 'WEBKIT_DISABLE_DMABUF_RENDERER': '1'},
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    phase = 'paired-daemon-startup'
    daemon_metadata = until(daemon_ready)
    if args.foreign_bundle:
        foreign = args.foreign_bundle.resolve()
        args.binary = foreign / 'rsi-desktop'
        desktop_arguments = homes + ['--assets', str((foreign / 'assets').resolve())]
    phase = 'webdriver-startup'
    def ready():
        if process.poll() is not None:
            raise RuntimeError(f'WebDriver exited during startup: {process.returncode}')
        try:
            return call('GET', '/status')
        except (OSError, http.client.HTTPException):
            return None
    until(ready)
    phase = 'webview-startup'
    def start_window():
        options = {'binary': str(args.binary.resolve()), 'args': desktop_arguments}
        result = call('POST', '/session', {
            'capabilities': {'alwaysMatch': {'pageLoadStrategy': 'normal', 'webkitgtk:browserOptions': options}},
        })
        key = result['sessionId']
        return key, f'/session/{key}', result['capabilities']

    session, root, capabilities = start_window()
    phase = 'product-scenario'

    def script(source, arguments=None):
        return call('POST', root + '/execute/sync', {'script': source, 'args': arguments or []})

    def async_script(source, arguments=None):
        return call('POST', root + '/execute/async', {'script': source, 'args': arguments or []})

    def request_document_close():
        # The window may exit before a promise continuation can reply to WebDriver.
        script("""
            const protocol = arguments[0];
            setTimeout(() => window.__RSI_DESKTOP_INVOKE__(
                JSON.stringify({protocol, operation: {kind: 'request_close'}})), 0);
        """, [BRIDGE_PROTOCOL])

    def wait_workbench():
        until(
            lambda: script("return (location.pathname === '/' || location.pathname.startsWith('/document/')) && location.hash === '' && (!document.getElementById('launcher-shell') || document.getElementById('launcher-shell').hidden) && Boolean(document.querySelector('#root')?.children.length)"),
            45,
        )

    def painted():
        async_script("""
            const done = arguments[0];
            requestAnimationFrame(() => requestAnimationFrame(() => done(true)));
        """)

    def desktop_view():
        return script('return {width:innerWidth,height:innerHeight,density:devicePixelRatio,locale:document.documentElement.lang,theme:document.documentElement.dataset.theme}')

    def resize_window(width, height):
        call('POST', root + '/window/rect', {'width': width, 'height': height})
        until(lambda: script("return innerWidth === arguments[0] && innerHeight === arguments[1]", [width, height]))
        painted()

    def screenshot(name):
        painted()
        (args.report / name).write_bytes(base64.b64decode(call('GET', root + '/screenshot'), validate=True))

    def element(selector, label=None):
        try:
            reference = until(lambda: script("""
                const [selector, label] = arguments;
                if (label === null) return document.querySelector(selector);
                return [...document.querySelectorAll(selector)].find(el =>
                    el.textContent === label && !el.disabled && el.getClientRects().length);
            """, [selector, label]))
        except TimeoutError as error:
            raise TimeoutError(f'Native workbench did not render {label or selector}') from error
        return root + '/element/' + reference['element-6066-11e4-a52e-4f735466cecf']

    def click(selector, label=None):
        call('POST', element(selector, label) + '/click', {})

    def enter(selector, text):
        call('POST', element(selector) + '/value', {'text': text})

    def chord(*keys):
        actions = [dict(type='keyDown', value=key) for key in keys]
        actions.extend(dict(type='keyUp', value=key) for key in reversed(keys))
        call('POST', root + '/actions', dict(actions=[dict(type='key', id='keyboard', actions=actions)]))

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
    if args.ibus_pinyin:
        phase = 'ibus-pinyin'
        from alignment import verify_pinyin
        click('textarea[name="prompt"]')
        verify_pinyin(script, until, screenshot, args.report)
        request_document_close()
        until(lambda: 'desktop: cleanup completed with status 0' in (args.report / 'webdriver.log').read_text(), 45)
        assert not requests
        raise SystemExit(0)
    if args.idle_memory or active_workspace:
        from process_memory import find_child, sample_family
        selected = until(lambda: script("""
            const composer = document.querySelector('textarea[name="prompt"]');
            const workspace = document.querySelector('[data-action="select-blank-workspace"]');
            return composer?.checkVisibility() && workspace?.value ? workspace.textContent.trim() : null;
        """))
        mode = 'active' if active_workspace else 'idle'
        if active_workspace:
            case = active_workspace.case
            active_workspace.prepare(Path(env['HOME']) / 'Documents/RSIversi/default-workspace')

            def send(text, button='[data-action="send-prompt"]'):
                enter('textarea[name="prompt"]', text)
                until(lambda: script("""return document.querySelector('textarea[name="prompt"]')?.value === arguments[0] &&
                    document.querySelector(arguments[1])?.matches(':enabled')""", [text, button]))
                click(button)

            def preview_file(selector):
                until(lambda: script("""const b = [...document.querySelectorAll(arguments[0])]
                    .find(el => el.textContent.trim() === arguments[1]); if (b) b.click(); return !!b;""",
                                      [selector, case['file']]))

            def shown(text):
                return script("return [...document.querySelectorAll('.rsi-entry-assistant')].some(e => e.textContent.includes(arguments[0]))", [text])

            def streaming():
                return script("return !!document.querySelector('[data-action=stop-turn]')?.checkVisibility()")

            send(case['seed'])
            until(lambda: shown(case['answer']) and not streaming())
            if args.cold_workflow:
                from cold_launch import durable_turn, stop_host, workflow_floor

                def cold_start(completed):
                    request_document_close()
                    until(lambda: (args.report / 'webdriver.log').read_text().count(
                        'desktop: cleanup completed with status 0') == completed, 45)
                    call('DELETE', root)
                    stop_host(companion, homes, env, daemon)
                    return time.perf_counter(), start_daemon()

                def open_seed():
                    wait_workbench()
                    click(f'.rsi-session-item[data-session-id="{saved}"]')
                    until(lambda: shown(case['answer']))

                saved = until(lambda: script(
                    "return document.querySelector('.rsi-session-item[aria-current=page]')?.dataset.sessionId"))
                phase = 'cold-launch'
                started, daemon = cold_start(1)
                daemon_metadata = until(lambda: daemon_ready(daemon_metadata['host_epoch']))
                session, root, capabilities = start_window()
                open_seed()
                click('[data-action="search-history"]')
                enter('search.rsi-history-search [role=searchbox]', case['seed'])
                click(f'search.rsi-history-search [data-session-id="{saved}"]')
                until(lambda: shown(case['answer']) and script("""
                    return document.querySelector('.rsi-session-item[aria-current=page]')?.dataset.sessionId === arguments[0]
                        && !document.querySelector('search.rsi-history-search [role=searchbox]:focus')""", [saved]))

            send(case['prompt'])
            until(lambda: shown(case['waiting']) and streaming())
            click('[data-action="open-inspector"]')
            click('#rsi-inspector .rsi-inspector-start [data-guide="files"]')
            preview_file('.rsi-file-preview button[value]')
            until(lambda: script("return document.querySelector('.rsi-file-preview .rsi-inline-preview pre')?.textContent") == case['contents'])
        if args.cold_workflow:
            assert streaming() and shown(case['waiting'])
            active_workspace.release.set()
            until(lambda: shown(case['released']) and not streaming())
            settled = time.perf_counter()
            sequence = until(lambda: durable_turn(async_script, daemon_metadata['host_epoch'], saved, case['prompt']))
            durable = time.perf_counter()
            view = desktop_view()
            screenshot('settled.png')
            phase = 'cold-reopen'
            _, daemon = cold_start(2)
            daemon_metadata = until(lambda: daemon_ready(daemon_metadata['host_epoch']))
            session, root, capabilities = start_window()
            open_seed()
            until(lambda: shown(case['waiting']) and shown(case['released']) and not streaming())
            assert script("return document.querySelector('.rsi-transcript').textContent.includes(arguments[0])", [case['prompt']])
            active_workspace.verify_turns()
            screenshot('reopened.png')
            request_document_close()
            until(lambda: (args.report / 'webdriver.log').read_text().count(
                'desktop: cleanup completed with status 0') == 3, 45)
            call('DELETE', root)
            session = None
            stop_host(companion, homes, env, daemon)
            daemon = None
            phase = 'cold-driver'
            driver_start = time.perf_counter()
            with workflow_floor(view) as (ticket, release):
                blank = call('POST', '/session', {'capabilities': {'alwaysMatch': {'pageLoadStrategy': 'normal'}}})
                session = blank['sessionId']
                root = f'/session/{session}'
                call('POST', root + '/window/rect', {'width': view['width'], 'height': view['height']})
                call('POST', root + '/url', {'url': ticket})
                wait_workbench()
                # MiniBrowser reserves part of the outer window for its toolbar.
                actual = desktop_view()
                if actual != view:
                    rect = call('GET', root + '/window/rect')
                    call('POST', root + '/window/rect', {
                        axis: rect[axis] + view[axis] - actual[axis] for axis in ('width', 'height')
                    })
                    until(lambda: desktop_view() == view)
                driver_view = desktop_view()
                click('#open')
                until(lambda: script("return document.querySelector('#answer').checkVisibility()"))
                click('#search')
                enter('#query', case['seed'])
                click('#result')
                until(lambda: script("""return document.querySelector('#open[aria-selected=true]') &&
                    document.querySelector('#answer').textContent === arguments[0]""", [case['answer']]))
                send(case['prompt'], '#send')
                until(lambda: script("""return document.querySelector('#reply').textContent === arguments[0] &&
                    document.querySelector('#stop').checkVisibility()""", [case['waiting']]))
                click('#inspect')
                click('#guide')
                preview_file('#file')
                until(lambda: script("return document.querySelector('#preview').textContent") == case['contents'])
                assert script("return document.querySelector('#stop').checkVisibility()")
                release()
                until(lambda: script("""return document.querySelector('#reply').textContent.includes(arguments[0]) &&
                    !document.querySelector('#stop').checkVisibility()""", [case['released']]))
                driver_settled = time.perf_counter()
                assert async_script("""const done = arguments[0];
                    fetch('/durable', {method:'POST'}).then(r => r.json()).then(r => done(r.ok), () => done(false));""")
                driver_durable = time.perf_counter()
                screenshot('driver.png')
                call('DELETE', root)
                session = None
            (args.report / 'workflow.json').write_text(json.dumps({
                'renderer': 'WebKitGTK', 'view': view, 'driver_view': driver_view,
                'times': {
                    'settled': (settled - started) * 1000,
                    'durable': (durable - started) * 1000,
                    'driver_settled': (driver_settled - driver_start) * 1000,
                    'driver': (driver_durable - driver_start) * 1000,
                },
                'durable': {'source': 'session/history', 'terminal_seq': sequence, 'reopened': True},
            }))
            raise SystemExit(0)
        desktop_pid = find_child(process.pid, str(args.binary.resolve()))
        painted()
        time.sleep(1.0 if active_workspace else 0.2)
        samples = sample_family([desktop_pid, daemon.pid], desktop_pid)
        view = desktop_view()
        screenshot(f'{mode}-desktop.png')
        if active_workspace:
            assert streaming() and shown(case['waiting'])
            assert script("return document.querySelectorAll('.rsi-session-item[data-session-id]').length") == 1
            active_workspace.release.set()
            until(lambda: shown(case['released']) and not streaming())
            active_workspace.verify_turns()
        (args.report / f'{mode}-family.json').write_text(json.dumps({
            'renderer': 'WebKitGTK', 'workspace': selected, 'view': view, 'memory_samples': samples,
            **({'active_workspace': case} if active_workspace else {}),
        }, indent=2))
        request_document_close()
        until(lambda: 'desktop: cleanup completed with status 0' in (args.report / 'webdriver.log').read_text(), 45)
        call('DELETE', root)
        session = None
        import hashlib, threading
        from http.server import ThreadingHTTPServer
        blank_fonts = {
            '/f300.woff2': (args.assets.resolve() / 'assets/montserrat-light.woff2').read_bytes(),
            '/f400.woff2': (args.assets.resolve() / 'assets/montserrat-regular.woff2').read_bytes(),
            '/f500.woff2': (args.assets.resolve() / 'assets/montserrat-medium.woff2').read_bytes(),
        }
        blank_css_bytes = (args.assets.resolve() / 'assets/workbench.css').read_bytes()
        blank_icons_bytes = (args.assets.resolve() / 'assets/icons.svg').read_bytes()
        blank_js = "\n".join([
            'const ws = new WebSocket(`ws://${location.host}/ws`);',
            'await new Promise(resolve => { ws.onopen = resolve; });',
            'ws.send("{}");',
            'const streamRes = await fetch("/ping");',
            'const reader = streamRes.body.getReader();',
            'const dec = new TextDecoder();',
            'while (true) { const {done, value} = await reader.read(); if (done) break; dec.decode(value, {stream: true}); }',
            'const svgText = await fetch("/icons.svg").then(r => r.text());',
            'new Intl.DateTimeFormat("en", {dateStyle: "medium", timeStyle: "short"}).format(0);',
            'new Intl.NumberFormat("en").format(1000);',
            'new Intl.Collator("en").compare("a", "b");',
            'try { localStorage.getItem("__blank"); } catch {}',
            'history.replaceState(null, "", "/");',
            'matchMedia("(prefers-color-scheme: dark)").matches;',
            'document.body.style.margin = "0";',
            'const rows = Array.from({length: 48}, (_, i) => `<article class="row" style="padding:8px;border-bottom:1px solid #eee"><strong style="font-weight:500">Item ${i}</strong><p style="font-weight:400;margin:4px 0">Line ${i}</p><small style="font-weight:300">Note ${i}</small><button type="button" class="act">Act ${i}</button></article>`).join("");',
            'const tree = Array.from({length: 64}, (_, i) => `<li><button type="button" class="tree-btn"><span>Node ${i}</span></button></li>`).join("");',
            'const codeText = Array.from({length: 120}, (_, i) => `const item_${i} = ${i} + "value";`).join("\\n");',
            'document.body.innerHTML = `<link rel="stylesheet" href="/workbench.css"><style>:root{color-scheme:light dark}'
            '@font-face{font-family:"BlankSans";src:url("/f300.woff2") format("woff2");font-weight:300}'
            '@font-face{font-family:"BlankSans";src:url("/f400.woff2") format("woff2");font-weight:400}'
            '@font-face{font-family:"BlankSans";src:url("/f500.woff2") format("woff2");font-weight:500}'
            '.row:has(> .act:focus-visible),.tree-btn:is(:hover,:focus-visible){background:light-dark(#f3f4f6,#2a2d34)}</style>'
            '<div hidden>${svgText}</div>'
            '<div style="display:grid;grid-template-columns:260px 1fr 360px;height:100dvh;font:400 14px BlankSans,system-ui">'
            '<aside style="overflow-y:auto;border-right:1px solid #ccc"><search><input type="search" aria-label="s"></search><nav><ul>${tree}</ul></nav></aside>'
            '<main style="overflow-y:auto;display:flex;flex-direction:column;gap:8px"><textarea aria-label="t"></textarea><button id="b" type="button">Blank</button><canvas width="128" height="128"></canvas><svg viewBox="0 0 16 16" width="16" height="16"><path d="M0 0h16v16H0z"/></svg>${rows}</main>'
            '<aside style="overflow-y:auto;border-left:1px solid #ccc"><details open><summary>d</summary><pre id="c">${codeText}</pre></details><ul>${tree}</ul></aside>'
            '<div popover="auto" id="p"><button type="button">item</button></div>'
            '<dialog id="dlg"><button type="button">ok</button></dialog></div>`;',
            'await document.fonts.ready;',
            'for (const el of document.querySelectorAll("aside, main")) { el.scrollTop = 120; el.scrollTop = 0; }',
            'const pop = document.getElementById("p"); pop.showPopover?.(); pop.hidePopover?.();',
            'const dlg = document.getElementById("dlg"); dlg.showModal?.(); dlg.close?.();',
            'if (window.CSS?.highlights && typeof Highlight === "function") {',
            '  const tn = document.getElementById("c").firstChild;',
            '  const len = tn.data.length;',
            '  for (let b = 0; b < 6; b++) {',
            '    const h = new Highlight();',
            '    for (let i = b * 8; i + 5 < len; i += 48) h.add(new StaticRange({startContainer: tn, startOffset: i, endContainer: tn, endOffset: i + 5}));',
            '    CSS.highlights.set("tok-" + b, h);',
            '  }',
            '}',
            'const ro = new ResizeObserver(() => {}); ro.observe(document.body); ro.disconnect();',
            'const io = new IntersectionObserver(() => {}); io.observe(document.body); io.disconnect();',
            'const mo = new MutationObserver(() => {}); mo.observe(document.body, {childList: true}); mo.disconnect();',
        ]).encode('utf-8')

        class BlankHandler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'
            def log_message(self, *_):
                pass
            def do_GET(self):
                if self.path == '/ws' and self.headers.get('Upgrade', '').lower() == 'websocket':
                    key = self.headers.get('Sec-WebSocket-Key', '')
                    accept = base64.b64encode(hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()
                    self.wfile.write(f'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n'.encode())
                    self.wfile.flush()
                    try:
                        self.rfile.read(2)
                    except OSError:
                        pass
                    return
                if self.path in blank_fonts:
                    font_bytes = blank_fonts[self.path]
                    self.send_response(200)
                    self.send_header('Content-Type', 'font/woff2')
                    self.send_header('Content-Length', str(len(font_bytes)))
                    self.end_headers()
                    self.wfile.write(font_bytes)
                    return
                if self.path == '/workbench.css':
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/css; charset=utf-8')
                    self.send_header('Content-Length', str(len(blank_css_bytes)))
                    self.end_headers()
                    self.wfile.write(blank_css_bytes)
                    return
                if self.path == '/icons.svg':
                    self.send_response(200)
                    self.send_header('Content-Type', 'image/svg+xml')
                    self.send_header('Content-Length', str(len(blank_icons_bytes)))
                    self.end_headers()
                    self.wfile.write(blank_icons_bytes)
                    return
                if self.path == '/m.js':
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/javascript; charset=utf-8')
                    self.send_header('Content-Length', str(len(blank_js)))
                    self.end_headers()
                    self.wfile.write(blank_js)
                    return
                if self.path == '/ping':
                    self.send_response(200)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', '2')
                    self.end_headers()
                    self.wfile.write(b'{}')
                    return
                html = b'<!doctype html><meta charset="utf-8"><script type="module" src="/m.js"></script>'
                self.send_response(200)
                self.send_header('Content-Type', 'text/html; charset=utf-8')
                self.send_header('Content-Length', str(len(html)))
                self.end_headers()
                self.wfile.write(html)

        blank_httpd = ThreadingHTTPServer(('127.0.0.1', 0), BlankHandler)
        blank_port = blank_httpd.server_address[1]
        blank_thread = threading.Thread(target=blank_httpd.serve_forever, daemon=True)
        blank_thread.start()
        blank_res = call('POST', '/session', {
            'capabilities': {'alwaysMatch': {'pageLoadStrategy': 'normal'}},
        })
        blank_root = f"/session/{blank_res['sessionId']}"
        try:
            call('POST', blank_root + '/window/rect', {'width': view['width'], 'height': view['height']})
            call('POST', blank_root + '/url', {'url': f'http://127.0.0.1:{blank_port}/'})
            until(lambda: call('POST', blank_root + '/execute/sync', {'script': 'return !!document.getElementById("b")', 'args': []}))
            for sel in ('textarea', 'input[type=search]'):
                ref = call('POST', blank_root + '/execute/sync', {'script': f'return document.querySelector("{sel}")', 'args': []})
                call('POST', blank_root + '/element/' + ref['element-6066-11e4-a52e-4f735466cecf'] + '/value', {'text': 'x'})
            call('POST', blank_root + '/execute/async', {
                'script': 'const done = arguments[0]; requestAnimationFrame(() => requestAnimationFrame(() => done(true)));',
                'args': [],
            })
            time.sleep(0.2)
            blank_pid = find_child(process.pid, 'MiniBrowser')
            blank_samples = sample_family([blank_pid], blank_pid)
            (args.report / 'blank-family.json').write_text(json.dumps({
                'renderer': 'WebKitGTK', 'view': view, 'memory_samples': blank_samples,
            }, indent=2))
        finally:
            call('DELETE', blank_root)
            blank_httpd.shutdown()
            blank_httpd.server_close()
        raise SystemExit(0)

    hello = async_script(
        """
        const [protocol, done] = arguments;
        window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol, operation: {kind: 'hello'}}))
          .then(v => done({ok: true, value: v}), e => done({ok: false, error: String(e)}));
        """,
        [BRIDGE_PROTOCOL],
    )
    assert hello.get('ok') is True, hello

    if args.native_browser:
        from PIL import ImageGrab
        phase = 'native-browser'
        until(lambda: script("return Boolean(document.querySelector('[data-action=select-blank-workspace]')?.value)"))
        click('textarea[name="prompt"]')
        chord('\ue009', 't')
        element('.rsi-browser-address')
        inspect_guest = Path(__file__).with_name('browser-guest.mjs').read_text().removeprefix('export ')
        result = async_script(inspect_guest + """
            const [options, done] = arguments;
            inspectBrowser(options).then(done, error => done({error:String(error)}));
        """, [{'protocol': BRIDGE_PROTOCOL, 'port': provider.server_port}])
        assert 'error' not in result, result
        until(lambda: script('return document.querySelector(".rsi-browser-content").ariaBusy === "false"'))
        painted()
        ImageGrab.grab(xdisplay=env['DISPLAY']).save(args.report / 'browser-guest.png')
        from contextlib import closing
        from native_window import XDisplay
        from native_pointer import drag
        x, y = script("""
            window.guestKeys = [];
            window.unexpectedKeys = [];
            addEventListener('keydown', e => window.unexpectedKeys.push(e.code),{capture:true});
            addEventListener('rsi-browser-shortcut', e => window.guestKeys.push(e.detail.binding));
            const rect = document.querySelector('.rsi-browser-viewport').getBoundingClientRect();
            return [screenX + rect.x + rect.width/2, screenY + outerHeight - innerHeight + rect.y + rect.height/2];
        """)
        with closing(XDisplay()) as keys:
            assert keys.focus(b'RSIversi')
            for _ in range(3):
                drag(x,y,0,0)
                painted()
            result['popupHints'] = until(lambda: script("return window.popupHints.length ? window.popupHints : null"), 5)
            assert result['popupHints'] == [f'http://127.0.0.1:{provider.server_port}/guest-page?case=popup'], result
            # The final UI chord transfers focus before WebKit can finish earlier keys.
            keys.chord('m')
            keys.chord('Control_L', 'comma')
            keys.chord('Control_L', 'l')
            keys.chord('Control_L', 'b')
            until(lambda: script("return window.guestKeys.length > 0"),5)
            painted()
            result['unexpectedKeys'] = script("return window.unexpectedKeys")
            result['settings'] = script("return Boolean(document.querySelector('dialog[open]'))")
        result['shortcuts'] = script("return window.guestKeys")
        assert not result['settings'] and not result['unexpectedKeys'],result
        assert result['shortcuts'] == ['Mod+KeyB'], result
        (args.report / 'browser-guest.json').write_text(json.dumps(result, indent=2))
        until(lambda: script("return !!document.querySelector('#rsi-navigation[hidden]')"))
        click('[data-action="close-inspector"]')
        click('textarea[name="prompt"]')
        chord('\ue009', 'b')
        until(lambda: script("return !!document.querySelector('#rsi-navigation:not([hidden])')"))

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

    phase = 'settings-shortcut'
    click('textarea[name="prompt"]')
    chord('\ue009', ',')
    element('[data-settings-tab="models"]')
    element('#rsi-theme-system:enabled')
    if args.presentation:
        initial = desktop_view()
        resize_window(390, 844)
        script("document.querySelector('#rsi-setting-fontSize').focus()")
        chord('\ue004')
        assert script("return document.activeElement.matches('.rsi-font-toggle')")
        chord('\ue007')
        chord('\ue004')
        painted()
        assert script('''
            const field = document.activeElement
            if (!field.matches('#rsi-setting-textFontFamily')) return false
            const rect = field.getBoundingClientRect()
            const panel = field.closest('[role="tabpanel"]').getBoundingClientRect()
            return rect.top >= panel.top && rect.bottom <= panel.bottom
        '''), 'Keyboard focus left part of the font editor outside Settings'
        chord('\ue008', '\ue004')
        chord('\ue007')
        resize_window(initial['width'], initial['height'])
        until(lambda: script('''
            const action = document.querySelector('[data-action="open-settings-file"]')
            if (!action?.getClientRects().length || action.ariaDisabled === 'true') return false
            action.focus()
            return action === document.activeElement && action.textContent.trim().length > 0
        '''))
        screenshot('settings-document.png')
    def font_sizes():
        return script("return ['--rsi-font-size','--rsi-code-font-size','--rsi-terminal-font-size'].map(key => getComputedStyle(document.documentElement).getPropertyValue(key).trim())")
    for keys, expected in [
        (('\ue009', '='), ['15px', '12px', '14px']),
        (('\ue009', '\ue008', '='), ['16px', '13px', '15px']),
        (('\ue009', '-'), ['15px', '12px', '14px']),
        (('\ue009', '-'), ['14px', '11px', '13px']),
    ]:
        chord(*keys)
        until(lambda: font_sizes() == expected)
    chord('\ue00c')
    phase = 'workspace-registration'
    click('textarea[name="prompt"]')
    chord('\ue009', 'o')
    click('.rsi-workspace-picker .rsi-dir-edit-zone:not([disabled])')
    element('.rsi-workspace-picker input[name="directory"]')
    script("const el = document.querySelector('.rsi-workspace-picker input[name=\"directory\"]'); el.value = ''; el.dispatchEvent(new Event('input', {bubbles: true}));")
    enter('.rsi-workspace-picker input[name="directory"]', str(workspace.resolve()))
    chord('\ue007')
    until(lambda: script("return !document.querySelector('.rsi-workspace-picker input[name=\"directory\"]')"))
    click('.rsi-workspace-picker .rsi-dir-footer-action.rsi-btn-primary:not([disabled])')
    until(lambda: script("return !document.querySelector('.rsi-workspace-picker')"))
    if args.chat_import:
        from chat_archive import archive
        phase = 'chat-import'
        if script("return !!document.querySelector('[data-action=footer-menu]')"):
            click('[data-action="footer-menu"]')
        click('[data-action="open-settings"]')
        field = '.rsi-chat-import input[type=file]'
        element(field)
        script("""
            const input = document.querySelector(arguments[0]);
            const bytes = Uint8Array.from(atob(arguments[1]), c => c.charCodeAt(0));
            const transfer = new DataTransfer();
            transfer.items.add(new File([bytes], 'export.zip', {type: 'application/zip'}));
            input.files = transfer.files;
            input.dispatchEvent(new Event('change', {bubbles:true}));
        """, [field, archive()])
        click('[data-action="import-chat"]:enabled')
        until(lambda: script("""
            return [...document.querySelectorAll('.rsi-session-item')].some(el =>
              el.textContent.includes('Desktop archive'))
        """))
        screenshot('chat-import.png')
        chord('\ue00c')
        assert not requests
    phase = 'session-creation'
    click('textarea[name="prompt"]')
    chord('\ue009', 'n')
    session_id = until(lambda: script("return document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId"))

    live_result = None
    submitted_text = None
    if args.language:
        phase = 'code-intelligence'
        from language import verify as verify_language
        verify_language(script, async_script, click, enter, chord, until, screenshot,
                        args.report, language_position, workspace)
        assert not requests
    else:
        phase = 'conversation'
        prompt_text = '桌面首次对话：请确认收到。'
        if secret:
            prompt_text = live_prompt(args.action_cards)
        elif args.queue:
            from queue_scenario import HOLD
            prompt_text = HOLD
        elif args.plan_review:
            phase = 'enter-plan-mode'
            from plan_review import enter_mode
            prompt_text = enter_mode(script, click, enter, until, requests)
        elif args.attention:
            from attention import PROMPT
            prompt_text = PROMPT
        elif args.typed_results:
            from typed_results import PROMPT
            prompt_text = PROMPT
        elif args.tasks:
            prompt_text = FILE
        elif args.workspace_review:
            prompt_text = 'REVIEW_PATCH'
        elif args.ptc:
            from ptc import PROMPT
            prompt_text = PROMPT
        elif args.external:
            prompt_text = 'start an external delegation'
        enter('textarea[name="prompt"]', prompt_text)
        if args.refresh_during_click:
            script("""
                const send = document.querySelector('[data-action="send-prompt"]');
                const label = send.firstChild;
                window.fixtureSend = { refreshed: false, sameTextNode: false, clicks: 0 };
                send.addEventListener('pointerdown', () => {
                  const input = document.querySelector('textarea[name="prompt"]');
                  input.value += ' ✓';
                  input.dispatchEvent(new Event('input', {bubbles: true}));
                  window.fixtureSend.refreshed = true;
                }, {once: true});
                send.addEventListener('click', event => {
                  if (event.isTrusted) window.fixtureSend.clicks++;
                  window.fixtureSend.sameTextNode = label !== null && send.firstChild === label;
                });
            """)
        click('[data-action="send-prompt"]')
        submitted_text = prompt_text + (' ✓' if args.refresh_during_click else '')
        if args.refresh_during_click:
            observed = script("return window.fixtureSend")
            assert observed == {'refreshed': True, 'sameTextNode': True, 'clicks': 1}, observed
            until(lambda: script("return document.querySelector('.rsi-entry-user .rsi-entry-body')?.textContent.endsWith(' ✓')"))
            (args.report / 'refresh-during-click.json').write_text(json.dumps(observed, indent=2))
        if secret:
            def live_complete():
                return script("""
                    const error = document.querySelector('.rsi-error-banner:not([hidden])');
                    if (error) throw Error(error.textContent);
                    return document.querySelector('[data-action="stop-turn"]')?.hidden &&
                      [...document.querySelectorAll('.rsi-entry-assistant')].some(row => row.textContent.includes(arguments[0]));
                """, [LIVE_MARKER])
            until(live_complete, 420)
            live_result = live_receipt(workspace, args.live_model, requests, provider)
        else:
            until(lambda: len(requests) >= 1, 45)
            if args.plan_review:
                phase = 'plan-review'
                from plan_review import verify as verify_plan
                verify_plan(script, click, enter, until, screenshot, args.report, requests, resize_window)
            elif args.attention:
                phase = 'attention'
                from attention import verify as verify_attention
                verify_attention(script, click, enter, until, screenshot, args.report, requests)
            elif args.typed_results:
                phase = 'typed-result-approval'
                from typed_results import approve, inspect as inspect_typed
                approve(script, click, until)
            elif args.ptc:
                phase = 'ptc'
                from ptc import inspect as inspect_ptc
                inspect_ptc(script, click, until, screenshot, args.report, 'first')
            elif args.tasks:
                phase = 'tasks'
                verify_tasks(script, click, enter, until, screenshot, workspace, args.report, task_provider)
                phase = 'manual-reminder'
                sent = len(requests)
                check_reminder(script, click, enter, until, screenshot, session_id)
                assert len(requests) == sent
            elif args.external:
                phase = 'external-delegation'
                from external import verify as verify_external
                until(lambda: len(requests) >= 2 and script("return document.querySelector('[data-action=stop-turn]')?.hidden"), 45)
                verify_external(script, async_script, click, until, screenshot, daemon_metadata['host_epoch'], workspace, args.report)
            elif not any((args.workspace_review, args.queue)):
                until(lambda: script("return document.querySelector('.rsi-entry-assistant')?.textContent.includes('Desktop conversation verified.')"), 45)

    geometry = script("return {overflow: document.documentElement.scrollWidth - innerWidth, origin: location.origin}")
    assert geometry['overflow'] <= 1, geometry

    def reopen_conversation():
        wait_workbench()
        assert script('return location.origin') == geometry['origin'], 'Desktop changed the storage Origin'
        def find_session():
            if script("return [...document.querySelectorAll('.rsi-session-item')].some(el => el.dataset.sessionId === arguments[0])", [session_id]):
                return True
            script("""
                for (const group of document.querySelectorAll('[data-action="toggle-workspace"][aria-expanded="false"]')) {
                  group.click();
                }
            """)
            return False
        until(find_session)
        click(f'.rsi-session-item[data-session-id="{session_id}"]')
        until(lambda: script("return document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId === arguments[0]", [session_id]))
        if submitted_text:
            until(lambda: script("return [...document.querySelectorAll('.rsi-entry-user .rsi-entry-body')].some(el => el.textContent.includes(arguments[0]))", [submitted_text]))
        if secret:
            until(live_complete)

    def reload_conversation():
        call('POST', root + '/refresh', {})
        reopen_conversation()

    if args.typed_results:
        phase = 'typed-recorded'
        inspect_typed(script, click, until, screenshot, args.report, requests, 'first')
        phase = 'typed-after-reload'
        reload_conversation()
        inspect_typed(script, click, until, screenshot, args.report, requests, 'reload')
    if args.profiles or args.automation_fixture:
        from document_api import caller_device
        device = caller_device(async_script, daemon_metadata['host_epoch'])
        assert device, 'Expected a managed Desktop Device'
    if args.automation_fixture:
        phase = 'automation-attempts'
        from automation import verify as verify_automation
        verify_automation(async_script, daemon_metadata['host_epoch'], device, args.automation_grant_probe, env, args.report)
    if args.profiles:
        phase = 'host-profile'
        import profiles
        profiles.verify(script, click, until, screenshot, editable_source, args.report, args.profile_probe, env, device)
    if args.queue:
        phase = 'queued-message'
        from queue_scenario import verify as verify_queue
        verify_queue(script, click, enter, chord, until, screenshot, args.report, requests, reload_conversation)
    screenshot('conversation.png')
    if args.presentation:
        phase = 'appearance'
        from presentation import verify as verify_presentation
        verify_presentation(script, click, enter, chord, until, screenshot, args.report, args.system_theme)
    if args.history:
        phase = 'history'
        from history import verify as verify_history
        verify_history(script, click, enter, chord, until, screenshot, args.report, session_id,
                       LIVE_MARKER if secret else '桌面首次对话')

    if args.ui_alignment:
        phase = 'ui-alignment'
        from alignment import verify as verify_alignment
        verify_alignment(script, click, enter, chord, until, screenshot, args.report, workspace, resize_window)
    if args.terminals:
        phase = 'terminals'
        from dock import verify as verify_terminals

        verify_terminals(script, click, enter, chord, until, screenshot, workspace, args.report, session_id,
                         resize_window if args.dock else None)
    if args.action_cards:
        from action_cards import check
        phase = 'create-page'
        check(script, click, until, screenshot)

    if args.export:
        phase = 'export'
        from session_export import verify as verify_export
        verify_export(script, click, until, args.report, submitted_text)
        assert script("return !document.querySelector('.rsi-error-banner:not([hidden])')"), 'Cancelling the first chooser left a visible error after saving'

    if args.workspace_review:
        phase = 'workspace-review'
        from workspace_review import verify as verify_workspace_review
        verify_workspace_review(script, click, until, screenshot, workspace, args.report)

    def switch_frame(element):
        call('POST', root + '/frame', {'id': element})

    previews = None
    if args.file_previews:
        from file_previews import verify as verify_previews
        phase = 'file-previews'
        previews = verify_previews(script, async_script, click, enter, chord, until, screenshot, switch_frame, workspace, args.report)

    sandbox_slice_result = None
    if args.sandbox_slice:
        phase = 'sandbox-slice'
        click('[data-action="open-plugins"]')
        click('[data-plugin-tab="workspace"]')
        until(lambda: script("return Boolean(document.querySelector('[data-action=\"approve-workspace-plugin-sandbox-probe\"]'))"), 20)
        click('[data-action="approve-workspace-plugin-sandbox-probe"]')
        until(lambda: script("return Boolean(document.querySelector('[data-action=\"disable-workspace-plugin-sandbox-probe\"]'))"), 20)
        click('[data-action="close-plugins"]')
        until(lambda: script("return Boolean(document.querySelector('iframe.rsi-sandbox-frame[data-sandbox-ready=\"true\"]'))"), 20)
        probe_raw = until(lambda: script("const v = document.querySelector('textarea[name=\"prompt\"]')?.value || ''; return v.startsWith('SANDBOX_PROBE:') ? v.slice('SANDBOX_PROBE:'.length) : ''"), 20)
        probe_report = json.loads(probe_raw)
        assert probe_report['refused'] and 'accepted' not in probe_report['raw'].values(), probe_report
        if not script("return Boolean(document.querySelector('#rsi-inspector:not([hidden])'))"):
            click('[data-action="open-inspector"]')
        if not script("return Boolean(document.querySelector('#rsi-inspector [data-dock-strip-tab=\"files\"]'))"):
            if not script("return Boolean(document.querySelector('#rsi-inspector .rsi-inspector-start:not([hidden])'))"):
                click('#rsi-inspector [data-dock-action="add-tab"]')
            click('#rsi-inspector .rsi-inspector-start [data-guide="files"]')
        else:
            click('#rsi-inspector [data-dock-strip-tab="files"]')
        from file_previews import preview
        with preview('preview-slice.txt', script, click, until, switch_frame):
            assert script("return document.querySelector('.rsi-file-viewer .rsi-inline-preview pre')?.textContent") == 'Lazy preview slice verified.\n'
        # Tamper .rsi/plugins/sandbox-probe/index.js on disk -> rescan must revoke approval & unmount iframe.
        (workspace / '.rsi' / 'plugins' / 'sandbox-probe' / 'index.js').write_text(
            'export async function render() { /* tampered */ }\n',
            encoding='utf-8',
        )
        click('[data-action="open-plugins"]')
        click('[data-plugin-tab="workspace"]')
        click('[data-action="rescan-workspace-plugins"]')
        until(lambda: script("return Boolean(document.querySelector('[data-action=\"approve-workspace-plugin-sandbox-probe\"]'))"), 20)
        click('[data-action="close-plugins"]')
        until(lambda: script("return document.querySelectorAll('iframe.rsi-sandbox-frame').length === 0"), 20)
        focus_connected = script("return Boolean(document.activeElement && document.activeElement.isConnected)")
        assert focus_connected is True
        from native_bridge import verify_linux_bridge
        native_bridge_result = verify_linux_bridge(
            script, async_script, click, enter, chord, until, workspace, args.report, BRIDGE_PROTOCOL
        )
        sandbox_slice_result = {
            'sandboxMountedAndPrefilled': True,
            'bridgeRefusedInSandbox': True,
            'probeReport': probe_report,
            'previewLazyMountedAndRefused': True,
            'tamperRevokedApprovalAndUnmounted': True,
            'focusConnectedAfterRevocation': focus_connected,
            'nativeBridge': native_bridge_result,
        }
        (args.report / 'sandbox-slice.json').write_text(json.dumps(sandbox_slice_result, indent=2))

    def fill_unsent():
        prompt = 'textarea[name="prompt"]'
        click(prompt)
        chord('\ue009', 'a')
        enter(prompt, 'UNSENT_DESKTOP_INPUT')
        assert script('return document.querySelector(arguments[0]).value', [prompt]) == 'UNSENT_DESKTOP_INPUT'

    if args.close_veto:
        phase = 'close-veto'
        fill_unsent()
        script(
            """
            const protocol = arguments[0];
            window.addEventListener('rsi-native-close', ev => {
              ev.stopImmediatePropagation();
              window.__RSI_DESKTOP_INVOKE__(JSON.stringify({
                protocol, operation: {kind: 'close', attempt: ev.detail, ready: false},
              })).then(() => { window.fixtureVeto = ev.detail; });
            }, {capture: true, once: true});
            return true;
            """,
            [BRIDGE_PROTOCOL],
        )
        from native_window import request_close as native_window_close
        native_window_close()
        attempt = until(lambda: script("return window.fixtureVeto"))
        time.sleep(31)
        assert script('return document.visibilityState') == 'visible'
        assert 'document drain timed out' not in (args.report / 'webdriver.log').read_text()
        assert script('return document.querySelector(\'textarea[name="prompt"]\').value') == 'UNSENT_DESKTOP_INPUT'
        chord('\ue009', 'a')
        chord('\ue003')
        (args.report / 'close-veto.json').write_text(
            json.dumps({'vetoed_attempt': attempt, 'visible_after_seconds': 31, 'input_preserved': True}, indent=2)
        )

    if args.reload:
        phase = 'document-reload'
        fill_unsent()
        reload_conversation()
        assert script('return document.querySelector(\'textarea[name="prompt"]\').value') == ''
        screenshot('reloaded.png')
        (args.report / 'reload.json').write_text(json.dumps({
            'sameOrigin': True, 'sameSession': True, 'savedText': submitted_text is not None,
            'draftCleared': True,
        }, indent=2))

    phase = 'desktop-close'
    if args.restart:
        chord('\ue009', '/')
        click('[data-shortcut="search-history"]')
        chord('\ue009', '\ue00a', 'y')
        until(lambda: script("return !!document.querySelector('[data-reset-shortcut=search-history]')"))
        enter('.rsi-shortcuts [role="searchbox"]', 'unmatched')
        chord('\ue00c')
        until(lambda: script("return !document.querySelector('.rsi-shortcuts')"))
    if args.peer_run:
        phase = 'headless-peer'
        active_workspace = ActiveWorkspace()
        peer = subprocess.Popen([str(companion), *homes, 'headless', active_workspace.case['prompt'],
                                 '--cwd', str(workspace.resolve())], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        until(lambda: active_workspace.turns or peer.poll() is not None, 25)
        if peer.poll() is not None:
            raise RuntimeError(f'Peer exited before Desktop shutdown with status {peer.returncode}: '
                               + peer.stderr.read(512).decode(errors='replace'))
        assert active_workspace.turns == [active_workspace.case['prompt']]
    if args.host_loss:
        phase = 'desktop-host-loss'
        unsent = 'UNSENT_BEFORE_HOST_LOSS'
        enter('textarea[name="prompt"]', unsent)
        assert script('return document.querySelector(\'textarea[name="prompt"]\').value') == unsent
        daemon.kill()
        assert daemon.wait(timeout=10) < 0
    elif args.window_close:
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
        request_document_close()

    initial_status = 1 if args.host_loss else 0
    until(lambda: f'desktop: cleanup completed with status {initial_status}' in (args.report / 'webdriver.log').read_text(), 45)

    if peer:
        assert peer.poll() is None
        assert daemon_ready() == daemon_metadata
        active_workspace.release.set()
        reply, _ = peer.communicate(timeout=30)
        assert peer.returncode == 0 and active_workspace.case['released'].encode() in reply
        assert active_workspace.turns == [active_workspace.case['prompt']]
        (args.report / 'peer-run.json').write_text(json.dumps({
            'desktopExit':initial_status, 'peerExit':peer.returncode, 'releasedAfterExit':True,
            'sameEpoch':daemon_ready() == daemon_metadata, 'requests':len(active_workspace.turns)
        }, indent=2))
    if args.restart:
        phase = 'desktop-restart'
        call('DELETE', root)
        if args.host_loss:
            history = (args.report / 'webdriver.log').read_text()
            assert 'desktop: Host listener connection closed' in history
            assert 'document drain timed out' not in history
            retired = daemon_metadata['host_epoch']
            daemon = start_daemon()
            daemon_metadata = until(lambda: daemon_ready(retired))
        session, root, capabilities = start_window()
        reopen_conversation()
        if args.host_loss:
            assert script("""return document.querySelector('textarea[name="prompt"]').value === '' &&
                !document.querySelector('.rsi-transcript').textContent.includes(arguments[0])""", [unsent])
        if args.chat_import:
            until(lambda: script("""
                return [...document.querySelectorAll('.rsi-session-item')].some(el =>
                  el.textContent.includes('Desktop archive'))
            """))
        screenshot('restarted.png')
        if args.profiles:
            phase = 'host-profile-after-restart'
            profiles.inspect(script, click, until, enabled=False)
            screenshot('profile-restarted.png')
            click('[data-action=close-plugins]')
        if args.tasks:
            phase = 'reminder-after-restart'
            check_reminder(script, click, enter, until, screenshot, session_id, reopened=True)
            assert len(requests) == sent
        if args.ptc:
            phase = 'ptc-after-restart'
            inspect_ptc(script, click, until, screenshot, args.report, 'restart')
        if args.typed_results:
            phase = 'typed-after-restart'
            inspect_typed(script, click, until, screenshot, args.report, requests, 'restart')
        if args.action_cards:
            phase = 'undo-page'
            check(script, click, until, screenshot, reopened=True)
        phase = 'restored-shortcut'
        chord('\ue009', '\ue00a', 'y')
        until(lambda: script("""
            const field = document.querySelector('.rsi-history-search [role="searchbox"]:focus');
            if (!field) return false;
            const box = field.getBoundingClientRect();
            return document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === field;
        """))
        screenshot('restored-shortcut.png')
        chord('\ue00c')
        request_document_close()
        (args.report / 'restart.json').write_text(json.dumps({'origin': geometry['origin'], 'retained_session': session_id, 'saved_text_checked': submitted_text is not None, 'search_shortcut': 'Mod+Alt+KeyY'}))
        successful_closes = 1 if args.host_loss else 2
        until(lambda: (args.report / 'webdriver.log').read_text().count('desktop: cleanup completed with status 0') == successful_closes, 45)
        if args.host_loss:
            (args.report / 'host-loss.json').write_text(json.dumps({
                'listenerEOF': True, 'cleanupStatus': 1, 'replacementStatus': 0, 'differentEpoch': True,
                'sameOrigin': True, 'sameSession': True, 'unsentAbsent': True,
            }, indent=2))

    if daemon:
        assert daemon.poll() is None, 'desktop shutdown stopped its borrowed daemon'
        assert daemon_ready() == daemon_metadata, 'desktop reconnect replaced the daemon generation'

    report = {
        'ok': True,
        'capabilities': capabilities,
        'requests': requests,
        'live': live_result,
        'action_cards': args.action_cards,
        'geometry': geometry,
        'cleanupBeforeMainThreadExit': True,
        'windowClose': args.window_close and not args.host_loss,
        'restart': args.restart,
        'borrowedDaemonPreserved': bool(daemon),
        'independentBuildAccepted': bool(args.foreign_bundle),
        'sandboxSlice': sandbox_slice_result,
        'filePreviews': previews,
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
    if active_workspace:
        active_workspace.release.set()
    if peer and peer.poll() is None:
        peer.kill()
        peer.wait(timeout=10)
    if args.tasks:
        task_provider.close()
    run_cleanup(
        [
            ('WebDriver session', close_session),
            ('WebDriver process', stop_webdriver),
            ('WebDriver log', log.close),
            *provider_cleanup(provider),
            ('daemon stop', stop_daemon),
            ('daemon wait', wait_daemon),
            ('daemon log', lambda: daemon_log.close() if daemon_log else None),
            ('runtime directory', runtime_directory.cleanup),
            ('product home', product_home.cleanup),
            ('evidence redaction', lambda: redact_evidence(args.report, secret, failure)),
        ],
        failure,
    )
