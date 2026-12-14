import unittest
from unittest.mock import patch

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
