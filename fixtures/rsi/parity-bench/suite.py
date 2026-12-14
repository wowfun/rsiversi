"""Run independent paired measurements and combine their acceptance evidence."""

import subprocess

from paired_evidence import evaluate_lifecycle
from process_family import family_comparison


REQUIRED_SURFACES = ("blank", "shortcuts", "settings", "agent-presets", "preset-source", "sidebar-more", "schedule",
                  "remote-pairing", "plugins", "discover", "connectors",
                  "conversation", "session-panel", "terminal", "file-preview",
                  "agent-team", "deliverables")
WORKLOADS = ("credential-matching", "shell", "session-storage", "conversation-open", "trajectory-switch",
             "cold-workflow", "desktop-workflow", "terminal-throughput", "file-preview", "conversation-scale", "session-scale",
             "browser-operations", "active-web-memory", "idle-desktop-memory", "active-desktop-memory")
MEMORY_CASES = {"web_idle": "shell", "web_active": "active-web-memory",
                "desktop_idle": "idle-desktop-memory", "desktop_active": "active-desktop-memory"}
LIFECYCLE_OWNERS = ("browser-operations", "browser-operations", "conversation-scale", "conversation-scale",
                    "browser-operations", "file-preview", "browser-operations", "session-scale", "browser-operations")


def run_all(measure, screenshots):
    results = {}
    measured_surfaces = set()
    for name in (*WORKLOADS, *("visual-" + surface for surface in REQUIRED_SURFACES)):
        captures = screenshots / name if screenshots is not None else None
        try:
            report = measure(name, captures)
        except Exception as error:
            # A child command or exception message can contain a launch URL.
            results[name] = {"status": "failed", "error": type(error).__name__}
            if isinstance(error, subprocess.CalledProcessError):
                results[name]["exit_code"] = error.returncode
            continue
        if name == "browser-operations":
            status = "diagnostic"
        else:
            status = "passed" if report.get("passed") is True else "failed"
        results[name] = {"status": status, "report": report}
        if name.startswith("visual-"):
            measured_surfaces.add(name.removeprefix("visual-"))

    ceremony = {}
    for number, owner in enumerate(LIFECYCLE_OWNERS, 1):
        key = f"lifecycle_{number}"
        report = results[owner].get("report", {})
        runs = report.get("ceremony_runs", {"native": {}, "reference": {}})
        cells, _ = evaluate_lifecycle(runs, key)
        ceremony[key] = cells
    memory = {surface: family_comparison(results.get(owner, {}).get("report", {}).get("runs", {}))
              for surface, owner in MEMORY_CASES.items()}
    missing = sorted(set(REQUIRED_SURFACES) - measured_surfaces)
    passed = (not missing and all(item["status"] != "failed" for item in results.values())
              and all(cell["passed"] for row in ceremony.values() for cell in row.values())
              and all(case["full_family_passed"] for case in memory.values()))
    return {"workload": "all", "results": results, "missing_surfaces": missing, "ceremony": ceremony,
            "process_families": memory, "status": "passed" if passed else "failed", "passed": passed}
