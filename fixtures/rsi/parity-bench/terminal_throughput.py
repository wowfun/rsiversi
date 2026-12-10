"""Paired 1 MiB and 5 MiB live PTY-to-paint throughput and terminal ceremony check."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

from process_family import prepare_home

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
        str(directory / "terminal-throughput.mjs"),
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


def benchmark(directory, reference, binary, assets, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-tb-", ignore_cleanup_errors=True) as temporary:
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

    med_1m = {p: median(runs[p]["samples_1mib_ms"]) for p in ("native", "reference")}
    med_5m = {p: median(runs[p]["samples_5mib_ms"]) for p in ("native", "reference")}
    ratio_1m = med_1m["reference"] / med_1m["native"]
    ratio_5m = med_5m["reference"] / med_5m["native"]

    screen_equal_1m = runs["native"]["lines_1mib"] == runs["reference"]["lines_1mib"]
    screen_equal_5m = runs["native"]["lines_5mib"] == runs["reference"]["lines_5mib"]

    native_ceremony = ceremony_runs["native"]["ceremony"]
    ref_ceremony = ceremony_runs["reference"]["ceremony"]
    ceremony_checks = {}
    for cat in CEREMONY_CATEGORIES:
        n_val = native_ceremony.get(cat)
        r_val = ref_ceremony.get(cat)
        ok = isinstance(n_val, (int, float)) and isinstance(r_val, (int, float)) and (
            (n_val == 0) if r_val == 0 else (n_val <= r_val)
        )
        ceremony_checks[cat] = {"native": n_val, "reference": r_val, "passed": ok}
    ceremony_passed = all(row["passed"] for row in ceremony_checks.values())

    diagnostics = {}
    drv_1m = {}
    drv_5m = {}
    for product in ("native", "reference"):
        s1 = runs[product].get("driver_write_1mib_ms") or []
        s5 = runs[product].get("driver_write_5mib_ms") or []
        if s1:
            drv_1m[product] = median(s1)
        if s5:
            drv_5m[product] = median(s5)
    if drv_1m:
        diagnostics["driver_write_median_1mib_ms"] = drv_1m
        diagnostics["post_write_overhead_1mib_ms"] = {
            p: max(0.0, med_1m[p] - drv_1m[p]) for p in drv_1m
        }
    if drv_5m:
        diagnostics["driver_write_median_5mib_ms"] = drv_5m
        diagnostics["post_write_overhead_5mib_ms"] = {
            p: max(0.0, med_5m[p] - drv_5m[p]) for p in drv_5m
        }

    passed = (
        ratio_1m >= 10.0
        and ratio_5m >= 10.0
        and screen_equal_1m
        and screen_equal_5m
        and ceremony_passed
    )
    return {
        "workload": "terminal_throughput",
        "platform": sys.platform,
        "target_ratio": 10.0,
        "median_1mib_ms": med_1m,
        "ratio_1mib": ratio_1m,
        "screen_equal_1mib": screen_equal_1m,
        "median_5mib_ms": med_5m,
        "ratio_5mib": ratio_5m,
        "screen_equal_5mib": screen_equal_5m,
        "ceremony": ceremony_checks,
        "ceremony_passed": ceremony_passed,
        "diagnostics": diagnostics,
        "runs": runs,
        "ceremony_runs": ceremony_runs,
        "passed": passed,
    }
