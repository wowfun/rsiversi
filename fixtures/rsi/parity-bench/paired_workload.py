"""Paired feature timing benchmark runner for single-mode workloads."""
import sys

from suite import FEATURE_RATIO, RESIDUAL_MS
from paired_evidence import residuals, paired_timing
from process_family import measure_pair


def evaluate_report(name, runs, *, target_ratio=FEATURE_RATIO, platform=None):
    browsers = {runs[product].get("browser") for product in ("native", "reference")}
    if len(browsers) != 1 or None in browsers:
        raise ValueError(f"{name} used mismatched browser versions")
    rounds = 5
    timing = paired_timing(
        {product: runs[product].get("samples_ms") for product in ("native", "reference")},
        rounds,
        target_ratio,
    )
    if name in ("settings-and-plugins", "schedule-crud"):
        observed = runs["reference"].get("checks")
        complete = isinstance(observed, list) and len(observed) == rounds
        equivalent = {"reference": complete, "native": complete and runs["native"].get("checks") == observed}
    else:
        equivalent = {product: run.get("work_equivalent") is True for product, run in runs.items()}
    report = {
        "workload": name.replace("-", "_"),
        "platform": platform or sys.platform,
        "browser": runs["native"]["browser"],
        "target_ratio": target_ratio,
        "median_ms": timing["median_ms"],
        "ratio": timing["ratio"],
        "work_equivalent": equivalent,
        "runs": runs,
    }
    adjusted = residuals(timing["median_ms"], {side: run.get("floor_samples_ms") for side, run in runs.items()},
                         rounds, target_ratio, RESIDUAL_MS[name])
    report["blank_adjusted"] = adjusted
    report["passed"] = adjusted["passed"] and all(equivalent.values())
    return report


def benchmark(name, directory, reference, binary, assets, screenshots):
    runs = measure_pair(name, directory, reference, binary, assets, screenshots, ceremony=False)
    return evaluate_report(name, runs)
