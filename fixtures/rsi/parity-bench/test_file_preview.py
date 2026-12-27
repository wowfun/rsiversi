import unittest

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
        run["floor_samples_ms"] = {mode: [0.01]*5 for mode in SUB_MODES}
        run["diff_rows"] = {
            "unified_diff": [["-", 1, "old"], ["+", 1, "new"], ["+", 2, "extra"]],
            "split_diff": [[[1, "old"], [1, "new"]], [None, [2, "extra"]]],
        }
        run["first_view_ms"] = {key: run["samples_ms"][key][:] for key in run["diff_rows"]}
    return runs


class FilePreviewGateTest(unittest.TestCase):
    def test_all_sub_modes_pass(self):
        runs = _passing_inputs()
        report = evaluate_report(runs, platform="linux")
        self.assertTrue(report["passed"])
        self.assertNotIn("ceremony", report)
        for mode in SUB_MODES:
            self.assertTrue(report["sub_modes_passed"][mode])
            self.assertGreaterEqual(report["ratios"][mode], 10.0)

    def test_single_sub_mode_below_10x_fails_whole_gate(self):
        for mode in ("csv", "docx", "pptx", "html", "png"):
            with self.subTest(mode=mode):
                runs = _passing_inputs()
                runs["native"]["samples_ms"][mode] = [10.0] * 5
                runs["reference"]["samples_ms"][mode] = [99.0] * 5
                report = evaluate_report(runs, platform="linux")
                self.assertFalse(report["sub_modes_passed"][mode])
                self.assertFalse(report["passed"])

    def test_work_equivalence_failure_fails_whole_gate(self):
        runs = _passing_inputs()
        runs["native"]["work_equivalent"]["pdf"] = False
        report = evaluate_report(runs, platform="linux")
        self.assertFalse(report["sub_modes_passed"]["pdf"])
        self.assertFalse(report["passed"])

    def test_same_lines_in_different_split_pairs_do_not_pass(self):
        runs = _passing_inputs()
        runs["native"]["diff_rows"]["split_diff"] = [[None, [1, "new"]], [[1, "old"], [2, "extra"]]]
        report = evaluate_report(runs)
        self.assertFalse(report["work_equivalent"]["split_diff"])
        self.assertFalse(report["sub_modes_passed"]["split_diff"])
        self.assertTrue(report["sub_modes_passed"]["unified_diff"])
        self.assertFalse(report["passed"])

    def test_line_numbers_and_last_page_are_part_of_the_work(self):
        for rows in ([["-", 9, "old"], ["+", 1, "new"], ["+", 2, "extra"]],
                     [["-", 1, "old"], ["+", 1, "new"]], []):
            with self.subTest(rows=rows):
                runs = _passing_inputs()
                runs["native"]["diff_rows"]["unified_diff"] = rows
                report = evaluate_report(runs)
                self.assertFalse(report["work_equivalent"]["unified_diff"])
                self.assertFalse(report["passed"])

    def test_absent_work_on_both_sides_is_not_equivalent(self):
        runs = _passing_inputs()
        for run in runs.values():
            del run["diff_rows"]
        self.assertFalse(evaluate_report(runs)["passed"])

    def test_fast_first_view_cannot_replace_whole_diff(self):
        for samples in ([40] * 5, [4] * 4):
            with self.subTest(samples=samples):
                runs = _passing_inputs()
                runs["native"]["samples_ms"]["split_diff"] = samples
                report = evaluate_report(runs)
                self.assertGreater(report["first_view"]["split_diff"]["ratio"], 10)
                self.assertFalse(report["sub_modes_passed"]["split_diff"])
                self.assertNotIn("diff_rows", report["runs"]["native"])
                self.assertEqual(report["runs"]["native"]["diff_row_counts"]["split_diff"], 2)
                self.assertFalse(report["passed"])

    def test_missing_samples_fails_closed(self):
        runs = _passing_inputs()
        runs["native"]["samples_ms"]["split_diff"] = []
        report = evaluate_report(runs, platform="linux")
        self.assertFalse(report["sub_modes_passed"]["split_diff"])
        self.assertFalse(report["passed"])

    def test_floor_samples_gate_blank_adjusted_ratio(self):
        runs = _passing_inputs()
        for side in ("native", "reference"):
            runs[side]["floor_samples_ms"] = {mode: [1.0] * 5 for mode in SUB_MODES}
        runs["native"]["samples_ms"]["png"] = [14.0] * 5
        runs["reference"]["samples_ms"]["png"] = [40.0] * 5
        runs["native"]["floor_samples_ms"]["png"] = [11.5] * 5
        runs["reference"]["floor_samples_ms"]["png"] = [12.0] * 5
        report = evaluate_report(runs, platform="linux")
        self.assertTrue(report["sub_modes_passed"]["png"])
        self.assertGreaterEqual(report["blank_adjusted"]["png"]["ratio"], 10.0)
        self.assertTrue(report["passed"])


if __name__ == "__main__":
    unittest.main()
