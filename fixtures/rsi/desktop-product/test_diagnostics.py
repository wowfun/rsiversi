import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch
import subprocess
import sys
from diagnostics import record_failure, redact_evidence, run_cleanup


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

    @unittest.skipUnless(os.name == 'nt', 'Windows directory ACLs')
    def test_settings_parent_is_protected_and_tools_inherit_the_user_grant(self):
        with patch.object(sys, 'path', sys.path.copy()):
            from verify_windows import create_windows_home

        owner, root, config = create_windows_home(tempfile.gettempdir(), os.environ)
        with owner:
            workspace = root / 'home' / 'Documents' / 'workspace'
            workspace.mkdir(parents=True)
            subprocess.run([
                'powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
                "$ErrorActionPreference='Stop';"
                "$user=[System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value;"
                "$config=Get-Acl -LiteralPath $env:RSI_FIXTURE_CONFIG;"
                "if(!$config.AreAccessRulesProtected){throw 'Settings parent inherits its DACL'};"
                "if($config.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $user){exit 2};"
                "$acl=Get-Acl -LiteralPath $env:RSI_FIXTURE_WORKSPACE;"
                "$rules=$acl.GetAccessRules($false,$true,[System.Security.Principal.SecurityIdentifier]);"
                "$ids=$rules | ForEach-Object { $_.IdentityReference.Value };"
                "if(Compare-Object @($user,'S-1-5-18','S-1-5-32-544') $ids){exit 1}",
            ], env=dict(os.environ, RSI_FIXTURE_WORKSPACE=str(workspace), RSI_FIXTURE_CONFIG=str(config)), check=True)

    def test_home_cleanup_retries_only_transient_windows_profile_errors(self):
        with patch.object(sys, 'path', [str(Path(__file__).resolve().parents[1]), *sys.path]):
            from product_home import create_product_home

        locked = PermissionError('file in use')
        locked.winerror = 32
        late_write = OSError('directory no longer empty')
        late_write.winerror = 145
        owner, _ = create_product_home(tempfile.gettempdir())
        with owner, patch('time.sleep') as sleep:
            with patch.object(tempfile.TemporaryDirectory, 'cleanup', side_effect=[locked, late_write, None]):
                owner.cleanup()
                self.assertEqual(sleep.call_count, 2)
            sleep.reset_mock()
            with patch.object(tempfile.TemporaryDirectory, 'cleanup', side_effect=PermissionError):
                with self.assertRaises(PermissionError):
                    owner.cleanup()
                sleep.assert_not_called()
            with patch.object(tempfile.TemporaryDirectory, 'cleanup', side_effect=locked):
                with self.assertRaises(PermissionError):
                    owner.cleanup()
                self.assertEqual(sleep.call_count, 10)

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
    def test_log_tail_and_sweep_exclude_windows_name_surrogates_reported_as_files(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            linked = root / 'daemon.log'
            linked.write_text('external sentinel')
            regular = root / 'regular.log'
            regular.write_text('placeholder')
            original = Path.lstat
            info = original(linked)
            surrogate = Mock(st_mode=info.st_mode, st_size=info.st_size, st_nlink=1,
                             st_reparse_tag=0xA000001D)  # IO_REPARSE_TAG_LX_SYMLINK
            stderr = io.StringIO()
            with patch.object(Path, 'lstat', lambda p: surrogate if p == linked else original(p)):
                with contextlib.redirect_stderr(stderr):
                    record_failure(root, 'probe', RuntimeError('probe'), None, None)
                self.assertNotIn('external sentinel', stderr.getvalue())
                with self.assertRaisesRegex(RuntimeError, 'symlink'):
                    redact_evidence(root, 'placeholder')
            self.assertEqual(regular.read_text(), '[REDACTED]')
            self.assertEqual(linked.read_text(), 'external sentinel')

    def test_sweep_reports_a_windows_link_even_without_a_text_extension(self):
        entry = Mock()
        entry.name = 'alias.bin'
        entry.is_symlink.return_value = entry.is_dir.return_value = False
        entry.stat.return_value.st_reparse_tag = 0xA000001D
        with patch('diagnostics.os') as windows:
            windows.name = 'nt'
            windows.scandir.return_value.__enter__.return_value = [entry]
            with self.assertRaisesRegex(RuntimeError, 'symlink'):
                redact_evidence('evidence', 'placeholder')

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
        secret = 'isolated-redaction-test-secret'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / 'rsi').write_bytes(b'fixture Host')
            (root / 'unused-binary').write_bytes(b'fixture Desktop')
            (root / 'document').mkdir()
            (root / 'document' / 'index.html').write_text('<title>fixture</title>')
            env_file = root / 'env'
            env_file.write_text(f'DEEPSEEK_API_KEY={secret}\n')
            limits = {
                'DEEPSEEK_CONTEXT_WINDOW_TOKENS': '32000',
                'DEEPSEEK_DEFAULT_OUTPUT_RESERVE_TOKENS': '4096',
                'DEEPSEEK_MAX_OUTPUT_RESERVE_TOKENS': '8192',
            }

            def run(report, exit_code=None):
                daemon = Mock()
                daemon.poll.return_value = None
                driver = Mock(returncode=exit_code)
                driver.poll.return_value = exit_code

                def launch(argv, *, env, stdout, stderr):
                    self.assertNotIn('RSI_OPENAI_COMPATIBLE_API_KEY', env)
                    if argv[0] == str(root / 'rsi'):
                        self.assertEqual(env['DEEPSEEK_API_KEY'], secret)
                        state = Path(argv[argv.index('--state-home') + 1])
                        state.mkdir(parents=True, exist_ok=True)
                        (state / 'owner.json').write_text('{"endpoint_id":"fixture","host_epoch":"fixture"}')
                        return daemon
                    self.assertNotIn('DEEPSEEK_API_KEY', env)
                    if exit_code is None:
                        os.write(stdout.fileno(), secret.encode())
                    return driver

                script = Path(__file__).with_name('verify.py')
                argv = [
                    str(script), '--binary', str(root / 'unused-binary'), '--assets', str(root),
                    '--driver', str(root / 'driver'), '--report', str(report),
                    '--live-env-file', str(env_file), '--live-model', 'unused-model',
                ]
                with (
                    patch.object(sys, 'argv', argv),
                    patch.object(sys, 'path', sys.path.copy()),
                    patch.dict(os.environ, limits),
                    patch.object(subprocess, 'Popen', launch),
                    patch.object(subprocess, 'run') as stop,
                    patch('provider_input.ThreadingHTTPServer', side_effect=AssertionError('live mock listener')),
                    patch('http.client.HTTPConnection') as connection,
                    contextlib.redirect_stderr(io.StringIO()) as stderr,
                ):
                    connection.return_value.getresponse.side_effect = [
                        Mock(status=200, read=lambda _: b'{"value":{"ready":true}}'),
                        Mock(status=500, read=lambda _: b'{"value":{"message":"fixture primary failure"}}'),
                    ]
                    with self.assertRaises(RuntimeError) as raised:
                        runpy.run_path(str(script), run_name='__main__')
                self.assertEqual(stop.call_args.args[0][-2:], ['host', 'stop'])
                daemon.wait.assert_called_once()
                driver.wait.assert_called_once()
                self.assertEqual([], list(root.glob('rsi-home-*')))
                self.assertFalse((report / 'xdg_state_home').exists())
                self.assertNotIn(secret, stderr.getvalue())
                self.assertNotIn(secret, (report / 'webdriver.log').read_text())
                failure = json.loads((report / 'failure.json').read_text())
                self.assertEqual(str(raised.exception), failure['error'])
                return failure, raised.exception, stderr.getvalue()

            failure, error, stderr = run(root / 'report')
            self.assertIn('fixture primary failure', failure['error'])
            self.assertIn('[REDACTED]', stderr)
            self.assertEqual((root / 'report' / 'webdriver.log').read_text(), '[REDACTED]')
            self.assertIn('credential', error.__notes__[0])

            failure, _, _ = run(root / 'early-exit', exit_code=7)
            self.assertEqual(failure['phase'], 'webdriver-startup')
            self.assertEqual(failure['webdriverExitCode'], 7)
            self.assertIn('WebDriver exited during startup', failure['error'])


if __name__ == '__main__':
    unittest.main()
