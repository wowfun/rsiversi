import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from cold_workflow import evaluate_cold, evaluate_milestones
from paired_evidence import CEREMONY_CATEGORIES, evaluate_lifecycle, paired_timing
from process_family import browser_diagnostics, family_comparison
from run import check_binary, measure
from suite import LIFECYCLE_OWNERS, MEMORY_CASES, REQUIRED_SURFACES, WORKLOADS, run_all, run_ceremony


def complete_case(name, _captures):
    if name in MEMORY_CASES.values():
        runs = {product: {"browser": "same", "memory_samples": [
            {"bytes": total, "browser_bytes": total - 3, "processes": 3} for _ in range(5)]}
            for product, total in (("native", 100), ("reference", 1000))}
        if name in ("shell", "active-web-memory"):
            runs["blank"] = {"browser": "same", "memory_samples": [{"browser_bytes": 50}] * 5}
        else:
            for side in ("native", "reference"):
                window = {"renderer": side, "view": {"width": 1440, "height": 940, "locale":"en"}}
                runs[side].update(window)
                runs["blank_" + side] = {**window, "memory_samples": [{"browser_bytes": 50}] * 5}
        return {"passed": True, "runs": runs}
    return {"passed": True}


def observation(count=0, realms=("document:1", "host:1")):
    return {"count": count, "coverage": {"expected_realms": list(realms),
            "observed_realms": list(realms), "missing_realms": [], "out_of_scope": []}}


def instrumented_case(name, captures):
    assert captures is None
    return {"ceremony_runs": {
        product: {"lifecycle_totals": {
            key: {category: observation() for category in CEREMONY_CATEGORIES}
            for key, owner in LIFECYCLE_OWNERS.items() if owner == name}}
        for product in ("native", "reference")}}


