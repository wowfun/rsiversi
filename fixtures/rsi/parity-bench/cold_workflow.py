"""Paired cold product and browser launches over one seeded workspace conversation."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from process_family import browser_diagnostics, family_comparison, measure, measured_disks, prepare_home
from paired_evidence import paired_timing, sample_median


def benchmark(directory, reference, binary, assets, screenshots, *, browser_operations=False, active_memory=False):
    runs = {"native": [], "reference": []}
    with tempfile.TemporaryDirectory(prefix="rsi-cold-workflow-") as temporary:
        root = Path(temporary)
        for pair in range(1 if active_memory else 3):
            order = ("native", "reference") if pair % 2 == 0 else ("reference", "native")
            for product in order:
                name = f"{pair + 1}-{product}"
                home = root / name
                if product == "reference":
                    home.mkdir()
                    prepare_home(home)
                report = ((screenshots or (root / "reports")) / name).resolve()
                args = ["node", str(directory / "cold-workflow.mjs"), product, str(home),
                        str(reference), str(binary), str(assets), str(report)]
                if screenshots:
                    args.append("--screenshots")
                if browser_operations:
                    args.append("--browser-operations")
                if active_memory:
                    args.append("--active-web-memory")
                subprocess.run(args, check=True, env={**os.environ, "RSI_MEMORY_PYTHON": sys.executable})
                runs[product].append(json.loads((report / "result.json").read_text(encoding="utf-8")))

    versions = {run["browser"] for samples in runs.values() for run in samples}
    if len(versions) != 1:
        raise ValueError("Cold workflow used different browser versions")
    if active_memory:
        products = {product: samples[0] for product, samples in runs.items()}
        products["blank"] = measure(directory, "blank", reference, binary, assets, screenshots)
        memory = family_comparison(products)
        return {"workload": "active_web_memory", "platform": sys.platform, "runs": products, **memory,
                **browser_diagnostics(products),
                "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
                "passed": memory["full_family_passed"]}
    if browser_operations:
        return {"workload": "browser_operations", "platform": sys.platform, "runs": runs}
    report = evaluate_cold(runs)
    disks = measured_disks(reference, binary, assets)
    return {**report, **disks, "os_page_cache": "shared", "passed": report["passed"] and disks["disk_backed"]}


def evaluate_milestones(runs):
    timings = {milestone: paired_timing({name: [sample["times"].get(milestone) for sample in samples]
                                         for name, samples in runs.items()}, 3, 50)
               for milestone in ("settled", "durable")}
    limits = {name: timing["median_ms"]["reference"] / 50 if timing["median_ms"]["reference"] else None
              for name, timing in timings.items()}
    reopened = all(run.get("durable", {}).get("reopened") is True for samples in runs.values() for run in samples)
    native = (run.get("durable", {}) for run in runs["native"])
    reference = (run.get("durable", {}) for run in runs["reference"])
    acknowledged = (all(turn.get("source") == "session/history" and turn.get("terminal_seq", 0) > 0
                        for turn in native)
                    and all(turn.get("source") == "session.export" and turn.get("status") == 200
                            and turn.get("type") == "application/zip" for turn in reference))
    ordered = (all(timing["ratio"] is not None for timing in timings.values())
               and all(run["times"]["settled"] <= run["times"]["durable"]
                       for samples in runs.values() for run in samples))
    return {"platform": sys.platform, "runs": runs, **timings["settled"], "milestones": timings,
            "reopened": reopened, "acknowledged": acknowledged, "ordered": ordered, "reference_target_ms": limits,
            "passed": ordered and reopened and acknowledged and all(timing["passed"] for timing in timings.values())}


def evaluate_cold(runs):
    report = evaluate_milestones(runs)
    driver = sample_median([sample["times"].get("driver") for sample in runs["native"]], 3)
    return {"workload": "cold_workflow", **report, "driver_median_ms": driver,
            "driver_exceeds_target": {name: driver > limit if driver and limit else None
                                      for name, limit in report["reference_target_ms"].items()},
            "passed": driver is not None and report["passed"]}
