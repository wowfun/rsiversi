"""Run independent paired measurements and combine their acceptance evidence."""

import subprocess
import json
from pathlib import Path

from paired_evidence import evaluate_lifecycle
FEATURE_RATIO = 10
WORKFLOW_RATIO = 50
MEMORY_RATIO = 10
VISUAL_LIMIT = 0.03
MASK_LIMIT = 0.05
# Maximum application time after removing matching engine and driver costs.
RESIDUAL_MS = {"cold-workflow": 35, "desktop-workflow": 80, "cold-boot": 35,
               "sidebar-browser": 35, "settings-and-plugins": 35, "schedule-crud": 35,
               "attachment-upload": 80, "conversation-open": 35, "trajectory-switch": 35,
               "file-preview": 45}
MEMORY_RESIDUAL = {"idle": 16 * 1024**2, "active": 32 * 1024**2}


VISUAL = json.loads(Path(__file__).with_name("visual-contract.json").read_text(encoding="utf-8"))
REQUIRED_SURFACES = tuple(VISUAL["surfaces"])
WORKLOADS = ("credential-matching", "shell", "cold-boot", "agent-mode",
             "session-storage", "session-storage-extended", "session-storage-populated",
             "conversation-open", "trajectory-switch",
             "cold-workflow", "desktop-workflow", "terminal-throughput", "file-preview", "conversation-scale", "session-scale",
             "sidebar-browser", "attachment-upload", "settings-and-plugins", "schedule-crud",
             "active-web-memory", "idle-desktop-memory", "active-desktop-memory")
MEMORY_CASES = {"web_idle": "shell", "web_active": "active-web-memory",
                "desktop_idle": "idle-desktop-memory", "desktop_active": "active-desktop-memory"}
LIFECYCLE_OWNERS = {
    "lifecycle_1": "browser-operations",
    "lifecycle_2": "browser-operations",
    "lifecycle_3": "conversation-scale",
    "lifecycle_4": "conversation-scale",
    "lifecycle_5": "browser-operations",
    "lifecycle_6": "file-preview",
    "lifecycle_7": "browser-operations",
    "lifecycle_8": "session-scale",
    "lifecycle_9": "browser-operations",
    "terminal": "terminal-throughput",
}
PROBE_WORKLOADS = tuple(dict.fromkeys(LIFECYCLE_OWNERS.values()))


def collect(measure, names, screenshots=None):
    results = {}
    for name in names:
        captures = screenshots / name if screenshots is not None else None
        try:
            report = measure(name, captures)
        except Exception as error:
            # A child command or exception message can contain a launch URL.
            results[name] = {"status": "failed", "error": type(error).__name__}
            if isinstance(error, subprocess.CalledProcessError):
                results[name]["exit_code"] = error.returncode
            continue
        results[name] = {"report": report}
    return results


def run_ceremony(measure):
    results = collect(measure, PROBE_WORKLOADS)
    ceremony = {}
    for key, owner in LIFECYCLE_OWNERS.items():
        result = results[owner]
        runs = result.get("report", {}).get("ceremony_runs", {})
        cells, passed = evaluate_lifecycle(runs, key)
        ceremony[key] = cells
        if "report" in result:
            if not passed:
                result["status"] = "failed"
            else:
                result.setdefault("status", "passed")
    passed = all(item["status"] == "passed" for item in results.values())
    return {"mode": "ceremony_only", "timings_excluded": True, "results": results,
            "ceremony": ceremony, "status": "passed" if passed else "failed", "passed": passed}


def run_all(measure, screenshots, *, ceremony_passed):
    from process_family import family_comparison
    results = collect(measure, (*WORKLOADS, *("visual-" + surface for surface in REQUIRED_SURFACES)), screenshots)
    for item in results.values():
        item["status"] = "passed" if item.get("report", {}).get("passed") is True else "failed"
    measured_surfaces = {name.removeprefix("visual-") for name, item in results.items()
                         if name.startswith("visual-") and "report" in item}
    memory = {surface: family_comparison(results.get(owner, {}).get("report", {}).get("runs", {}),
                                         web=surface.startswith("web_"),
                                         desktop=surface.startswith("desktop_"), active=surface.endswith("_active"))
              for surface, owner in MEMORY_CASES.items()}
    missing = sorted(set(REQUIRED_SURFACES) - measured_surfaces)
    passed = (ceremony_passed and not missing and all(item["status"] != "failed" for item in results.values())
              and all(case["memory_passed"] for case in memory.values()))
    return {"workload": "all", "ceremony_passed": ceremony_passed, "results": results, "missing_surfaces": missing,
            "process_families": memory, "status": "passed" if passed else "failed", "passed": passed}
