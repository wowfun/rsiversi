import unittest

from terminal_throughput import evaluate_report


class TerminalThroughputEvidenceTests(unittest.TestCase):
    def test_timing_requires_both_sizes_and_equivalent_output(self):
        runs = {
            product: {
                "samples_1mib_ms": [ms] * 5, "samples_5mib_ms": [ms] * 5,
                "lines_1mib": ["one"], "lines_5mib": ["five"],
            }
            for product, ms in (("native", 1), ("reference", 12))
        }
        self.assertTrue(evaluate_report(runs)["passed"])
        runs["native"]["lines_5mib"] = ["other"]
        self.assertFalse(evaluate_report(runs)["passed"])
        runs["native"]["lines_5mib"] = ["five"]
        runs["native"]["samples_5mib_ms"].pop()
        incomplete = evaluate_report(runs)
        self.assertIsNone(incomplete["ratio_5mib"])
        self.assertFalse(incomplete["passed"])
