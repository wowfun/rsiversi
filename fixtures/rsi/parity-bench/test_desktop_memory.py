import os
from pathlib import Path
import subprocess
import sys
import unittest
from contextlib import ExitStack

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from process_memory import find_child, windows_families


@unittest.skipUnless(sys.platform == "win32" or sys.platform.startswith("linux"), "native sampler")
class DesktopProcessTests(unittest.TestCase):
    def test_host_is_the_unique_matching_child_of_the_measured_application(self):
        marker = "fixture-resident-desktop-host"
        with ExitStack() as stack:
            def launch(argument):
                child = stack.enter_context(subprocess.Popen(
                    [sys.executable, "-c", "import time; time.sleep(60)", argument]))
                stack.callback(child.kill)
                return child.pid

            launch("fixture-other-process")
            with self.assertRaisesRegex(RuntimeError, "found 0"):
                find_child(os.getpid(), marker)
            host = launch(marker)
            self.assertEqual(find_child(os.getpid(), marker), host)
            launch(marker)
            with self.assertRaisesRegex(RuntimeError, "found 2"):
                find_child(os.getpid(), marker)

    @unittest.skipUnless(sys.platform == "win32", "requires Windows PerfProc")
    def test_live_private_working_sets_include_both_launched_roots(self):
        with ExitStack() as stack:
            roots = []
            for _ in range(2):
                process = stack.enter_context(subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"]))
                stack.callback(process.kill)
                roots.append(process.pid)
            sample, = windows_families(roots, roots[0], 1)
            self.assertGreaterEqual(sample["processes"], 2)
            self.assertGreater(sample["bytes"], sample["browser_bytes"])
            self.assertGreater(sample["browser_bytes"], 0)

    @unittest.skipUnless(sys.platform == "win32", "requires Windows PowerShell")
    def test_parent_pid_reuse_does_not_adopt_an_unrelated_subtree(self):
        import json

        script = (Path(__file__).resolve().parents[1] / "windows-process-family.ps1").as_posix()
        query = r"""
. 'SCRIPT'
function Row([uint32]$id, [uint32]$parent, $started, $bytes) {
    [pscustomobject]@{IDProcess=$id;CreatingProcessID=$parent;ElapsedTime=$started;WorkingSetPrivate=$bytes}
}
$rows = @(
    Row 50 10 99 500
    Row 51 50 102 510
    Row 23 22 108 23
    Row 22 20 103 22
    Row 21 10 100 21
    Row 20 10 101 20
    Row 10 5 100 10
    Row 0 0 0 999
)
Measure-ProcessFamily $rows @(10,20) 10 | ConvertTo-Json -Compress
""".replace("SCRIPT", script.replace("'", "''"))
        result = subprocess.check_output(["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned", "-Command", query], text=True)
        self.assertEqual(json.loads(result), {"bytes": 96, "browser_bytes": 31, "processes": 5})
