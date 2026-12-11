"""Evaluate timing samples and full-lifecycle counts for paired workloads."""

from math import isfinite
from statistics import median

CEREMONY_CATEGORIES = (
    "locking",
    "fingerprinting",
    "hashing",
    "serialization",
    "encoding",
    "verification",
    "counting",
    "budgets",
)


def sample_median(samples, count=5):
    if not isinstance(samples, list) or len(samples) != count:
        return None
    if not all(type(ms) in (int, float) and isfinite(ms) and ms > 0 for ms in samples):
        return None
    return median(samples)


def paired_timing(samples, count, target_ratio):
    medians = {name: sample_median(samples.get(name), count) for name in ("native", "reference")}
    native, reference = medians["native"], medians["reference"]
    ratio = reference / native if native and reference else None
    if ratio is not None and not isfinite(ratio):
        ratio = None
    return {"median_ms": medians, "ratio": ratio, "target_ratio": target_ratio,
            "passed": ratio is not None and ratio >= target_ratio}


def evaluate_timings(runs, modes, target_ratio):
    medians, ratios, equivalent, passed = {}, {}, {}, {}
    for mode in modes:
        timing = paired_timing({name: run.get("samples_ms", {}).get(mode) for name, run in runs.items()},
                               5, target_ratio)
        medians[mode], ratios[mode] = timing["median_ms"], timing["ratio"]
        equivalent[mode] = all(
            runs[product].get("work_equivalent", {}).get(mode) is True
            for product in ("native", "reference")
        )
        passed[mode] = equivalent[mode] and timing["passed"]
    return medians, ratios, equivalent, passed


def evaluate_lifecycle(runs, lifecycle):
    cells = {}
    for category in CEREMONY_CATEGORIES:
        counts = {}
        for product in ("native", "reference"):
            value = runs[product].get("lifecycle_totals", {}).get(lifecycle, {}).get(category)
            counts[product] = value if type(value) is int and value >= 0 else "unknown"
        native, reference = counts["native"], counts["reference"]
        counts["passed"] = native != "unknown" and reference != "unknown" and native <= reference
        cells[category] = counts
    return cells, all(cell["passed"] for cell in cells.values())
