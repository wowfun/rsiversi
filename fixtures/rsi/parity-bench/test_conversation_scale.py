import unittest

from paired_evidence import CEREMONY_CATEGORIES
from conversation_scale import SUB_MODES, evaluate_report


def _passing_runs():
    return {
        "native": {
            "samples_ms": {mode: [4.0, 4.1, 4.2, 4.0, 4.3] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
        },
        "reference": {
            "samples_ms": {mode: [60.0, 62.0, 65.0, 61.0, 64.0] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
        },
    }


def _passing_ceremony():
    n_grid = {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 5 for cat in CEREMONY_CATEGORIES}
    r_grid = {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 25 for cat in CEREMONY_CATEGORIES}
    return {
        "native": {"lifecycle_totals": {"lifecycle_3": dict(n_grid), "lifecycle_4": dict(n_grid)}},
        "reference": {"lifecycle_totals": {"lifecycle_3": dict(r_grid), "lifecycle_4": dict(r_grid)}},
    }


class ConversationScaleEvaluationTests(unittest.TestCase):
    def test_passes_when_all_sub_modes_and_lifecycles_pass(self):
        report = evaluate_report(_passing_runs(), _passing_ceremony())
        self.assertTrue(report["passed"])
        self.assertTrue(report["ceremony_passed"])
        self.assertTrue(all(report["sub_modes_passed"].values()))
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

    def test_single_slow_sub_mode_fails_overall_gate(self):
        runs = _passing_runs()
        runs["native"]["samples_ms"]["fold_verbose"] = [10.0, 10.0, 10.0, 10.0, 10.0]
        runs["reference"]["samples_ms"]["fold_verbose"] = [95.0, 95.0, 95.0, 95.0, 95.0]
        report = evaluate_report(runs, _passing_ceremony())
        self.assertFalse(report["sub_modes_passed"]["fold_verbose"])
        self.assertFalse(report["passed"])

    def test_work_equivalence_mismatch_fails_gate(self):
        runs = _passing_runs()
        runs["native"]["work_equivalent"]["stream_100k"] = False
        report = evaluate_report(runs, _passing_ceremony())
        self.assertFalse(report["work_equivalent"]["stream_100k"])
        self.assertFalse(report["passed"])

    def test_zero_reference_ceremony_rejects_nonzero_native(self):
        cer = _passing_ceremony()
        cer["native"]["lifecycle_totals"]["lifecycle_4"]["locking"] = 1
        report = evaluate_report(_passing_runs(), cer)
        self.assertFalse(report["ceremony"]["lifecycle_4"]["locking"]["passed"])
        self.assertFalse(report["ceremony_passed"])
        self.assertFalse(report["passed"])

    def test_unknown_ceremony_cell_fails_gate(self):
        cer = _passing_ceremony()
        cer["native"]["lifecycle_totals"]["lifecycle_3"]["encoding"] = "unknown"
        report = evaluate_report(_passing_runs(), cer)
        self.assertFalse(report["ceremony"]["lifecycle_3"]["encoding"]["passed"])
        self.assertFalse(report["passed"])


if __name__ == "__main__":
    unittest.main()
