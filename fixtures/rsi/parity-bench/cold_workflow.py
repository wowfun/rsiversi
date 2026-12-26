"""Paired cold product and browser launches over one seeded workspace conversation."""
from math import isfinite
import json
import os
from statistics import median
import subprocess
import sys

from process_family import family_comparison, measure, measured_disks, prepare_home, temporary_home
from paired_evidence import blank_adjusted, paired_timing, sample_median


def _signed_median(samples, count=3):
    if not isinstance(samples, list) or len(samples) != count:
        return None
    if not all(type(ms) in (int, float) and isfinite(ms) for ms in samples):
        return None
    return median(samples)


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
        memory = family_comparison(products, web=True)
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
    adjusted = {name: blank_adjusted(**timing["median_ms"], blank=driver, target_ratio=timing["target_ratio"])
                for name, timing in report["milestones"].items()}
    return {"workload": "cold_workflow", **report, "driver_median_ms": driver,
            "driver_exceeds_target": {name: driver >= limit if driver and limit else None
                                      for name, limit in report["reference_target_ms"].items()},
            "blank_adjusted": adjusted,
            "passed": (report["ordered"] and report["reopened"] and report["acknowledged"]
                       and all(timing["passed"] for timing in adjusted.values()))}


def evaluate_desktop_cold(runs):
    report = evaluate_milestones(runs)
    drivers = {
        side: sample_median([sample["times"].get("driver") for sample in runs[side]], 3)
        for side in ("native", "reference")
    }
    if all(value is not None for value in drivers.values()):
        adjusted = {}
        for name, timing in report["milestones"].items():
            deltas = {
                side: _signed_median(
                    [
                        sample["times"].get(name) - sample["times"].get("driver")
                        if type(sample["times"].get(name)) in (int, float)
                        and type(sample["times"].get("driver")) in (int, float)
                        else None
                        for sample in runs[side]
                    ],
                    3,
                )
                for side in ("native", "reference")
            }
            n_adj = deltas["native"]
            r_adj = deltas["reference"]
            ratio = (
                r_adj / n_adj
                if None not in (n_adj, r_adj) and min(n_adj, r_adj) > 0
                else None
            )
            adjusted[name] = {
                "blank_native": drivers["native"],
                "blank_reference": drivers["reference"],
                "native": n_adj,
                "reference": r_adj,
                "ratio": ratio,
                "target_ratio": timing["target_ratio"],
                "passed": ratio is not None and ratio >= timing["target_ratio"],
            }
        report["driver_median_ms"] = drivers
        report["blank_adjusted"] = adjusted
        report["passed"] = (
            report["ordered"]
            and report["reopened"]
            and report["acknowledged"]
            and all(item["passed"] for item in adjusted.values())
        )
    return report
