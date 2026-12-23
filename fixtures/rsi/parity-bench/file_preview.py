"""Paired multi-format document preview and diff rendering benchmark."""
import sys

from paired_evidence import blank_adjusted, evaluate_timings, paired_timing, sample_median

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


def evaluate_report(runs, *, target_ratio=10.0, platform=None):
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

    has_floors = all(isinstance(runs.get(product, {}).get("floor_samples_ms"), dict)
                     for product in ("native", "reference"))
    adjusted_modes = None
    if has_floors:
        adjusted_modes = {}
        for mode in SUB_MODES:
            floor_native = sample_median(runs["native"]["floor_samples_ms"].get(mode), 5)
            floor_reference = sample_median(runs["reference"]["floor_samples_ms"].get(mode), 5)
            n_raw = medians_ms[mode]["native"]
            r_raw = medians_ms[mode]["reference"]
            if None not in (floor_native, floor_reference, n_raw, r_raw):
                n_adj = n_raw - floor_native
                r_adj = r_raw - floor_reference
                ratio = r_adj / n_adj if min(n_adj, r_adj) > 0 else None
                adj = {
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
                adj = blank_adjusted(n_raw, r_raw, None, target_ratio)
            adjusted_modes[mode] = adj
            sub_modes_passed[mode] = work_equivalent[mode] and adj["passed"]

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
    if adjusted_modes is not None:
        report["blank_adjusted"] = adjusted_modes
    report["passed"] = passed
    return report
