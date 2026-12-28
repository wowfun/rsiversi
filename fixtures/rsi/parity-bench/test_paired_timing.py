import unittest
from unittest.mock import patch

import paired_workload
import session_storage

from paired_evidence import paired_timing, residuals


class PairedTimingTest(unittest.TestCase):
    def test_paired_features_require_matching_results_for_every_round(self):
        for name, checks in (
            ("cold-boot", ["Default workspace"] * 5),
            ("attachment-upload", [f"upload-{n}.png" for n in range(5)]),
            ("sidebar-browser", [f"BROWSER_PAGE_ROUND_{n}-15" for n in range(5)]),
            ("settings-and-plugins", [{"timeout_ms": 46000 + n * 1000} for n in range(5)]),
            ("schedule-crud", [{"target": "new_once", "once": True, "remaining": 0}] * 5),
        ):
            runs = {
                side: {"browser": "Chromium", "work_equivalent": True, "samples_ms": [value] * 5,
                       "floor_samples_ms": [1] * 5, "checks": checks}
                for side, value in (("native", 2), ("reference", 12))
            }
            with self.subTest(name=name):
                self.assertTrue(paired_workload.evaluate_report(name, runs)["passed"])
                runs["native"]["checks"] = checks[:-1] + [{"unexpected": True}]
                self.assertFalse(paired_workload.evaluate_report(name, runs)["passed"])
                for missing in (checks[1:], [None] * 5):
                    for run in runs.values():
                        run["checks"] = missing
                    self.assertFalse(paired_workload.evaluate_report(name, runs)["passed"])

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
            for run in runs.values():
                run["floor_samples_ms"] = [0.1] * 7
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
                "checks": ["result"] * 5,
                "samples_ms": [208.5] * 5,
                "floor_samples_ms": [184.1] * 5,
            },
            "reference": {
                "browser": "HeadlessChrome/148.0",
                "checks": ["result"] * 5,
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

    def test_desktop_cold_uses_median_floor_for_each_engine(self):
        from cold_workflow import evaluate_desktop_cold

        runs = {
            "native": [
                {"times": {"settled": 2337.5, "durable": 2357.1, "driver": 2266.4},
                 "durable": {"source": "session/history", "terminal_seq": 23, "reopened": True}},
                {"times": {"settled": 2337.5, "durable": 2356.2, "driver": 2341.0},
                 "durable": {"source": "session/history", "terminal_seq": 23, "reopened": True}},
                {"times": {"settled": 2287.2, "durable": 2306.7, "driver": 2259.8},
                 "durable": {"source": "session/history", "terminal_seq": 23, "reopened": True}},
            ],
            "reference": [
                {"times": {"settled": 4875.9, "durable": 4897.0, "driver": 1008.6},
                 "durable": {"source": "session.export", "status": 200, "type": "application/zip", "reopened": True}},
                {"times": {"settled": 4930.2, "durable": 4951.0, "driver": 1043.1},
                 "durable": {"source": "session.export", "status": 200, "type": "application/zip", "reopened": True}},
                {"times": {"settled": 4805.8, "durable": 4821.3, "driver": 931.8},
                 "durable": {"source": "session.export", "status": 200, "type": "application/zip", "reopened": True}},
            ],
        }
        for samples in runs.values():
            for run in samples:
                run["times"]["driver_settled"] = run["times"]["driver"] - 10
        report = evaluate_desktop_cold(runs)
        self.assertTrue(report["driver_ordered"])
        self.assertFalse(report["passed"])
        self.assertEqual(report["blank_adjusted"]["durable"]["status"], "over_ceiling")
        self.assertAlmostEqual(report["blank_adjusted"]["settled"]["native"], 81.1)
        self.assertAlmostEqual(report["blank_adjusted"]["durable"]["native"], 89.8)
        self.assertLess(report["blank_adjusted"]["durable"]["ratio"], 50.0)

    def test_blank_endpoints_must_be_present_and_ordered_in_every_desktop_sample(self):
        from cold_workflow import evaluate_desktop_cold

        runs = {
            "native": [{"times": {"settled": 3, "durable": 4, "driver_settled": 2, "driver": 3},
                        "durable": {"source": "session/history", "terminal_seq": 5, "reopened": True}}
                       for _ in range(3)],
            "reference": [{"times": {"settled": 105, "durable": 106, "driver_settled": 3, "driver": 4},
                           "durable": {"source": "session.export", "status": 200,
                                       "type": "application/zip", "reopened": True}}
                          for _ in range(3)],
        }
        self.assertTrue(evaluate_desktop_cold(runs)["passed"])
        sample = runs["reference"][2]["times"]
        sample["driver_settled"] = 5
        self.assertFalse(evaluate_desktop_cold(runs)["driver_ordered"])
        self.assertFalse(evaluate_desktop_cold(runs)["passed"])
        del sample["driver_settled"]
        report = evaluate_desktop_cold(runs)
        self.assertEqual(report["blank_adjusted"]["settled"]["status"], "missing_samples")
        self.assertFalse(report["passed"])

    def test_absolute_and_noise_bounds_apply_even_with_large_raw_ratio(self):
        def compare(native, reference, blank):
            return residuals(dict(native=native, reference=reference), dict(native=blank, reference=blank), 5, 10, 35)
        floors = [8, 9, 10, 11, 40]
        self.assertEqual(compare(11, 16, floors)["status"], "measurement_unstable")
        self.assertEqual(compare(12, 17, floors)["status"], "below_noise")
        self.assertEqual(compare(13, 39, floors)["status"], "below_target")
        self.assertEqual(compare(46, 999, floors)["status"], "over_ceiling")
        self.assertTrue(compare(45, 360, floors)["passed"])
        self.assertFalse(compare(11, 100, floors[:-1])["passed"])
