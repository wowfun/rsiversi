import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from run import BUILD_COMMIT_KEY, CLIENT_BUILD_RECORD, checkout_revision, reference_revision


class ReferenceBuildTest(unittest.TestCase):
    def test_source_update_requires_matching_checkout_and_client_build(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "source"
            build = source.with_name("build")
            subprocess.run(["git", "init", "-q", str(source)], check=True)
            commit = ["git", "-C", str(source), "-c", "user.name=Fixture", "-c",
                      "user.email=fixture@example.test", "-c", "commit.gpgsign=false",
                      "commit", "--allow-empty", "-qm"]
            subprocess.run([*commit, "first"], check=True)
            first = checkout_revision(source)
            record = source / CLIENT_BUILD_RECORD
            record.parent.mkdir()
            record.write_text(json.dumps({"environment": {BUILD_COMMIT_KEY: first[:7]}}))
            self.assertEqual(reference_revision(source, source), first)
            subprocess.run(["git", "clone", "-q", str(source), str(build)], check=True)
            copied_record = build / CLIENT_BUILD_RECORD
            copied_record.parent.mkdir()
            copied_record.write_bytes(record.read_bytes())
            self.assertEqual(reference_revision(build, source), first)

            subprocess.run([*commit, "second"], check=True)
            with self.assertRaisesRegex(ValueError, "checkout is"):
                reference_revision(source, source)
            with self.assertRaisesRegex(ValueError, "expected"):
                reference_revision(build, source)
            second = checkout_revision(source)
            record.write_text(json.dumps({"environment": {BUILD_COMMIT_KEY: second[:7]}}))
            self.assertEqual(reference_revision(source, source), second)
