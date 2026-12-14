import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from cold_workflow import evaluate_cold, evaluate_milestones
from paired_evidence import CEREMONY_CATEGORIES, paired_timing
from process_family import browser_diagnostics, family_comparison
from suite import LIFECYCLE_OWNERS, MEMORY_CASES, REQUIRED_SURFACES, WORKLOADS, run_all


def complete_case(name, _captures):
    if name in MEMORY_CASES.values():
        return {"passed": True, "runs": {product: {"memory_samples": [
            {"bytes": total, "browser_bytes": total - 3, "processes": 3} for _ in range(5)]}
            for product, total in (("native", 100), ("reference", 1000))}}
    totals = {f"lifecycle_{n}": dict.fromkeys(CEREMONY_CATEGORIES, 0)
              for n, owner in enumerate(LIFECYCLE_OWNERS, 1) if owner == name}
    return {"passed": True, "ceremony_runs": {product: {"lifecycle_totals": totals}
                                              for product in ("native", "reference")}}


class SuiteTest(unittest.TestCase):
    def test_cold_workflow_requires_both_durable_timing_and_reopen(self):
        runs = {
            "native": [{"times": {"driver": 2, "settled": 1, "durable": 2},
                        "durable": {"source": "session/history", "terminal_seq": 22, "reopened": True}}
                       for _ in range(3)],
            "reference": [{"times": {"settled": 80, "durable": 90},
                           "durable": {"source": "session.export", "status": 200,
                                       "type": "application/zip", "reopened": True}}
                          for _ in range(3)],
        }
        report = evaluate_cold(runs)
        self.assertTrue(report["milestones"]["settled"]["passed"])
        self.assertTrue(report["driver_exceeds_target"]["durable"])
        self.assertFalse(report["passed"])
        for sample in runs["reference"]:
            sample["times"]["durable"] = 110
        self.assertTrue(evaluate_cold(runs)["passed"])
        for sample in runs["native"]:
            del sample["times"]["driver"]
        self.assertFalse(evaluate_cold(runs)["passed"])
        self.assertTrue(evaluate_milestones(runs)["passed"])
        for product, section, field, value in (
            ("native", "times", "settled", 3),
            ("native", "durable", "terminal_seq", 0),
            ("reference", "durable", "status", 404),
            ("reference", "durable", "reopened", False),
        ):
            with self.subTest(field=field), patch.dict(runs[product][0][section], {field: value}):
                self.assertFalse(evaluate_milestones(runs)["passed"])
        runs["reference"].pop()
        self.assertFalse(evaluate_milestones(runs)["passed"])

    def test_browser_floor_overlap_and_sampled_peak_have_independent_verdicts(self):
        def sample(values, host):
            return {"browser": "same", "memory_samples": [
                {"bytes": size + host, "browser_bytes": size, "processes": 4} for size in values]}
        runs = {"blank": sample([8, 8, 9, 10, 11], 0), "native": sample([11, 12, 12, 13, 25], 1),
                "reference": sample([175] * 5, 1)}
        diagnostic = browser_diagnostics(runs)
        self.assertEqual(diagnostic["browser_delta_status"], "indeterminate")
        self.assertIsNone(diagnostic["browser_delta_ratio"])
        whole = family_comparison(runs)
        self.assertGreater(whole["mean_memory_ratio"], 10)
        self.assertLess(whole["peak_memory_ratio"], 10)
        self.assertFalse(whole["full_family_passed"])
        runs["blank"] = sample([8] * 5, 0)
        self.assertGreater(browser_diagnostics(runs)["browser_delta_ratio"], 10)

    def test_all_known_surfaces_and_calibrated_counts_can_pass(self):
        captures = []
        def measure(name, output):
            self.assertEqual(output, Path("captures", name))
            captures.append(output)
            return complete_case(name, output)
        report = run_all(measure, Path("captures"))
        self.assertEqual(len(set(captures)), len(captures))
        self.assertEqual(len(report["ceremony"]), 9)
        self.assertTrue(all(len(row) == 8 for row in report["ceremony"].values()))
        self.assertEqual(report["missing_surfaces"], [])
        self.assertTrue(report["passed"])

    def test_unmeasured_desktop_or_partial_family_cannot_pass_from_a_child_status(self):
        without_desktop = tuple(case for case in WORKLOADS if case != "active-desktop-memory")
        with patch("suite.WORKLOADS", without_desktop):
            report = run_all(complete_case, None)
        self.assertEqual(report["process_families"]["desktop_active"]["status"], "untested")
        self.assertFalse(report["passed"])
        def incomplete(name, output):
            result = complete_case(name, output)
            if name == "active-web-memory":
                result["runs"]["native"]["memory_samples"].pop()
            return result
        report = run_all(incomplete, None)
        self.assertFalse(report["process_families"]["web_active"]["full_family_passed"])

    def test_missing_surface_or_instrumentation_cannot_pass(self):
        def unavailable(name, output):
            if name == "visual-session-panel":
                raise RuntimeError("panel unavailable")
            return complete_case(name, output)
        report = run_all(unavailable, None)
        self.assertIn("session-panel", report["missing_surfaces"])
        self.assertFalse(report["passed"])
        def incomplete(name, output):
            result = complete_case(name, output)
            if name == "conversation-scale":
                del result["ceremony_runs"]["native"]["lifecycle_totals"]["lifecycle_3"]["hashing"]
            return result
        report = run_all(incomplete, None)
        self.assertEqual(report["ceremony"]["lifecycle_3"]["hashing"]["native"], "unknown")
        self.assertEqual(report["status"], "failed")

    def test_saved_workbench_surfaces_run_independently(self):
        report = run_all(complete_case, Path("captures"))
        for surface in ("conversation", "session-panel", "terminal", "file-preview", "agent-team", "deliverables"):
            self.assertIn("visual-" + surface, report["results"])
            self.assertNotIn(surface, report["missing_surfaces"])

    def test_preset_selection_and_source_are_separate_required_surfaces(self):
        def measure(name, output):
            if name == "visual-preset-source":
                raise ValueError("Missing capture configurations: zh-CN-390x844-2x-dark")
            return complete_case(name, output)
        report = run_all(measure, None)
        self.assertEqual(report["results"]["visual-agent-presets"]["status"], "passed")
        self.assertEqual(report["results"]["visual-preset-source"]["status"], "failed")
        self.assertIn("preset-source", report["missing_surfaces"])
        self.assertFalse(report["passed"])

    def test_plugin_tabs_and_owner_pairing_are_measured_independently(self):
        report = run_all(complete_case, None)
        for surface in ("plugins", "discover", "connectors", "remote-pairing"):
            self.assertIn(surface, REQUIRED_SURFACES)
            self.assertNotIn(surface, report["missing_surfaces"])
            self.assertEqual(report["results"]["visual-" + surface]["status"], "passed")

    def test_failed_child_does_not_discard_other_results(self):
        def slow(_name, _captures):
            return paired_timing({"native": [1] * 7, "reference": [9] * 7}, 7, 10)
        def missing_sample(_name, _captures):
            return paired_timing({"native": [1], "reference": [90] * 7}, 7, 10)
        def missing_dependency(_name, _captures):
            raise ImportError("missing image decoder")
        def font_gate(_name, _captures):
            raise subprocess.CalledProcessError(1, ["node", "fixture"])
        for case, failure in (("conversation-open", slow), ("trajectory-switch", missing_sample),
                              ("visual-settings", missing_dependency), ("visual-blank", font_gate)):
            def measure(name, output):
                return (failure if name == case else complete_case)(name, output)
            with self.subTest(case=case):
                report = run_all(measure, None)
                self.assertFalse(report["passed"])
                self.assertEqual(report["results"][case]["status"], "failed")
                self.assertEqual(report["results"]["session-scale"]["status"], "passed")

    def test_cli_returns_failure_and_writes_result_if_build_is_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "all.json"
            result = subprocess.run([sys.executable, str(Path(__file__).with_name("run.py")), "--all",
                                     "--reference", str(root / "missing"), "--assets", str(root),
                                     "--binary", str(root / "missing-binary"), "--output", str(output)],
                                    capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(json.loads(output.read_text(encoding="utf-8"))["status"], "failed")
