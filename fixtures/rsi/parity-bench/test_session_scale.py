import unittest

from paired_evidence import CEREMONY_CATEGORIES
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


def _passing_ceremony():
    n_grid = {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 8 for cat in CEREMONY_CATEGORIES}
    r_grid = {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 40 for cat in CEREMONY_CATEGORIES}
    return {
        "native": {"lifecycle_totals": {"lifecycle_8": dict(n_grid)}},
        "reference": {"lifecycle_totals": {"lifecycle_8": dict(r_grid)}},
    }


class SessionScaleEvaluationTests(unittest.TestCase):
    def test_passes_when_all_sub_modes_invariants_and_ceremony_pass(self):
        report = evaluate_report(_passing_runs(), _passing_ceremony())
        self.assertTrue(report["passed"])
        self.assertTrue(report["search_invariants_passed"])
        self.assertTrue(report["ceremony_passed"])
        for mode in SUB_MODES:
            self.assertGreaterEqual(report["ratios"][mode], 10.0)

    def test_incomplete_timing_or_work_evidence_fails_gate(self):
        mode = SUB_MODES[0]
        for samples in ([1.0] * 4, [True] * 5, [1, 1, 1, 1, float("nan")]):
            with self.subTest(samples=samples):
                runs = _passing_runs()
                runs["native"]["samples_ms"][mode] = samples
                self.assertFalse(evaluate_report(runs, _passing_ceremony())["passed"])
        runs = _passing_runs()
        runs["native"]["work_equivalent"][mode] = "unknown"
        self.assertFalse(evaluate_report(runs, _passing_ceremony())["passed"])

    def test_document_calls_leave_lifecycle_total_unknown(self):
        raw = {"browser_calls": {"JSON.parse": 10}}
        report = evaluate_report(_passing_runs(), {"native": raw, "reference": raw})
        self.assertFalse(report["passed"])
        for lifecycle in report["ceremony"].values():
            for cell in lifecycle.values():
                self.assertEqual(cell, {"native": "unknown", "reference": "unknown", "passed": False})

    def test_single_slow_sub_mode_fails_gate(self):
        runs = _passing_runs()
        runs["native"]["samples_ms"]["search_1000_cold"] = [20.0, 20.0, 20.0, 20.0, 20.0]
        runs["reference"]["samples_ms"]["search_1000_cold"] = [150.0, 150.0, 150.0, 150.0, 150.0]
        report = evaluate_report(runs, _passing_ceremony())
        self.assertFalse(report["sub_modes_passed"]["search_1000_cold"])
        self.assertFalse(report["passed"])

    def test_failed_search_invariant_blocks_pass(self):
        for inv in SEARCH_INVARIANTS:
            runs = _passing_runs()
            runs["native"]["search_invariants"][inv] = False
            report = evaluate_report(runs, _passing_ceremony())
            self.assertFalse(report["search_invariants"][inv])
            self.assertFalse(report["search_invariants_passed"])
            self.assertFalse(report["passed"])

    def test_ceremony_violation_or_unknown_blocks_pass(self):
        cer = _passing_ceremony()
        cer["native"]["lifecycle_totals"]["lifecycle_8"]["serialization"] = 41
        report = evaluate_report(_passing_runs(), cer)
        self.assertFalse(report["ceremony"]["lifecycle_8"]["serialization"]["passed"])
        self.assertFalse(report["passed"])

        cer2 = _passing_ceremony()
        cer2["native"]["lifecycle_totals"]["lifecycle_8"]["budgets"] = None
        report2 = evaluate_report(_passing_runs(), cer2)
        self.assertFalse(report2["ceremony"]["lifecycle_8"]["budgets"]["passed"])
        self.assertFalse(report2["passed"])


if __name__ == "__main__":
    unittest.main()
