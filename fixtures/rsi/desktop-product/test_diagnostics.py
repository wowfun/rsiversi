import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch
import subprocess
import sys
from diagnostics import record_failure, redact_evidence, run_cleanup


def run_scripted_driver():
    """Both children are Python programs, including the Host stop invocation."""
    spawn = subprocess.Popen

    def launch(argv, **opts):
        if os.name == 'nt':
            opts['env']['SystemRoot'] = os.environ['SystemRoot']
        return spawn([sys.executable, *argv], **opts)

    with patch.object(subprocess, 'Popen', launch):
        runpy.run_path('verify.py', run_name='__main__')


class DiagnosticsTest(unittest.TestCase):
    def test_desktop_home_removes_deep_spill_files_beside_the_report(self):
        with patch.object(sys, 'path', [str(Path(__file__).resolve().parents[1]), *sys.path]):
            from product_home import create_product_home, disk_path

        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory).resolve() / 'report'
            report.mkdir()
            owner, home = create_product_home(report.parent)
            self.assertEqual(home.parent, report.parent)
            self.assertFalse(str(home).startswith("\\\\?\\"))
            spill = disk_path(home) / 'cache' / 'rsiversi' / 'spill' / ('a' * 64) / ('b' * 64)
            spill.mkdir(parents=True)
            (spill / ('c' * 120)).write_bytes(b'reply')
            run_cleanup([('product home', owner.cleanup)])
            self.assertFalse(home.exists())
            self.assertTrue(report.is_dir())

    def test_cleanup_runs_every_phase_and_preserves_a_primary_failure(self):
        for primary in [None, RuntimeError('primary product failure')]:
            calls = []
            def action(name, fail):
                calls.append(name)
                if fail:
                    raise RuntimeError(name + ' failed')
            steps = [(name, lambda name=name, fail=fail: action(name, fail))
                     for name, fail in [('stop', True), ('wait', True), ('close log', False), ('remove runtime', False)]]
            if primary:
                run_cleanup(steps, primary)
                self.assertEqual(str(primary), 'primary product failure')
                self.assertEqual(len(primary.__notes__), 2)
            else:
                with self.assertRaises(ExceptionGroup) as caught:
                    run_cleanup(steps)
                self.assertEqual(len(caught.exception.exceptions), 2)
            self.assertEqual(calls, ['stop', 'wait', 'close log', 'remove runtime'])

    def test_json_escaped_credentials_are_redacted_before_and_after_serialization(self):
        secret = 'key"\\\t雪'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for ascii_only in (True, False):
                path = root / 'escaped.json'
                path.write_text(json.dumps({'nested': [secret]}, ensure_ascii=ascii_only))
                with self.assertRaisesRegex(RuntimeError, 'credential'):
                    redact_evidence(root, secret)
                self.assertEqual(json.loads(path.read_text()), {'nested': ['[REDACTED]']})
            with contextlib.redirect_stderr(io.StringIO()):
                record_failure(root, 'failure', RuntimeError(secret + ' ' + json.dumps(secret)), None, None, secret)
            self.assertEqual(json.loads((root / 'failure.json').read_text())['error'], '[REDACTED] "[REDACTED]"')

    @unittest.skipUnless(os.name == 'nt', 'Windows directory junction')
    def test_redaction_prunes_junctions_and_scrubs_nested_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            outside = root / 'outside'
            outside.mkdir()
            evidence = root / 'evidence'
            nested = evidence / 'nested'
            nested.mkdir(parents=True)
            for folder in (outside, nested):
                (folder / 'record.log').write_text('secret')
            junction = evidence / 'other'
            subprocess.run(['cmd.exe', '/d', '/c', 'mklink', '/J', str(junction), str(outside)],
                           check=True, stdout=subprocess.DEVNULL)
            with self.assertRaisesRegex(RuntimeError, 'junction'):
                redact_evidence(evidence, 'secret')
            self.assertEqual((outside / 'record.log').read_text(), 'secret')
            self.assertEqual((nested / 'record.log').read_text(), '[REDACTED]')

    def test_redaction_never_follows_a_symlink_outside_its_evidence_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            outside = root / 'outside.txt'
            outside.write_text('secret')
            evidence = root / 'evidence'
            evidence.mkdir()
            (evidence / 'linked.log').symlink_to(outside)
            (evidence / 'regular.log').write_text('secret')
            with self.assertRaisesRegex(RuntimeError, 'symlink'):
                redact_evidence(evidence, 'secret')
            self.assertEqual(outside.read_text(), 'secret')
            self.assertEqual((evidence / 'regular.log').read_text(), '[REDACTED]')
    def test_sweep_rejects_shared_logs_and_still_redacts_private_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            evidence = root / 'evidence'
            evidence.mkdir()
            outside = root / 'outside.log'
            outside.write_text('secret')
            (evidence / 'linked.log').hardlink_to(outside)
            private = evidence / 'regular.log'
            private.write_text('secret')
            with self.assertRaisesRegex(RuntimeError, 'hard link'):
                redact_evidence(evidence, 'secret')
            self.assertEqual(outside.read_text(), 'secret')
            self.assertEqual(private.read_text(), '[REDACTED]')

    def test_failure_leaves_existing_report_and_shared_log_private(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            evidence = root / 'evidence'
            evidence.mkdir()
            outside = root / 'outside'
            outside.write_text('unrelated')
            for name in ('failure.json', 'daemon.log'):
                (evidence / name).hardlink_to(outside)
            (evidence / 'webdriver.log').write_text('driver detail')
            error = RuntimeError('primary failure')
            output = io.StringIO()
            with contextlib.redirect_stderr(output):
                record_failure(evidence, 'startup', error, None, None)
            self.assertEqual(outside.read_text(), 'unrelated')
            self.assertNotIn('unrelated', output.getvalue())
            self.assertNotIn('daemon.log', output.getvalue())
            self.assertIn('driver detail', output.getvalue())
            self.assertIn('failure.json', error.__notes__[0])

    def test_successful_run_still_fails_after_redacting_every_text_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ('one.log', 'two.json', 'three.html'):
                (root / name).write_text('test-secret')
            with self.assertRaisesRegex(RuntimeError, 'credential'):
                redact_evidence(root, 'test-secret')
            self.assertTrue(all(path.read_text() == '[REDACTED]' for path in root.iterdir()))

    def test_early_exit_records_phase_code_and_bounded_redacted_tail(self):
        class Exited:
            @staticmethod
            def poll():
                return 7

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'daemon.log').write_text('omitted-prefix' + 'x' * 70000 + 'secret-value\n')
            output = io.StringIO()
            with contextlib.redirect_stderr(output):
                record_failure(root, 'paired-daemon-startup', RuntimeError('secret-value'), Exited(), None, 'secret-value')
            failure = json.loads((root / 'failure.json').read_text())
            self.assertEqual(failure['daemonExitCode'], 7)
            self.assertEqual(failure['phase'], 'paired-daemon-startup')
            self.assertIsNone(failure['webdriverExitCode'])
            self.assertNotIn('secret-value', output.getvalue())
            self.assertNotIn('omitted-prefix', output.getvalue())
            self.assertIn('[REDACTED]', output.getvalue())
            self.assertLess(len(output.getvalue()), 66000)

    def test_spawn_failure_needs_no_process_or_log(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with contextlib.redirect_stderr(io.StringIO()):
                record_failure(root, 'webdriver-startup', FileNotFoundError('driver'), None, None)
            failure = json.loads((root / 'failure.json').read_text())
            self.assertIsNone(failure['daemonExitCode'])
            self.assertEqual(failure['error'], 'driver')

    def test_live_redaction_preserves_the_original_product_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = root / 'driver'
            driver.write_text('''import os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_GET(self):
        self.send_response(200); self.end_headers()
        self.wfile.write(b'{"value":{"ready":true}}')
    def do_POST(self):
        self.send_response(500); self.end_headers()
        self.wfile.write(b'{"value":{"message":"fixture primary failure"}}')
assert 'DEEPSEEK_API_KEY' not in os.environ
print('isolated-redaction-test-secret', flush=True)
port = int(next(arg.split('=')[1] for arg in sys.argv if arg.startswith('--port=')))
HTTPServer(('127.0.0.1', port), Handler).serve_forever()
''')
            companion = root / 'rsi'
            companion.write_text('''import json, os, signal, sys, time
from pathlib import Path
state=Path(sys.argv[sys.argv.index('--state-home')+1])
owner=state/'owner.json'
if sys.argv[-1]=='stop':
    os.kill(json.loads(owner.read_text())['pid'],signal.SIGTERM)
    sys.exit(0)
assert os.environ['DEEPSEEK_API_KEY'] == 'isolated-redaction-test-secret'
state.mkdir(parents=True,exist_ok=True)
owner.write_text(json.dumps({'pid':os.getpid(),'endpoint_id':'fixture','host_epoch':'fixture'}))
while True: time.sleep(1)
''')
            (root / 'unused-binary').write_bytes(b'fixture Desktop')
            (root / 'document').mkdir()
            (root / 'document' / 'index.html').write_text('<title>fixture</title>')
            env_file = root / 'env'
            env_file.write_text('DEEPSEEK_API_KEY=isolated-redaction-test-secret\n')
            report = root / 'report'
            def run(directory):
                result = subprocess.run([
                    sys.executable, '-c', 'from test_diagnostics import run_scripted_driver; run_scripted_driver()',
                    '--binary', str(root / 'unused-binary'), '--assets', str(root),
                    '--driver', str(driver), '--report', str(directory),
                    '--live-env-file', str(env_file), '--live-model', 'unused-model',
                ], cwd=Path(__file__).parent, capture_output=True, text=True, timeout=10, env={
                    **os.environ,
                    "DEEPSEEK_CONTEXT_WINDOW_TOKENS": "32000",
                    "DEEPSEEK_DEFAULT_OUTPUT_RESERVE_TOKENS": "4096",
                    "DEEPSEEK_MAX_OUTPUT_RESERVE_TOKENS": "8192",
                })
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue((directory / 'failure.json').is_file(), result.stderr)
                self.assertEqual([], list(root.glob('rsi-home-*')))
                self.assertFalse((directory / 'xdg_state_home').exists())
                return result, json.loads((directory / 'failure.json').read_text())

            result, failure = run(report)
            self.assertIn('fixture primary failure', failure['error'])
            # The child wrote directly through the still-open parent's log descriptor.
            self.assertIn('[REDACTED]', result.stderr)
            self.assertNotIn('isolated-redaction-test-secret', result.stderr)
            self.assertNotIn('isolated-redaction-test-secret', (report / 'webdriver.log').read_text())
            exception_lines = [line for line in result.stderr.splitlines() if line.startswith('RuntimeError:')]
            self.assertIn('fixture primary failure', exception_lines[-1])

            driver.write_text('raise SystemExit(7)')
            _, failure = run(root / 'early-exit')
            self.assertEqual(failure['phase'], 'webdriver-startup')
            self.assertEqual(failure['webdriverExitCode'], 7)
            self.assertIn('WebDriver exited during startup', failure['error'])


if __name__ == '__main__':
    unittest.main()
