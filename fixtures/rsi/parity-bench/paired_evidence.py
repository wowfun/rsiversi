"""Evaluate timing samples and full-lifecycle counts for paired workloads."""

from math import isfinite
from statistics import median, quantiles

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


def valid_duration(ms):
    return type(ms) in (int, float) and isfinite(ms) and ms > 0


def sample_median(samples, count=5):
    if not isinstance(samples, list) or len(samples) != count:
        return None
    if not all(valid_duration(ms) for ms in samples):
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


def floor_noise(samples):
    center = median(samples)
    q1, _, q3 = quantiles(samples, n=4, method="inclusive")
    return max(q3 - q1, median(abs(x - center) for x in samples))


def residuals(values, floors, count, target_ratio, ceiling, statistic=median):
    """Preserve signed measurements and report why a ratio cannot establish a pass."""
    sides = ("native", "reference")
    if any(values.get(side) is None or sample_median(floors.get(side), count) is None for side in sides):
        return {"status": "missing_samples", "passed": False, "ratio": None}
    noise = {side: floor_noise(floors[side]) for side in sides}
    blanks = {side: statistic(floors[side]) for side in sides}
    native, reference = (values[side] - blanks[side] for side in sides)
    ratio = reference / native if native > 0 and reference > 0 else None
    if ratio is not None and not isfinite(ratio):
        ratio = None
    if reference <= 3 * noise["reference"]:
        status = "measurement_unstable"
    elif native > ceiling:
        status = "over_ceiling"
    elif native <= noise["native"]:
        status = "below_noise"
    elif ratio is not None and ratio >= target_ratio:
        status = "passed"
    else:
        status = "below_target"
    return {"blank_native": blanks["native"], "blank_reference": blanks["reference"],
            "native": native, "reference": reference, "noise": noise, "ratio": ratio,
            "target_ratio": target_ratio, "ceiling": ceiling, "status": status,
            "passed": status in ("passed", "below_noise")}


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


def observation(value):
    if not isinstance(value, dict):
        return "unknown", None
    count, coverage = value.get("count"), value.get("coverage")
    if type(count) is not int or count < 0 or not isinstance(coverage, dict):
        return "unknown", None
    for key in ("expected_realms", "observed_realms", "missing_realms", "out_of_scope"):
        items = coverage.get(key)
        if not isinstance(items, list) or not all(isinstance(item, str) and item for item in items):
            return "unknown", None
        if len(set(items)) != len(items):
            return "unknown", None
    expected = set(coverage["expected_realms"])
    if coverage["missing_realms"] or set(coverage["observed_realms"]) != expected:
        return "unknown", None
    layers = {label.partition(":")[0] for label in expected}
    if not {"host", "document"} <= layers <= {"host", "document", "frame", "worker"}:
        return "unknown", None
    return count, layers


def evaluate_lifecycle(runs, lifecycle):
    cells = {}
    for category in CEREMONY_CATEGORIES:
        def measured(product):
            row = runs.get(product, {}).get("lifecycle_totals", {}).get(lifecycle, {})
            return observation(row.get(category))
        native, left = measured("native")
        reference, right = measured("reference")
        if left and right and not (left <= right):
            native = reference = "unknown"
        passed = native != "unknown" and reference != "unknown" and native <= reference
        cells[category] = {"native": native, "reference": reference, "passed": passed}
    return cells, all(cell["passed"] for cell in cells.values())
