"""Paired multi-format document preview and diff rendering benchmark."""
import sys

from suite import FEATURE_RATIO, RESIDUAL_MS
from paired_evidence import residuals, evaluate_timings, paired_timing

SUB_MODES = (
    "unified_diff",
    "split_diff",
    "pdf",
    "xlsx",
    "csv",
    "docx",
    "pptx",
    "markdown",
    "code",
    "html",
    "png",
)


def evaluate_report(runs, *, target_ratio=FEATURE_RATIO, platform=None):
    medians_ms, ratios, work_equivalent, sub_modes_passed = evaluate_timings(runs, SUB_MODES, target_ratio)
    runs = {name: dict(run) for name, run in runs.items()}
    rows = {name: run.pop("diff_rows", {}) for name, run in runs.items()}
    for name, run in runs.items():
        run["diff_row_counts"] = {mode: len(lines) for mode, lines in rows[name].items()}
    first_view = {}
    for mode in ("unified_diff", "split_diff"):
        native = rows["native"].get(mode)
        same = bool(native) and native == rows["reference"].get(mode)
        work_equivalent[mode] &= same
        sub_modes_passed[mode] &= same
        timing = paired_timing({name: run.get("first_view_ms", {}).get(mode) for name, run in runs.items()},
                               5, target_ratio)
        first_view[mode] = {"median_ms": timing["median_ms"], "ratio": timing["ratio"]}

    adjusted_modes = {}
    for mode in SUB_MODES:
        floors = {side: run.get("floor_samples_ms", {}).get(mode) for side, run in runs.items()}
        adjusted_modes[mode] = residuals(medians_ms[mode], floors, 5, target_ratio, RESIDUAL_MS["file-preview"])
        sub_modes_passed[mode] = work_equivalent[mode] and adjusted_modes[mode]["passed"]

    passed = all(sub_modes_passed.values())
    report = {
        "workload": "file_preview",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "first_view": first_view,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "runs": runs,
    }
    report["blank_adjusted"] = adjusted_modes
    report["passed"] = passed
    return report
