"""Paired 200-turn/500k process folding and 100k live streaming benchmark plus Lifecycles 3 & 4 ceremony."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from process_family import prepare_home
from paired_evidence import evaluate_lifecycle, evaluate_timings

SUB_MODES = (
    "fold_compact",
    "fold_standard",
    "fold_verbose",
    "stream_100k",
)

LIFECYCLES = (
    "lifecycle_3",
    "lifecycle_4",
)


def _run_pass(directory, product, product_home, reference, binary, assets, report, *, ceremony=False, screenshots=False):
    report.mkdir(parents=True, exist_ok=True)
    args = [
        "node",
        str(directory / "conversation-scale.mjs"),
        product,
        str(product_home),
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
    return json.loads((report / filename).read_text(encoding="utf-8"))


def evaluate_report(runs, ceremony_runs, *, target_ratio=10.0, platform=None):
    medians_ms, ratios, work_equivalent, sub_modes_passed = evaluate_timings(runs, SUB_MODES, target_ratio)

    ceremony = {}
    ceremony_lifecycle_passed = {}
    for lc in LIFECYCLES:
        checks, ok = evaluate_lifecycle(ceremony_runs, lc)
        ceremony[lc] = checks
        ceremony_lifecycle_passed[lc] = ok

    ceremony_passed = all(ceremony_lifecycle_passed.values())
    passed = all(sub_modes_passed.values()) and ceremony_passed
    return {
        "workload": "conversation_scale",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "ceremony": ceremony,
        "ceremony_lifecycle_passed": ceremony_lifecycle_passed,
        "ceremony_passed": ceremony_passed,
        "runs": runs,
        "ceremony_runs": ceremony_runs,
        "passed": passed,
    }


def benchmark(directory, reference, binary, assets, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-cs-", ignore_cleanup_errors=True) as temporary:
        root = Path(temporary)
        runs = {}
        ceremony_runs = {}
        for product in ("native", "reference"):
            timing_home = root / f"{product}-home"
            timing_home.mkdir()
            prepare_home(timing_home)
            report = (screenshots or root) / product
            runs[product] = _run_pass(
                directory, product, timing_home, reference, binary, assets, report,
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
