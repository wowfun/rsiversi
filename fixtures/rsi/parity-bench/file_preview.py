"""Paired multi-format document preview and diff rendering benchmark plus Lifecycle 6 ceremony check."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from process_family import prepare_home
from paired_evidence import evaluate_lifecycle, evaluate_timings, paired_timing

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


def _run_pass(directory, product, reference_home, reference, binary, assets, report, *, ceremony=False, screenshots=False):
    report.mkdir(parents=True, exist_ok=True)
    args = [
        "node",
        str(directory / "file-preview.mjs"),
        product,
        str(reference_home),
        str(reference),
        str(binary),
        str(assets),
        str(report.resolve()),
    ]
    if ceremony:
        args.append("--ceremony")
    if screenshots:
        args.append("--screenshots")
    subprocess.run(args, check=True)
    filename = "ceremony.json" if ceremony else "result.json"
    result = json.loads((report / filename).read_text(encoding="utf-8"))
    if not ceremony:
        result["diff_rows"] = json.loads((reference_home / "diff-rows.json").read_text(encoding="utf-8"))
    return result


def evaluate_report(runs, ceremony_runs, *, target_ratio=10.0, platform=None):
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
    ceremony_checks, ceremony_passed = evaluate_lifecycle(ceremony_runs, "lifecycle_6")

    passed = all(sub_modes_passed.values()) and ceremony_passed
    return {
        "workload": "file_preview",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "first_view": first_view,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "ceremony": ceremony_checks,
        "ceremony_passed": ceremony_passed,
        "runs": runs,
        "ceremony_runs": ceremony_runs,
        "passed": passed,
    }


def benchmark(directory, reference, binary, assets, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-fp-", ignore_cleanup_errors=True) as temporary:
        root = Path(temporary)
        runs = {}
        ceremony_runs = {}
        for product in ("native", "reference"):
            ref_home = root / f"{product}-home"
            ref_home.mkdir()
            prepare_home(ref_home)
            report = (screenshots or root) / product
            runs[product] = _run_pass(
                directory, product, ref_home, reference, binary, assets, report,
                ceremony=False, screenshots=bool(screenshots),
            )
            ceremony_home = root / f"{product}-ceremony-home"
            ceremony_home.mkdir()
            prepare_home(ceremony_home)
            ceremony_runs[product] = _run_pass(
                directory, product, ceremony_home, reference, binary, assets, report,
                ceremony=True, screenshots=False,
            )
    return evaluate_report(runs, ceremony_runs)
