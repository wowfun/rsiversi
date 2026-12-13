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
    for run in runs.values():
        run["diff_rows"] = {
            "unified_diff": [["-", 1, "old"], ["+", 1, "new"], ["+", 2, "extra"]],
            "split_diff": [[[1, "old"], [1, "new"]], [None, [2, "extra"]]],
        }
        run["first_view_ms"] = {key: run["samples_ms"][key][:] for key in run["diff_rows"]}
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

    def test_same_lines_in_different_split_pairs_do_not_pass(self):
        runs, ceremony = _passing_inputs()
        runs["native"]["diff_rows"]["split_diff"] = [[None, [1, "new"]], [[1, "old"], [2, "extra"]]]
        report = evaluate_report(runs, ceremony)
        self.assertFalse(report["work_equivalent"]["split_diff"])
        self.assertFalse(report["sub_modes_passed"]["split_diff"])
        self.assertTrue(report["sub_modes_passed"]["unified_diff"])
        self.assertFalse(report["passed"])

    def test_line_numbers_and_last_page_are_part_of_the_work(self):
        for rows in ([["-", 9, "old"], ["+", 1, "new"], ["+", 2, "extra"]],
                     [["-", 1, "old"], ["+", 1, "new"]], []):
            with self.subTest(rows=rows):
                runs, ceremony = _passing_inputs()
                runs["native"]["diff_rows"]["unified_diff"] = rows
                report = evaluate_report(runs, ceremony)
                self.assertFalse(report["work_equivalent"]["unified_diff"])
                self.assertFalse(report["passed"])

    def test_absent_work_on_both_sides_is_not_equivalent(self):
        runs, ceremony = _passing_inputs()
        for run in runs.values():
            del run["diff_rows"]
        self.assertFalse(evaluate_report(runs, ceremony)["passed"])

    def test_fast_first_view_cannot_replace_whole_diff(self):
        for samples in ([40] * 5, [4] * 4):
            with self.subTest(samples=samples):
                runs, ceremony = _passing_inputs()
                runs["native"]["samples_ms"]["split_diff"] = samples
                report = evaluate_report(runs, ceremony)
                self.assertGreater(report["first_view"]["split_diff"]["ratio"], 10)
                self.assertFalse(report["sub_modes_passed"]["split_diff"])
                self.assertNotIn("diff_rows", report["runs"]["native"])
                self.assertEqual(report["runs"]["native"]["diff_row_counts"]["split_diff"], 2)
                self.assertFalse(report["passed"])

    def test_missing_samples_fails_closed(self):
        runs, ceremony_runs = _passing_inputs()
        runs["native"]["samples_ms"]["split_diff"] = []
        report = evaluate_report(runs, ceremony_runs, platform="linux")
        self.assertFalse(report["sub_modes_passed"]["split_diff"])
        self.assertFalse(report["passed"])


if __name__ == "__main__":
    unittest.main()
