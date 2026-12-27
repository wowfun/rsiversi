import json
from pathlib import Path
import tempfile
import unittest

from run import SCOPE, verify_scope, assets_digest, check_ceremony
from suite import run_ceremony
from test_suite import instrumented_case


class ScopeTest(unittest.TestCase):
    def test_exact_package_partition(self):
        self.assertEqual([len(SCOPE[k]) for k in ("foundation", "ui", "excluded")], [15, 65, 4])
        self.assertEqual(set(SCOPE["partial"]), {"ui-brand-official"})
        self.assertTrue(all(name.startswith("ui-") for name in SCOPE["ui"]))
        names = [*SCOPE["foundation"], *SCOPE["ui"], *SCOPE["excluded"]]
        paths = [f"packages/client/{name}/package.json" for name in names]
        verify_scope(paths + ["packages/client/web/example/package.json"])
        for drift in (paths[1:], paths + ["packages/client/new/package.json"]):
            with self.assertRaisesRegex(ValueError, "package"):
                verify_scope(drift)

    def test_unmatched_or_incomplete_evidence_cannot_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets = Path(tmp) / "web"
            assets.mkdir()
            with self.assertRaises(ValueError):
                assets_digest(assets)
            asset = assets / "entry.js"
            asset.write_bytes(b"x")
            identity = dict(native_binary_sha256="a"*64, web_assets_sha256=assets_digest(assets),
                            reference_revision=SCOPE["revision"])
            asset.rename(assets / "other.js")
            self.assertNotEqual(identity["web_assets_sha256"], assets_digest(assets))
            asset.write_bytes(b"y")
            self.assertNotEqual(identity["web_assets_sha256"], assets_digest(assets))
            report = run_ceremony(instrumented_case)
            report.update(identity, instrumented_binary_sha256="b"*64)
            path = Path(tmp) / "ceremony.json"
            path.write_text(json.dumps(report))
            self.assertTrue(check_ceremony(path, identity))
            for key in identity:
                with self.assertRaisesRegex(ValueError, key):
                    check_ceremony(path, {**identity, key: "stale"})
            del report["results"]["session-scale"]["report"]["ceremony_runs"]["native"]["lifecycle_totals"]["lifecycle_8"]
            path.write_text(json.dumps(report))
            with self.assertRaisesRegex(ValueError, "coverage"):
                check_ceremony(path, identity)
            report["passed"] = False
            path.write_text(json.dumps(report))
            self.assertFalse(check_ceremony(path, identity))
