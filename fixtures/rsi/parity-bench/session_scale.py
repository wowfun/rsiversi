"""Paired 3,000-session list and 1,000-session cold/warm FTS5 search benchmark plus Lifecycle 8 ceremony."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from process_family import prepare_home
from paired_evidence import evaluate_lifecycle, evaluate_timings

SUB_MODES = (
    "list_3000_first_screen",
    "list_3000_scroll_bottom",
    "search_1000_cold",
    "search_1000_warm",
)

SEARCH_INVARIANTS = (
    "post_revocation_invisibility",
    "external_source_invalidation",
    "unfinished_index_resumption",
)


def _run_pass(directory, product, product_home, reference, binary, assets, report, *, ceremony=False, screenshots=False):
    report.mkdir(parents=True, exist_ok=True)
    args = [
        "node",
        str(directory / "session-scale.mjs"),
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

    raw_invariants = runs["native"].get("search_invariants") or {}
    search_invariants = {name: raw_invariants.get(name) is True for name in SEARCH_INVARIANTS}
    search_invariants_passed = all(search_invariants.values())

    ceremony_checks, ceremony_passed = evaluate_lifecycle(ceremony_runs, "lifecycle_8")

    passed = all(sub_modes_passed.values()) and search_invariants_passed and ceremony_passed
    return {
        "workload": "session_scale",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "search_invariants": search_invariants,
        "search_invariants_passed": search_invariants_passed,
        "ceremony": {"lifecycle_8": ceremony_checks},
        "ceremony_passed": ceremony_passed,
        "runs": runs,
        "ceremony_runs": ceremony_runs,
        "passed": passed,
    }


def benchmark(directory, reference, binary, assets, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-ss-", ignore_cleanup_errors=True) as temporary:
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
