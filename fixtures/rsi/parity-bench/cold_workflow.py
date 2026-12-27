"""Paired cold product and browser launches over one seeded workspace conversation."""
import json
import os
import subprocess
import sys

from process_family import family_comparison, measure, measured_disks, prepare_home, temporary_home
from paired_evidence import residuals, paired_timing
from suite import WORKFLOW_RATIO, RESIDUAL_MS


def benchmark(directory, reference, binary, assets, screenshots, *, browser_operations=False, active_memory=False, ceremony=False):
    runs = {"native": [], "reference": []}
    with temporary_home("rsi-cold-workflow-") as root:
        for pair in range(1 if active_memory or ceremony else 3):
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
                if ceremony:
                    args.append("--ceremony")
                if active_memory:
                    args.append("--active-web-memory")
                subprocess.run(args, check=True, env={**os.environ, "RSI_MEMORY_PYTHON": sys.executable})
                runs[product].append(json.loads((report / "result.json").read_text(encoding="utf-8")))

    versions = {run["browser"] for samples in runs.values() for run in samples}
    if len(versions) != 1:
        raise ValueError("Cold workflow used different browser versions")
    if active_memory:
        products = {product: samples[0] for product, samples in runs.items()}
        products["blank"] = measure(directory, "blank", reference, binary, assets, screenshots, active=True)
        memory = family_comparison(products, web=True, active=True)
        return {"workload": "active_web_memory", "platform": sys.platform, "runs": products, **memory,
                "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
                "passed": memory["memory_passed"]}
    if ceremony:
        return {"ceremony_runs": {product: samples[0] for product, samples in runs.items()}}
    if browser_operations:
        return {"workload": "browser_operations", "platform": sys.platform, "runs": runs}
    report = evaluate_cold(runs)
    disks = measured_disks(reference, binary, assets)
    return {**report, **disks, "os_page_cache": "shared", "passed": report["passed"] and disks["disk_backed"]}


def evaluate_milestones(runs):
    timings = {milestone: paired_timing({name: [sample["times"].get(milestone) for sample in samples]
                                         for name, samples in runs.items()}, 3, WORKFLOW_RATIO)
               for milestone in ("settled", "durable")}
    limits = {name: timing["median_ms"]["reference"] / WORKFLOW_RATIO if timing["median_ms"]["reference"] else None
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


def evaluate_cold(runs, *, desktop=False):
    report = evaluate_milestones(runs)
    name = "desktop-workflow" if desktop else "cold-workflow"
    adjusted = {}
    exceeds = {}
    medians = {}
    for key, timing in report["milestones"].items():
        field = "driver_settled" if desktop and key == "settled" else "driver"
        floors = {side: [sample["times"].get(field) for sample in samples] for side, samples in runs.items()}
        if not desktop:
            # Web uses one shared Chromium driver per pair.
            floors["reference"] = floors["native"]
        result = residuals(timing["median_ms"], floors, 3, WORKFLOW_RATIO, RESIDUAL_MS[name])
        adjusted[key] = result
        driver = result.get("blank_native")
        limit = report["reference_target_ms"][key]
        exceeds[key] = driver >= limit if driver and limit else None
        medians[field + "_median_ms"] = ({side: result.get("blank_" + side) for side in runs}
                                          if desktop else driver)
    ordered = not desktop or (all(t["status"] != "missing_samples" for t in adjusted.values())
                              and all(run["times"]["driver_settled"] <= run["times"]["driver"]
                                      for samples in runs.values() for run in samples))
    return {"workload": name.replace("-", "_"), **report, **medians, "driver_ordered": ordered,
            "driver_exceeds_target": exceeds, "blank_adjusted": adjusted,
            "passed": (ordered and report["ordered"] and report["reopened"] and report["acknowledged"]
                       and all(timing["passed"] for timing in adjusted.values()))}


def evaluate_desktop_cold(runs):
    return evaluate_cold(runs, desktop=True)
