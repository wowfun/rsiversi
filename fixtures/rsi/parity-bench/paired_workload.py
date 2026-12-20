"""Paired feature timing benchmark runner for single-mode workloads."""
import sys

from paired_evidence import paired_timing
from process_family import measure_pair


def evaluate_report(name, runs, *, target_ratio=10.0, platform=None):
    browsers = {runs[product].get("browser") for product in ("native", "reference")}
    if len(browsers) != 1 or None in browsers:
        raise ValueError(f"{name} used mismatched browser versions")
    timing = paired_timing(
        {product: runs[product].get("samples_ms") for product in ("native", "reference")},
        5,
        target_ratio,
    )
    equivalent = {
        product: runs[product].get("work_equivalent") is True
        for product in ("native", "reference")
    }
    passed = timing["passed"] and all(equivalent.values())
    return {
        "workload": name.replace("-", "_"),
        "platform": platform or sys.platform,
        "browser": runs["native"]["browser"],
        "target_ratio": target_ratio,
        "median_ms": timing["median_ms"],
        "ratio": timing["ratio"],
        "work_equivalent": equivalent,
        "runs": runs,
        "passed": passed,
    }


def benchmark(name, directory, reference, binary, assets, screenshots):
    runs = measure_pair(name, directory, reference, binary, assets, screenshots, ceremony=False)
    return evaluate_report(name, runs)
