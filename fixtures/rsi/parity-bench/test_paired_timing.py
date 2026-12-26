import unittest
from unittest.mock import patch

import paired_workload
import session_storage

from paired_evidence import paired_timing


class PairedTimingTest(unittest.TestCase):
    def test_each_product_must_supply_the_workloads_complete_measured_sample(self):
        for count, target in ((3, 50), (5, 10), (7, 10), (9, 10)):
            samples = {"native": [1] * count, "reference": [target] * count}
            self.assertTrue(paired_timing(samples, count, target)["passed"])
            for product in samples:
                for invalid in ([], samples[product][1:], [0] * count,
                                [float("nan")] * count, [True] * count):
                    with self.subTest(count=count, product=product, invalid=invalid):
                        result = paired_timing({**samples, product: invalid}, count, target)
                        self.assertFalse(result["passed"])
                        self.assertIsNone(result["ratio"])
            self.assertFalse(paired_timing(samples, count, target + 1)["passed"])

    def test_saved_conversation_requires_both_complete_committed_histories(self):
        for mode, metric in (("conversation_open", "open_ms"), ("trajectory_switch", "switch_ms")):
            runs = {product: {metric: [sample] * 7, "turns": 240, "verified_turns": 240}
                    for product, sample in (("native", 1), ("reference", 10))}
            with patch.object(session_storage, "run_pair", return_value=runs):
                def report():
                    return session_storage.benchmark(None, None, None, None, None, timing=mode)

                self.assertTrue(report()["passed"])
                for run in runs.values():
                    for field in ("turns", "verified_turns"):
                        for value in (None, 239, 241):
                            run[field] = value
                            self.assertFalse(report()["passed"])
                        run[field] = 240

    def test_per_side_floor_samples_isolate_transient_host_load_shifts(self):
        paired_runs = {
            "native": {
                "browser": "HeadlessChrome/148.0",
                "work_equivalent": True,
                "samples_ms": [208.5] * 5,
                "floor_samples_ms": [184.1] * 5,
            },
            "reference": {
                "browser": "HeadlessChrome/148.0",
                "work_equivalent": True,
                "samples_ms": [432.3] * 5,
                "floor_samples_ms": [159.6] * 5,
            },
        }
        report = paired_workload.evaluate_report("sidebar-browser", paired_runs)
        self.assertTrue(report["passed"])
        self.assertAlmostEqual(report["blank_adjusted"]["native"], 24.4)
        self.assertAlmostEqual(report["blank_adjusted"]["reference"], 272.7)
        self.assertGreaterEqual(report["blank_adjusted"]["ratio"], 10.0)

        storage_runs = {
            "native": {
                "open_ms": [58.0] * 7,
                "floor_samples_ms": [46.0] * 7,
                "turns": 240,
                "verified_turns": 240,
            },
            "reference": {
                "open_ms": [164.0] * 7,
                "floor_samples_ms": [24.0] * 7,
                "turns": 240,
                "verified_turns": 240,
            },
        }
        with patch.object(session_storage, "run_pair", return_value=storage_runs):
            open_report = session_storage.benchmark(
                None, None, None, None, None, timing="conversation_open"
            )
        self.assertTrue(open_report["passed"])
        self.assertAlmostEqual(open_report["blank_adjusted"]["native"], 12.0)
        self.assertAlmostEqual(open_report["blank_adjusted"]["reference"], 140.0)
        self.assertGreaterEqual(open_report["blank_adjusted"]["ratio"], 10.0)
