import unittest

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
