"""Native Windows Tauri/WebView2 product workbench, bridge, iframe refusal, and restart evidence."""
import argparse
from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

from browser_guest import serve_guest
from active_memory import ActiveWorkspace
from artifacts import native_artifacts
from provider_input import LIVE_MARKER, configure_provider, live_prompt, live_receipt, provider_cleanup, provider_credentials
from diagnostics import record_failure, redact_evidence, run_cleanup
from native_bridge import prepare_sandbox, seed_windows_clipboard_image

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from live import live_limits, read_deepseek_key
from product_home import create_product_home

BRIDGE_CONTRACT = Path(__file__).resolve().parents[3] / 'crates/rsi/desktop-bridge/wire-contract.json'
CDP_DRIVER = Path(__file__).resolve().parent / 'windows-cdp-driver.mjs'


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def until(read, timeout=45, interval=0.05):
    end = time.monotonic() + timeout
    while True:
        value = read()
        if value:
            return value
        if time.monotonic() >= end:
            raise TimeoutError('Windows WebView2 verification deadline exceeded')
        time.sleep(interval)


def create_windows_home(parent, env):
    owner, root = create_product_home(parent)
    config = root / 'config' / 'rsiversi'
    script = Path(__file__).resolve().parents[1] / 'windows-product-home.ps1'
    subprocess.run(
        ['powershell.exe', '-NoProfile', '-NonInteractive', '-Command', script.read_text(encoding='utf-8')],
        env=dict(env, RSI_FIXTURE_ROOT=str(root), RSI_FIXTURE_DIRECTORY=str(config)),
        check=True,
    )
    return owner, root, config


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--assets', type=Path, required=True)
    parser.add_argument('--report', type=Path, required=True)
    parser.add_argument('--live-env-file', type=Path)
    parser.add_argument('--live-model')
    parser.add_argument('--restart', action='store_true')
    parser.add_argument('--action-cards', action='store_true')
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--typed-results', action='store_true')
    scenario.add_argument('--attention', action='store_true')
    scenario.add_argument('--ptc', action='store_true')
    scenario.add_argument('--tasks', action='store_true')
    scenario.add_argument('--ime', action='store_true')
    scenario.add_argument('--chat-import', action='store_true')
    scenario.add_argument('--idle-memory', action='store_true')
    scenario.add_argument('--active-memory', action='store_true')
    scenario.add_argument('--cold-workflow', action='store_true')
    parser.add_argument('--native-browser', action='store_true')
    parser.add_argument('--sandbox-slice', action='store_true')
    parser.add_argument('--export', action='store_true')
    parser.add_argument('--clipboard', action='store_true',
                        help='Replace the system clipboard with a test image on an isolated Windows session')
    args = parser.parse_args()

    if args.live_env_file and args.native_browser:
        parser.error('--native-browser needs the scripted provider')
    if bool(args.live_env_file) != bool(args.live_model):
        parser.error('live mode requires both --live-env-file and --live-model')

    if args.chat_import:
        from chat_archive import archive
    if args.live_env_file and (args.typed_results or args.attention or args.ptc or args.tasks or args.ime or args.active_memory or args.cold_workflow):
        parser.error('live mode cannot run a scripted scenario')
    if args.typed_results:
        import typed_results
    elif args.attention:
        import attention
    elif args.ptc:
        import ptc
    elif args.tasks:
        import tasks
        task_provider = tasks.ProviderControl()

    secret = read_deepseek_key(args.live_env_file) if args.live_env_file else None
    limits = live_limits() if args.live_env_file else None
    args.report.mkdir(parents=True, exist_ok=False)
    requests = []
    active_workspace = ActiveWorkspace() if args.active_memory or args.cold_workflow else None

    class Provider(BaseHTTPRequestHandler):
        do_GET = serve_guest

        def log_message(self, *_):
            pass

        def do_POST(self):
            if args.tasks and self.path.startswith('/fixture/release/'):
                task_provider.gates[self.path.rsplit('/', 1)[1]].set()
                self.send_response(204)
                self.end_headers()
                return
            if active_workspace and self.path == '/fixture/release':
                active_workspace.release.set()
                self.send_response(204)
                self.end_headers()
                return
            size = int(self.headers.get('Content-Length', '0'))
            body = json.loads(self.rfile.read(size))
            requests.append({'model': body.get('model'), 'messages': len(body.get('messages', []))})
            if active_workspace:
                active_workspace.respond(self, body)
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
            done = {'choices': [{'delta': {}, 'finish_reason': 'stop'}], 'usage': {'prompt_tokens': 20, 'completion_tokens': 12}}
            proposal = None
            if args.typed_results:
                proposal = typed_results.provider_reply(body, requests[-1])
            elif args.attention:
                proposal = attention.provider_reply(body, requests[-1])
            elif args.ptc:
                proposal = ptc.provider_reply(body)
            if proposal:
                delta['choices'][0]['delta'] = {'role': 'assistant', **proposal}
                done['choices'][0]['finish_reason'] = 'tool_calls'
            self.wfile.write(('data: ' + json.dumps(delta) + '\n\ndata: ' + json.dumps(done) + '\n\ndata: [DONE]\n\n').encode())

    env = {key: value for key, value in os.environ.items() if key.upper() in {
        'PATH', 'PATHEXT', 'SYSTEMROOT', 'SYSTEMDRIVE', 'WINDIR', 'COMSPEC', 'LANG',
        'PROGRAMFILES', 'PROGRAMFILES(X86)',
    }}
    env['TAURI_WEBVIEW_AUTOMATION'] = 'true'

    product_home, root, config = create_windows_home(args.report.parent, env)
    dirs = {'workspace': (args.report / 'workspace').resolve()}
    for name in ('data', 'state', 'cache', 'tmp'):
        dirs[name] = root / name
    for directory in dirs.values():
        directory.mkdir()

    home = root / 'home'
    documents = home / 'Documents'
    documents.mkdir(parents=True)
    env.update(HOME=str(home), RSI_PERSONAL_HOME=str(home), TMP=str(dirs['tmp']), TEMP=str(dirs['tmp']))
    for name, folder in [('APPDATA', 'Roaming'), ('LOCALAPPDATA', 'Local')]:
        path = home / 'AppData' / folder
        path.mkdir(parents=True)
        env[name] = str(path)
    host_env = dict(env, USERPROFILE=str(home), **provider_credentials(secret))
    if active_workspace:
        workspace = documents / 'RSIversi' / 'default-workspace'
        workspace.mkdir(parents=True)
        active_workspace.prepare(workspace)
    if args.tasks:
        (dirs['workspace'] / 'card.txt').write_bytes(b'before\n')

    profile, provider = configure_provider(config, args, limits, Provider)
    if args.ptc:
        ptc.configure(config, profile)
    protocol = json.loads(BRIDGE_CONTRACT.read_text(encoding='utf-8'))
    if args.sandbox_slice:
        prepare_sandbox(dirs['workspace'], protocol)

    homes = [
        '--data-home', str((dirs['data'] / 'rsiversi').resolve()),
        '--tmp-home', str(dirs['tmp'].resolve()),
        '--config-home', str(config.resolve()),
        '--state-home', str((dirs['state'] / 'rsiversi').resolve()),
        '--cache-home', str((dirs['cache'] / 'rsiversi').resolve()),
    ]
    desktop_args = homes + ['--assets', str(args.assets.resolve())]
    companion = args.binary.resolve().with_name('rsi.exe' if args.binary.suffix.lower() == '.exe' else 'rsi')
    daemon_log = (args.report / 'daemon.log').open('w', encoding='utf-8')
    desktop_log = (args.report / 'desktop.log').open('w', encoding='utf-8')
    daemon = None
    desktop_proc = None
    phase = 'startup'

    try:
        artifacts = native_artifacts(args.binary, args.assets)
        (args.report / 'native-artifacts.json').write_text(json.dumps(artifacts, indent=2), encoding='utf-8')
        executable = args.binary.resolve()
        measured = args.cold_workflow or args.idle_memory or args.active_memory
        if measured:
            from cold_launch import handoff_frontend, managed_desktop, stop_host, workflow_floor

            executable, lease = managed_desktop(executable, companion, homes, host_env, root)
            desktop_args.extend(lease)

        def start_daemon():
            return subprocess.Popen([str(companion), *homes, '--watch', 'host', 'serve'],
                                    env=host_env,
                                    stdout=daemon_log, stderr=subprocess.STDOUT)

        daemon = start_daemon()

        def daemon_ready():
            assert daemon.poll() is None, f'paired daemon exited during startup: {daemon.returncode}'
            files = list((dirs['state'] / 'rsiversi').rglob('owner.json'))
            if not files:
                return None
            try:
                value = json.loads(files[0].read_text(encoding='utf-8'))
            except (OSError, json.JSONDecodeError):
                return None
            return value if value.get('endpoint_id') and value.get('host_epoch') else None

        daemon_metadata = until(daemon_ready)

        def run_desktop_session(mode, session_id='', expected_origin='', *, started=None, ticket=None):
            nonlocal desktop_proc
            cdp_port = free_port()
            child_env = dict(env)
            child_env['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = f'--remote-debugging-port={cdp_port} --remote-allow-origins=*'
            command = [str(executable), *desktop_args]
            if ticket:
                command.append('--frontend')
            desktop_proc = subprocess.Popen(command, env=child_env, stdout=desktop_log, stderr=subprocess.STDOUT,
                                            stdin=subprocess.PIPE if measured else None)
            if ticket:
                handoff_frontend(desktop_proc.stdin, ticket, protocol)
            prompt_text = live_prompt(args.action_cards) if secret else 'Windows桌面首次对话：请确认收到。'
            if args.typed_results:
                prompt_text = typed_results.PROMPT
            elif args.attention:
                prompt_text = attention.PROMPT
            elif args.ptc:
                prompt_text = ptc.PROMPT
            expected_reply = LIVE_MARKER if secret else 'Desktop conversation verified.'
            if args.tasks:
                prompt_text = tasks.FILE
                expected_reply = 'Native task stream released.'
            picked_dir = (dirs['workspace'] / 'picked-dir').resolve()
            if mode == 'first' and args.sandbox_slice:
                picked_dir.mkdir()
            if mode == 'first' and args.clipboard:
                seed_windows_clipboard_image()
            spec = {
                'mode': mode,
                'started': started,
                'browserPid': desktop_proc.pid,
                'python': sys.executable,
                'hostPid': daemon.pid if daemon else None,
                'nativeBrowser': provider.server_port if args.native_browser and mode == 'first' else None,
                'export': args.export and mode == 'first',
                'clipboard': args.clipboard and mode == 'first',
                **({'activeCase': active_workspace.case, 'releaseUrl': f'http://127.0.0.1:{provider.server_port}/fixture/release'}
                   if active_workspace else {}),
                'cdp': f'http://127.0.0.1:{cdp_port}',
                'report': str(args.report.resolve()),
                'home': str(home),
                'workspace': str(dirs['workspace']),
                'pickedDir': str(picked_dir),
                'protocol': protocol,
                'prompt': prompt_text,
                'expected': expected_reply,
                'actionCards': args.action_cards,
                'chatImport': archive() if args.chat_import else None,
                'typedResults': args.typed_results,
                'ime': args.ime,
                'ptc': args.ptc,
                'tasks': dict(goal=tasks.GOAL, release=f'http://127.0.0.1:{provider.server_port}/fixture/release/') if args.tasks else None,
                'attention': dict(command=attention.COMMAND, shell=attention.SHELL,
                                  prompt=attention.APPROVAL, question=attention.QUESTION) if args.attention else None,
                'restart': args.restart,
                'live': bool(secret),
                'sandboxSlice': bool(args.sandbox_slice and mode == 'first'),
                'session': session_id,
                'origin': expected_origin,
            }
            if ticket:
                spec['releaseUrl'] = ticket.split('#')[0] + 'release'
            out = subprocess.check_output(
                ['node', str(CDP_DRIVER)], input=json.dumps(spec), env=env, text=True, encoding='utf-8',
                timeout=420 if secret else 120,
            )
            desktop_proc.wait(timeout=30)
            if desktop_proc.stdin:
                desktop_proc.stdin.close()
            assert desktop_proc.returncode == 0, f'rsi-desktop exited with {desktop_proc.returncode}'
            desktop_proc = None
            if mode == 'first' and args.export:
                from session_export import check_saved
                check_saved(args.report, prompt_text)
            result = json.loads(out.strip().splitlines()[-1])
            if args.typed_results:
                for inspection in (['first', 'reload'] if mode == 'first' else ['restart']):
                    typed_results.check(result['typed'][inspection], args.report, requests, inspection)
            if args.tasks and mode == 'first':
                task_provider.check(dirs['workspace'], args.report, result.pop('tasks'))
            if args.ptc:
                ptc.check(result.pop('ptc'), args.report, 'first' if mode == 'first' else 'restart')
            if args.attention:
                attention.check(args.report, requests)
            return result

        phase = 'first-session'
        if args.cold_workflow:
            seed = run_desktop_session('cold-seed')
            for phase in ('cold-measure', 'cold-reopen'):
                stop_host(companion, homes, env, daemon)
                # WebView2's CDP driver reports against the same system clock.
                started = time.time_ns() / 1_000_000
                daemon = start_daemon()
                previous = daemon_metadata['host_epoch']
                daemon_metadata = until(daemon_ready)
                assert daemon_metadata['host_epoch'] != previous
                result = run_desktop_session(phase, seed['sessionId'], started=started)
                if phase == 'cold-measure':
                    receipt = result
            active_workspace.verify_turns()
            receipt['durable']['reopened'] = result['reopened']
            stop_host(companion, homes, host_env, daemon)
            daemon = None
            phase = 'cold-driver'
            started = time.time_ns() / 1_000_000
            with workflow_floor(receipt['view']) as (ticket, _):
                driver = run_desktop_session(phase, started=started, ticket=ticket)
            receipt['times'].update(driver['times'])
            receipt['driver_view'] = driver['view']
            (args.report / 'workflow.json').write_text(json.dumps(receipt), encoding='utf-8')
            return
        if args.idle_memory or active_workspace:
            mode = 'active' if active_workspace else 'idle'
            first = run_desktop_session(mode)
            if active_workspace:
                active_workspace.verify_turns()
            (args.report / f'{mode}-family.json').write_text(json.dumps(first, indent=2))
            stop_host(companion, homes, host_env, daemon)
            daemon = None
            phase = 'memory-driver'
            with workflow_floor(first['view']) as (ticket, _):
                blank = run_desktop_session(phase, ticket=ticket)
            assert blank['view'] == first['view'], 'WebView2 memory floor has a different content viewport'
            (args.report / 'blank-family.json').write_text(json.dumps(blank, indent=2))
            return
        first = run_desktop_session('first')
        reopened = None
        if args.restart:
            phase = 'restart-reopen'
            reopened = run_desktop_session('reopen', first['sessionId'], first['origin'])

        assert daemon.poll() is None, 'desktop shutdown stopped its borrowed daemon'
        assert daemon_ready() == daemon_metadata, 'desktop reconnect replaced daemon generation'
        report = {
            'ok': True,
            'platform': 'windows-webview2',
            'artifacts': artifacts,
            'daemonIdentity': daemon_metadata,
            'first': first,
            'reopened': reopened,
            'requests': requests,
            'live': bool(secret),
            'live_result': live_receipt(dirs['workspace'], args.live_model, requests, provider) if secret else None,
            'action_cards': args.action_cards,
            'borrowedDaemonPreserved': True,
        }
        (args.report / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
        print(json.dumps(report, ensure_ascii=False))
    except Exception as error:
        record_failure(args.report, phase, error, daemon, desktop_proc, secret)
        raise
    finally:
        failure = sys.exception()

        def stop_desktop():
            if desktop_proc and desktop_proc.poll() is None:
                desktop_proc.terminate()
                try:
                    desktop_proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    desktop_proc.kill()
                    desktop_proc.wait(timeout=10)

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

        if active_workspace:
            active_workspace.release.set()
        if args.tasks:
            task_provider.close()
        run_cleanup(
            [
                ('desktop stop', stop_desktop),
                ('desktop log', desktop_log.close),
                *provider_cleanup(provider),
                ('daemon stop', stop_daemon),
                ('daemon wait', wait_daemon),
                ('daemon log', daemon_log.close),
                ('product home', product_home.cleanup),
                ('evidence redaction', lambda: redact_evidence(args.report, secret, failure)),
            ],
            failure,
        )


if __name__ == '__main__':
    main()
