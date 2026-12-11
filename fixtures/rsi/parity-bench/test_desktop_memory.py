import os
from pathlib import Path
import subprocess
import sys
import unittest
from contextlib import ExitStack

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from process_memory import find_child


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