class SuiteTest(unittest.TestCase):
    def test_cold_workflow_requires_both_durable_timing_and_reopen(self):
        runs = {
            "native": [{"times": {"driver_settled": 0.25, "driver": 0.5, "settled": 1, "durable": 2},
                        "durable": {"source": "session/history", "terminal_seq": 22, "reopened": True}}
                       for _ in range(3)],
            "reference": [{"times": {"settled": 80, "durable": 90},
                           "durable": {"source": "session.export", "status": 200,
                                       "type": "application/zip", "reopened": True}}
                          for _ in range(3)],
        }
        report = evaluate_cold(runs)
        self.assertEqual(report["blank_adjusted"]["settled"]["blank_reference"], 0.25)
        self.assertEqual(report["blank_adjusted"]["durable"]["blank_native"], 0.5)
        with patch.dict(runs["native"][1]["times"], driver_settled=0.6):
            self.assertFalse(evaluate_cold(runs)["passed"])
        self.assertTrue(report["milestones"]["settled"]["passed"])
        self.assertFalse(report["driver_exceeds_target"]["durable"])
        self.assertTrue(report["blank_adjusted"]["durable"]["passed"])
        self.assertFalse(report["milestones"]["durable"]["passed"])
        self.assertTrue(report["passed"])
        for sample in runs["native"]:
            sample["times"]["driver"] = 2
        report = evaluate_cold(runs)
        self.assertTrue(report["driver_exceeds_target"]["durable"])
        self.assertIsNone(report["blank_adjusted"]["durable"]["ratio"])
        self.assertEqual(report["blank_adjusted"]["durable"]["status"], "below_noise")
        self.assertTrue(report["passed"])
        for sample in runs["native"]:
            sample["times"]["driver"] = 0.5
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

    def test_web_memory_subtracts_matching_blank_statistics_and_keeps_host(self):
        runs = complete_case("shell", None)["runs"]
        for row in runs["reference"]["memory_samples"]:
            row.update(bytes=550, browser_bytes=547)
        result = family_comparison(runs, web=True)
        self.assertFalse(result["full_family_passed"])
        self.assertTrue(result["memory_passed"])
        self.assertEqual(result["blank_adjusted"]["mean_bytes"]["ratio"], 10)
        self.assertEqual(result["blank_adjusted"]["mean_bytes"]["native"], 50)
        self.assertFalse(family_comparison(runs)["memory_passed"])
        runs["blank"]["memory_samples"][-1] = {"browser_bytes": 60}
        runs["native"]["memory_samples"][-1]["bytes"] = 112
        result = family_comparison(runs, web=True)
        self.assertEqual(result["blank_adjusted"]["sampled_peak_bytes"]["native"], 52)
        self.assertFalse(result["memory_passed"])
        runs["blank"]["memory_samples"].pop()
        self.assertFalse(family_comparison(runs, web=True)["memory_passed"])

    def test_suite_recomputes_web_gates_and_requires_matching_builds(self):
        def below_raw(name, output):
            case = complete_case(name, output)
            if name == "shell":
                for row in case["runs"]["reference"]["memory_samples"]:
                    row.update(bytes=550, browser_bytes=547)
            return case
        self.assertTrue(run_all(below_raw, None, ceremony_passed=True)["passed"])
        def mismatched(name, output):
            case = below_raw(name, output)
            if name == "shell":
                case["runs"]["blank"]["browser"] = "other"
            return case
        self.assertFalse(run_all(mismatched, None, ceremony_passed=True)["passed"])

    def test_all_runs_each_ordinary_case_once_without_operation_probes(self):
        captures = []
        def measure(name, output):
            self.assertEqual(output, Path("captures", name))
            captures.append(output)
            return complete_case(name, output)
        report = run_all(measure, Path("captures"), ceremony_passed=True)
        self.assertEqual(len(set(captures)), len(captures))
        self.assertNotIn("browser-operations", captures)
        self.assertNotIn("ceremony", report)
        self.assertEqual(report["missing_surfaces"], [])
        self.assertTrue(report["passed"])

    def test_ceremony_only_has_five_drivers_nine_lifecycles_and_terminal(self):
        cases = []
        def measure(name, captures):
            cases.append(name)
            return instrumented_case(name, captures)
        report = run_ceremony(measure)
        self.assertCountEqual(cases, ["browser-operations", "conversation-scale", "session-scale",
                                      "file-preview", "terminal-throughput"])
        self.assertEqual(report["mode"], "ceremony_only")
        self.assertIs(report["timings_excluded"], True)
        self.assertEqual(set(report["ceremony"]), {"terminal", *(f"lifecycle_{i}" for i in range(1, 10))})
        self.assertTrue(all(len(row) == 8 for row in report["ceremony"].values()))
        self.assertTrue(report["passed"])

    def test_incomplete_or_asymmetric_coverage_cannot_certify_zero(self):
        def check(native, reference):
            runs = {product: {"lifecycle_totals": {"test": {"locking": value}}}
                    for product, value in (("native", native), ("reference", reference))}
            return evaluate_lifecycle(runs, "test")[0]["locking"]

        for role in ("worker:unhooked", "frame:detached", "host:restarted"):
            missing = observation()
            missing["coverage"]["missing_realms"].append(role)
            missing["coverage"]["out_of_scope"].append(role)
            dropped = observation(realms=("document:1", "host:1", role))
            dropped["coverage"]["observed_realms"].pop()
            for invalid in (missing, dropped):
                cell = check(invalid, observation())
                self.assertEqual(cell["native"], "unknown")
                self.assertFalse(cell["passed"])
        lost = observation()
        lost["coverage"]["observed_realms"].pop()
        for invalid in (None, 0, {}, lost, observation(-1), observation(True), observation(0.0),
                        observation(realms=()), observation(realms=("document:1",)),
                        observation(realms=("document:1", "host:1", "host:1"))):
            self.assertEqual(check(observation(), invalid)["reference"], "unknown")
        self.assertTrue(check(observation(), observation(1, ("host:2", "document:9")))["passed"])

        asymmetric = observation(realms=("host:1", "document:1", "worker:1"))
        self.assertEqual(check(asymmetric, observation())["native"], "unknown")

    def test_binary_marker_is_required_only_in_count_mode(self):
        for probe, version in ((True, "rsi 0.0.1+parity-counters\n"), (False, "rsi 0.0.1")):
            check_binary(version, probe)
            with self.assertRaises(ValueError):
                check_binary(version, not probe)

    def test_excess_counts_fail_each_driver_even_with_full_coverage(self):
        for key, owner in LIFECYCLE_OWNERS.items():
            with self.subTest(key=key):
                def regression(name, captures):
                    result = instrumented_case(name, captures)
                    if name == owner:
                        result["ceremony_runs"]["native"]["lifecycle_totals"][key]["serialization"]["count"] += 1
                    return result
                report = run_ceremony(regression)
                self.assertFalse(report["passed"])
                self.assertFalse(report["ceremony"][key]["serialization"]["passed"])

    def test_desktop_memory_needs_the_same_renderer_and_actual_content_viewport(self):
        runs = complete_case("idle-desktop-memory", None)["runs"]
        self.assertTrue(family_comparison(runs, desktop=True)["memory_passed"])
        for field, wrong in (("renderer", "other"), ("view", {"width": 1440, "height": 890})):
            with self.subTest(field=field), patch.dict(runs["blank_native"], {field: wrong}):
                self.assertFalse(family_comparison(runs, desktop=True)["memory_passed"])

    def test_unmeasured_desktop_or_partial_family_cannot_pass_from_a_child_status(self):
        without_desktop = tuple(case for case in WORKLOADS if case != "active-desktop-memory")
        with patch("suite.WORKLOADS", without_desktop):
            report = run_all(complete_case, None, ceremony_passed=True)
        self.assertEqual(report["process_families"]["desktop_active"]["status"], "untested")
        self.assertFalse(report["passed"])
        def incomplete(name, output):
            result = complete_case(name, output)
            if name == "active-web-memory":
                result["runs"]["native"]["memory_samples"].pop()
            return result
        report = run_all(incomplete, None, ceremony_passed=True)
        self.assertFalse(report["process_families"]["web_active"]["full_family_passed"])

    def test_missing_surface_or_instrumentation_cannot_pass(self):
        def unavailable(name, output):
            if name == "visual-session-panel":
                raise RuntimeError("panel unavailable")
            return complete_case(name, output)
        report = run_all(unavailable, None, ceremony_passed=True)
        self.assertIn("session-panel", report["missing_surfaces"])
        self.assertFalse(report["passed"])
        def incomplete(name, output):
            result = instrumented_case(name, output)
            if name == "conversation-scale":
                del result["ceremony_runs"]["native"]["lifecycle_totals"]["lifecycle_3"]["hashing"]
            return result
        report = run_ceremony(incomplete)
        self.assertEqual(report["ceremony"]["lifecycle_3"]["hashing"]["native"], "unknown")
        self.assertEqual(report["status"], "failed")

    def test_default_agent_mode_requires_both_successful_programs_and_the_promoted_job(self):
        metrics = dict(cold_read_ms=50, warm_read_ms=15, warm_write_ms=28, promotion_ms=180)
        sample = dict(metrics=metrics, approvals=[], survived=True, browser="Chromium")

        def check(**changes):
            pair = {"native": sample, "reference": {**sample, **changes}}
            with patch("run.measure_pair", return_value=pair):
                return measure("agent-mode", None, None, None, None, None)["passed"]

        self.assertTrue(check())
        self.assertFalse(check(browser="other"))
        self.assertFalse(check(approvals=["warm_read_ms"]))
        self.assertFalse(check(survived=False))
        for name in metrics:
            self.assertFalse(check(metrics={key: ms for key, ms in metrics.items() if key != name}))
            self.assertFalse(check(metrics={**metrics, name: 0}))

    def test_saved_workbench_surfaces_run_independently(self):
        report = run_all(complete_case, Path("captures"), ceremony_passed=True)
        self.assertEqual(len(REQUIRED_SURFACES), 36)
        self.assertEqual(len(WORKLOADS), 22)
        for surface in ("models-settings", "narrow-rail-1024", "diff-review", "sidebar-browser",
                        "approval-and-questions", "history-search",
                        "conversation", "session-panel", "terminal", "file-preview",
                        "agent-team", "deliverables", "todo-and-plan", "trajectory",
                        "sidebar-guide", "subagent-sidechat",
                        "workspace-view-options", "session-hover-card", "command-execution-block",
                        "background-jobs-live", "subagent-split-tabs", "settings-agent-loop",
                        "settings-subagent", "settings-shell", "settings-web-search"):
            self.assertIn("visual-" + surface, report["results"])
            self.assertNotIn(surface, report["missing_surfaces"])
        for workload in ("agent-mode", "cold-boot", "sidebar-browser", "attachment-upload", "settings-and-plugins", "schedule-crud"):
            self.assertIn(workload, WORKLOADS)
            self.assertEqual(report["results"][workload]["status"], "passed")

    def test_preset_selection_and_source_are_separate_required_surfaces(self):
        def measure(name, output):
            if name == "visual-preset-source":
                raise ValueError("Missing capture configurations: zh-CN-390x844-2x-dark")
            return complete_case(name, output)
        report = run_all(measure, None, ceremony_passed=True)
        self.assertEqual(report["results"]["visual-agent-presets"]["status"], "passed")
        self.assertEqual(report["results"]["visual-preset-source"]["status"], "failed")
        self.assertIn("preset-source", report["missing_surfaces"])
        self.assertFalse(report["passed"])

    def test_plugin_tabs_and_owner_pairing_are_measured_independently(self):
        report = run_all(complete_case, None, ceremony_passed=True)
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
                report = run_all(measure, None, ceremony_passed=True)
                self.assertFalse(report["passed"])
                self.assertEqual(report["results"][case]["status"], "failed")
                self.assertEqual(report["results"]["session-scale"]["status"], "passed")

    def test_matching_failed_operation_run_keeps_independent_results_without_passing(self):
        report = run_all(complete_case, None, ceremony_passed=False)
        self.assertFalse(report["ceremony_passed"])
        self.assertFalse(report["passed"])
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["missing_surfaces"], [])
        self.assertTrue(all(r["status"] == "passed" for r in report["results"].values()))

    def test_cli_returns_failure_and_writes_result_if_build_is_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for option in ("--all", "--ceremony-only"):
                with self.subTest(option=option):
                    output = root / f"{option}.json"
                    env = os.environ.copy()
                    if option == "--ceremony-only":
                        env["GIT_DIR"] = str(root / "missing-repository")
                    result = subprocess.run([
                        sys.executable, str(Path(__file__).with_name("run.py")), option,
                        "--reference", str(root / "missing"), "--assets", str(root),
                        "--binary", str(root / "missing-binary"), "--output", str(output),
                    ], env=env, capture_output=True)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    report = json.loads(output.read_text(encoding="utf-8"))
                    self.assertEqual(report["status"], "failed")
                    self.assertFalse(report["passed"])
                    self.assertEqual(report["phase"], "build inputs")
                    if option == "--ceremony-only":
                        self.assertIsNone(report["native_checkout_revision"])
                        self.assertEqual(report["mode"], "ceremony_only")
