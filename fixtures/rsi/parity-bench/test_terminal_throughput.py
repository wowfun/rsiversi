import unittest

from paired_evidence import CEREMONY_CATEGORIES
from terminal_throughput import evaluate_report


class TerminalThroughputEvidenceTests(unittest.TestCase):
    def test_browser_calls_cannot_certify_terminal_lifecycle(self):
        runs = {
            product: {
                "samples_1mib_ms": [ms] * 5, "samples_5mib_ms": [ms] * 5,
                "lines_1mib": ["one"], "lines_5mib": ["five"],
            }
            for product, ms in (("native", 1), ("reference", 12))
        }
        observations = {
            product: {"browser_calls": {"JSON.parse": 1}} for product in runs
        }
        report = evaluate_report(runs, observations)
        self.assertEqual(report["ratio_1mib"], 12)
        self.assertEqual(report["ceremony"]["counting"]["native"], "unknown")
        self.assertFalse(report["passed"])

        for observation in observations.values():
            observation["lifecycle_totals"] = {"terminal": dict.fromkeys(CEREMONY_CATEGORIES, 0)}
        self.assertTrue(evaluate_report(runs, observations)["passed"])
        runs["native"]["samples_5mib_ms"].pop()
        incomplete = evaluate_report(runs, observations)
        self.assertIsNone(incomplete["ratio_5mib"])
        self.assertFalse(incomplete["passed"])
