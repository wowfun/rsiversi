"""Paired feature timing benchmark runner for single-mode workloads."""
import sys

from paired_evidence import blank_adjusted, paired_timing, sample_median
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
    if all("floor_samples_ms" in runs[product] for product in ("native", "reference")):
        floor_native = sample_median(runs["native"].get("floor_samples_ms"), 5)
        floor_reference = sample_median(runs["reference"].get("floor_samples_ms"), 5)
        n_raw = timing["median_ms"]["native"]
        r_raw = timing["median_ms"]["reference"]
        if None not in (floor_native, floor_reference, n_raw, r_raw):
            n_adj = n_raw - floor_native
            r_adj = r_raw - floor_reference
            ratio = r_adj / n_adj if min(n_adj, r_adj) > 0 else None
            adjusted = {
                "blank": min(floor_native, floor_reference),
                "blank_native": floor_native,
                "blank_reference": floor_reference,
                "native": n_adj,
                "reference": r_adj,
                "ratio": ratio,
                "target_ratio": target_ratio,
                "passed": ratio is not None and ratio >= target_ratio,
            }
        else:
            adjusted = blank_adjusted(n_raw, r_raw, None, target_ratio)
        report["blank_adjusted"] = adjusted
        passed = adjusted["passed"] and all(equivalent.values())
    report["passed"] = passed
    return report


def benchmark(name, directory, reference, binary, assets, screenshots):
    runs = measure_pair(name, directory, reference, binary, assets, screenshots, ceremony=False)
    return evaluate_report(name, runs)
