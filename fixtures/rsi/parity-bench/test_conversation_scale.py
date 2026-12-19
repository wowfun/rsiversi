import unittest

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


class ConversationScaleEvaluationTests(unittest.TestCase):
    def test_passes_when_all_sub_modes_pass(self):
        report = evaluate_report(_passing_runs())
        self.assertTrue(report["passed"])
        self.assertNotIn("ceremony", report)
        self.assertTrue(all(report["sub_modes_passed"].values()))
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

    def test_single_slow_sub_mode_fails_overall_gate(self):
        runs = _passing_runs()
        runs["native"]["samples_ms"]["fold_verbose"] = [10.0, 10.0, 10.0, 10.0, 10.0]
        runs["reference"]["samples_ms"]["fold_verbose"] = [95.0, 95.0, 95.0, 95.0, 95.0]
        report = evaluate_report(runs)
        self.assertFalse(report["sub_modes_passed"]["fold_verbose"])
        self.assertFalse(report["passed"])

    def test_work_equivalence_mismatch_fails_gate(self):
        runs = _passing_runs()
        runs["native"]["work_equivalent"]["stream_100k"] = False
        report = evaluate_report(runs)
        self.assertFalse(report["work_equivalent"]["stream_100k"])
        self.assertFalse(report["passed"])

if __name__ == "__main__":
    unittest.main()
