import unittest

from session_scale import SEARCH_INVARIANTS, SUB_MODES, evaluate_report


def _passing_runs():
    return {
        "native": {
            "samples_ms": {mode: [3.0, 3.1, 3.2, 3.0, 3.3] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
            "search_invariants": {inv: True for inv in SEARCH_INVARIANTS},
        },
        "reference": {
            "samples_ms": {mode: [55.0, 58.0, 60.0, 57.0, 59.0] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
        },
    }


class SessionScaleEvaluationTests(unittest.TestCase):
    def test_passes_when_all_sub_modes_invariants_pass(self):
        report = evaluate_report(_passing_runs())
        self.assertTrue(report["passed"])
        self.assertTrue(report["search_invariants_passed"])
        self.assertNotIn("ceremony", report)
        for mode in SUB_MODES:
            self.assertGreaterEqual(report["ratios"][mode], 10.0)

    def test_incomplete_timing_or_work_evidence_fails_gate(self):
        mode = SUB_MODES[0]
        for samples in ([1.0] * 4, [True] * 5, [1, 1, 1, 1, float("nan")]):
            with self.subTest(samples=samples):
                runs = _passing_runs()
                runs["native"]["samples_ms"][mode] = samples
                self.assertFalse(evaluate_report(runs)["passed"])
        runs = _passing_runs()
        runs["native"]["work_equivalent"][mode] = "unknown"
        self.assertFalse(evaluate_report(runs)["passed"])

    def test_single_slow_sub_mode_fails_gate(self):
        runs = _passing_runs()
        runs["native"]["samples_ms"]["search_1000_cold"] = [20.0, 20.0, 20.0, 20.0, 20.0]
        runs["reference"]["samples_ms"]["search_1000_cold"] = [150.0, 150.0, 150.0, 150.0, 150.0]
        report = evaluate_report(runs)
        self.assertFalse(report["sub_modes_passed"]["search_1000_cold"])
        self.assertFalse(report["passed"])

    def test_failed_search_invariant_blocks_pass(self):
        for inv in SEARCH_INVARIANTS:
            runs = _passing_runs()
            runs["native"]["search_invariants"][inv] = False
            report = evaluate_report(runs)
            self.assertFalse(report["search_invariants"][inv])
            self.assertFalse(report["search_invariants_passed"])
            self.assertFalse(report["passed"])

if __name__ == "__main__":
    unittest.main()
