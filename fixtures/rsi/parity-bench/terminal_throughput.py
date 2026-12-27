"""Paired 1 MiB and 5 MiB live PTY-to-paint throughput."""
from statistics import median
import sys

from suite import FEATURE_RATIO
from paired_evidence import sample_median


def evaluate_report(runs):
    med_1m = {p: sample_median(runs[p].get("samples_1mib_ms")) for p in ("native", "reference")}
    med_5m = {p: sample_median(runs[p].get("samples_5mib_ms")) for p in ("native", "reference")}
    ratio_1m = med_1m["reference"] / med_1m["native"] if all(med_1m.values()) else None
    ratio_5m = med_5m["reference"] / med_5m["native"] if all(med_5m.values()) else None

    screen_equal_1m = runs["native"]["lines_1mib"] == runs["reference"]["lines_1mib"]
    screen_equal_5m = runs["native"]["lines_5mib"] == runs["reference"]["lines_5mib"]


    diagnostics = {}
    drv_1m = {}
    drv_5m = {}
    for product in ("native", "reference"):
        s1 = runs[product].get("driver_write_1mib_ms") or []
        s5 = runs[product].get("driver_write_5mib_ms") or []
        if s1:
            drv_1m[product] = median(s1)
        if s5:
            drv_5m[product] = median(s5)
    if drv_1m:
        diagnostics["driver_write_median_1mib_ms"] = drv_1m
        diagnostics["post_write_overhead_1mib_ms"] = {
            p: max(0.0, med_1m[p] - drv_1m[p]) for p in drv_1m if med_1m[p] is not None
        }
    if drv_5m:
        diagnostics["driver_write_median_5mib_ms"] = drv_5m
        diagnostics["post_write_overhead_5mib_ms"] = {
            p: max(0.0, med_5m[p] - drv_5m[p]) for p in drv_5m if med_5m[p] is not None
        }

    passed = (
        ratio_1m is not None and ratio_1m >= FEATURE_RATIO
        and ratio_5m is not None and ratio_5m >= FEATURE_RATIO
        and screen_equal_1m
        and screen_equal_5m

    )
    return {
        "workload": "terminal_throughput",
        "platform": sys.platform,
        "target_ratio": FEATURE_RATIO,
        "median_1mib_ms": med_1m,
        "ratio_1mib": ratio_1m,
        "screen_equal_1mib": screen_equal_1m,
        "median_5mib_ms": med_5m,
        "ratio_5mib": ratio_5m,
        "screen_equal_5mib": screen_equal_5m,
        "diagnostics": diagnostics,
        "runs": runs,
        "passed": passed,
    }
