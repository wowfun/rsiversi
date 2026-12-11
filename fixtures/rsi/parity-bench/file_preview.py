"""Paired multi-format document preview and diff rendering benchmark plus Lifecycle 6 ceremony check."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

from process_family import prepare_home

SUB_MODES = (
    "unified_diff",
    "split_diff",
    "pdf",
    "xlsx",
    "docx",
    "markdown",
    "code",
)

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
    return json.loads((report / filename).read_text(encoding="utf-8"))


def evaluate_report(runs, ceremony_runs, *, target_ratio=10.0, platform=None):
    medians_ms = {}
    ratios = {}
    work_equivalent = {}
    sub_modes_passed = {}

    for mode in SUB_MODES:
        native_samples = runs["native"]["samples_ms"].get(mode) or []
        ref_samples = runs["reference"]["samples_ms"].get(mode) or []
        if not native_samples or not ref_samples:
            medians_ms[mode] = {"native": None, "reference": None}
            ratios[mode] = 0.0
            work_equivalent[mode] = False
            sub_modes_passed[mode] = False
            continue
        native_med = median(native_samples)
        ref_med = median(ref_samples)
        medians_ms[mode] = {"native": native_med, "reference": ref_med}
        ratio = (ref_med / native_med) if native_med > 0 else 0.0
        ratios[mode] = ratio
        eq = bool(
            runs["native"].get("work_equivalent", {}).get(mode)
            and runs["reference"].get("work_equivalent", {}).get(mode)
        )
        work_equivalent[mode] = eq
        sub_modes_passed[mode] = ratio >= target_ratio and eq

    native_ceremony = ceremony_runs["native"].get("ceremony") or {}
    ref_ceremony = ceremony_runs["reference"].get("ceremony") or {}
    ceremony_checks = {}
    for cat in CEREMONY_CATEGORIES:
        n_val = native_ceremony.get(cat)
        r_val = ref_ceremony.get(cat)
        ok = isinstance(n_val, (int, float)) and isinstance(r_val, (int, float)) and (
            (n_val == 0) if r_val == 0 else (n_val <= r_val)
        )
        ceremony_checks[cat] = {"native": n_val, "reference": r_val, "passed": ok}
    ceremony_passed = all(row["passed"] for row in ceremony_checks.values())

    passed = all(sub_modes_passed.values()) and ceremony_passed
    return {
        "workload": "file_preview",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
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
