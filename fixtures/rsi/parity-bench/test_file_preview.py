import unittest

from paired_evidence import CEREMONY_CATEGORIES
from file_preview import SUB_MODES, evaluate_report


def _passing_inputs():
    runs = {
        "native": {
            "samples_ms": {mode: [4.0, 4.2, 4.1, 4.3, 4.0] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
        },
        "reference": {
            "samples_ms": {mode: [55.0, 60.0, 58.0, 61.0, 57.0] for mode in SUB_MODES},
            "work_equivalent": {mode: True for mode in SUB_MODES},
        },
    }
    ceremony_runs = {
        "native": {"lifecycle_totals": {"lifecycle_6": {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 5 for cat in CEREMONY_CATEGORIES}}},
        "reference": {"lifecycle_totals": {"lifecycle_6": {cat: 0 if cat in ("locking", "fingerprinting", "hashing", "verification") else 20 for cat in CEREMONY_CATEGORIES}}},
    }
    return runs, ceremony_runs


class FilePreviewGateTest(unittest.TestCase):
    def test_all_sub_modes_and_ceremony_pass(self):
        runs, ceremony_runs = _passing_inputs()
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertTrue(report["passed"])
        self.assertTrue(report["ceremony_passed"])
        for mode in SUB_MODES:
            self.assertTrue(report["sub_modes_passed"][mode])
            self.assertGreaterEqual(report["ratios"][mode], 10.0)

    def test_single_sub_mode_below_10x_fails_whole_gate(self):
        for mode in ("csv", "docx", "pptx", "html", "png"):
            with self.subTest(mode=mode):
                runs, ceremony_runs = _passing_inputs()
                runs["native"]["samples_ms"][mode] = [10.0] * 5
                runs["reference"]["samples_ms"][mode] = [99.0] * 5
                report = evaluate_report(runs, ceremony_runs, platform="linux")
                self.assertFalse(report["sub_modes_passed"][mode])
                self.assertFalse(report["passed"])

    def test_work_equivalence_failure_fails_whole_gate(self):
        runs, ceremony_runs = _passing_inputs()
        runs["native"]["work_equivalent"]["pdf"] = False
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertFalse(report["sub_modes_passed"]["pdf"])
        self.assertFalse(report["passed"])

    def test_ceremony_nonzero_when_reference_zero_fails(self):
        runs, ceremony_runs = _passing_inputs()
        ceremony_runs["native"]["lifecycle_totals"]["lifecycle_6"]["locking"] = 1
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertFalse(report["ceremony"]["locking"]["passed"])
        self.assertFalse(report["ceremony_passed"])
        self.assertFalse(report["passed"])

    def test_ceremony_above_reference_fails(self):
        runs, ceremony_runs = _passing_inputs()
        ceremony_runs["native"]["lifecycle_totals"]["lifecycle_6"]["serialization"] = 21
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertFalse(report["ceremony"]["serialization"]["passed"])
        self.assertFalse(report["ceremony_passed"])
        self.assertFalse(report["passed"])

    def test_document_only_legacy_counters_cannot_certify_a_lifecycle(self):
        runs, _ = _passing_inputs()
        old = {"ceremony": {category: 0 for category in CEREMONY_CATEGORIES}}
        report = evaluate_report(runs, {"native": old, "reference": old})
        self.assertFalse(report["passed"])
        self.assertEqual(report["ceremony"]["verification"]["native"], "unknown")

    def test_missing_samples_fails_closed(self):
        runs, ceremony_runs = _passing_inputs()
        runs["native"]["samples_ms"]["split_diff"] = []
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertFalse(report["sub_modes_passed"]["split_diff"])
        self.assertFalse(report["passed"])


if __name__ == "__main__":
    unittest.main()
