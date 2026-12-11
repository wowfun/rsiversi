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


def sample_median(samples):
    if not isinstance(samples, list) or len(samples) != 5:
        return None
    if not all(type(ms) in (int, float) and isfinite(ms) and ms > 0 for ms in samples):
        return None
    return median(samples)


def evaluate_timings(runs, modes, target_ratio):
    medians, ratios, equivalent, passed = {}, {}, {}, {}
    for mode in modes:
        native = sample_median(runs["native"].get("samples_ms", {}).get(mode))
        reference = sample_median(runs["reference"].get("samples_ms", {}).get(mode))
        medians[mode] = {"native": native, "reference": reference}
        ratios[mode] = reference / native if native and reference else None
        equivalent[mode] = all(
            runs[product].get("work_equivalent", {}).get(mode) is True
            for product in ("native", "reference")
        )
        passed[mode] = equivalent[mode] and ratios[mode] is not None and ratios[mode] >= target_ratio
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
