"""Filesystem snapshots and paired browser runs over saved conversations."""
import json
import os
from pathlib import Path
import subprocess
import sys

from process_family import allocation, measured_disks, prepare_home, temporary_home
from paired_evidence import blank_adjusted, paired_timing, sample_median
from storage_fields import field_costs, stopped_fields


def snapshot(product, home, stopped, reference_market=None):
    if product == "reference":
        result = {"home": allocation(home, home / ".config/user-dirs.dirs"),
                  "sessions": allocation(home / "sessions"), "domains": allocation(home / "storages")}
        roots = [home]
    else:
        managed_roots = {name: home / name / "rsiversi" for name in ("config", "data", "state", "cache")}
        managed = {name: allocation(path) for name, path in managed_roots.items()}
        state = managed_roots["state"]
        result = {"managed": managed, "managed_allocated": sum(row["allocated"] for row in managed.values()),
                  "sessions": allocation(state / "agent"), "domains": allocation(state / "base"),
                  "legacy_base_files": sorted(path.name for path in state.glob("base.sqlite3*"))}
        roots = managed_roots.values()
    if stopped:
        result["schema"], result["fields"] = stopped_fields(product, home, roots, reference_market)
    return result


def column_count(stopped):
    return sum(sum(db["tables"].values()) for db in stopped["schema"].values())


def run_pair(directory, reference, binary, assets, screenshots, mode):
    with temporary_home("rsi-sb-") as root:
        reference_home = root / "reference-home"
        reference_home.mkdir()
        prepare_home(reference_home)
        runs = {}
        for product in ("native", "reference"):
            report = (screenshots or root) / product
            report.mkdir(parents=True, exist_ok=True)
            args = ["node", str(directory / "session-storage.mjs"), product, str(reference_home),
                    str(reference), str(binary), str(assets), str(report.resolve())]
            if screenshots:
                args.append("--screenshots")
            if mode:
                args.append("--" + mode.replace("_", "-"))
            subprocess.run(args, check=True, env={**os.environ, "RSI_STORAGE_PYTHON": sys.executable})
            runs[product] = json.loads((report / "result.json").read_text(encoding="utf-8"))
    return runs


def shared_blank_delta(run, product):
    if not run["shared_blank_session"] or run["shared_blank_session"] == run["previous_session"]:
        raise ValueError(f"{product} reused a session during the shared blank sample")
    prepared = run["snapshots"]["prepared"]
    blank = run["snapshots"]["shared_blank"]
    if product == "native":
        return blank["managed_allocated"] - prepared["managed_allocated"]
    return blank["home"]["allocated"] - prepared["home"]["allocated"]


def benchmark(directory, reference, binary, assets, screenshots, *, timing=None, extended=False):
    mode = "extended" if extended else timing
    runs = run_pair(directory, reference, binary, assets, screenshots, mode)

    if timing:
        metric = "switch_ms" if timing == "trajectory_switch" else "open_ms"
        measurement = paired_timing({name: run.get(metric) for name, run in runs.items()}, 7, 10)
        equivalent = all(run.get("verified_turns") == run.get("turns") == 240 for run in runs.values())
        report = {"workload": timing, "turns": runs["native"].get("turns"),
                  "platform": sys.platform, "runs": runs, **measurement, "work_equivalent": equivalent,
                  "passed": equivalent and measurement["passed"]}
        if all("floor_samples_ms" in runs[product] for product in ("native", "reference")):
            floor_native = sample_median(runs["native"].get("floor_samples_ms"), 7)
            floor_reference = sample_median(runs["reference"].get("floor_samples_ms"), 7)
            n_raw = measurement["median_ms"]["native"]
            r_raw = measurement["median_ms"]["reference"]
            if None not in (floor_native, floor_reference, n_raw, r_raw):
                n_adj = n_raw - floor_native
                r_adj = r_raw - floor_reference
                ratio = r_adj / n_adj if min(n_adj, r_adj) > 0 else None
                adjusted = {
                    "blank": min(floor_native, floor_reference),
                    "blank_native": floor_native,
                    "blank_reference": floor_reference,
                    "native": n_adj,
                    "reference": r_adj,
                    "ratio": ratio,
                    "target_ratio": 10,
                    "passed": ratio is not None and ratio >= 10,
                }
            else:
                adjusted = blank_adjusted(n_raw, r_raw, None, 10)
            report["blank_adjusted"] = adjusted
            report["passed"] = equivalent and adjusted["passed"]
        return report

    blanks = run_pair(directory, reference, binary, assets, screenshots / "shared-blank" if screenshots else None,
                     "shared_blank")
    return storage_report(runs, blanks, measured_disks(reference, binary, assets), extended=extended)


RECOVERY_PHASES = ("inputs", "ready", "removed", "after_removal_kill", "empty_restart", "prepared", "blank_1",
                   "blank_2", "after_blanks_kill", "selected", "stopped")


def storage_report(runs, blanks, disks, *, extended=False):
    native = runs["native"]["snapshots"]
    baseline = runs["reference"]["snapshots"]
    columns = column_count(native["stopped"])
    reference_columns = column_count(baseline["stopped"])
    draft_delta = native["private_draft"]["managed_allocated"] - native["workspace_ready"]["managed_allocated"]
    reference_draft_delta = baseline["private_draft"]["home"]["allocated"] - baseline["workspace_ready"]["home"]["allocated"]
    blank_delta = shared_blank_delta(blanks["native"], "native")
    reference_blank_delta = shared_blank_delta(blanks["reference"], "reference")
    stopped = native["stopped"]["managed_allocated"]
    blank = blanks["native"]
    fields, costs = field_costs(runs, {"native": columns, "reference": reference_columns})
    tables = sum(len(db["tables"]) for db in native["stopped"]["schema"].values())
    recovery = blank.get("recovery", {})
    ids = recovery.get("created", [])
    files = recovery.get("files", {})
    checks = {"disk_backed": disks["disk_backed"], "private_draft": draft_delta == 0,
              "submitted_turns": all(run.get("turns") == 45 for run in runs.values()),
              "crash_reopen": blank.get("reopened") == [blank["shared_blank_session"], blank["previous_session"]],
              "blank_recovery": len(set(ids)) == len(ids) == 2 and recovery.get("reopened") == ids[::-1]
                                and recovery.get("model_requests") == 0,
              "removed_default": recovery.get("remaining_workspaces") == recovery.get("remaining_sessions") == 0,
              "revoked_device": recovery.get("login") == [200, 401, 401],
              "recovery_files": all(files.get(phase, {}).get("entries") for phase in RECOVERY_PHASES),
              "shared_blank": blank_delta <= min(110, reference_blank_delta),
              "native_schema": 0 < tables <= 5 and 0 < columns <= 18,
              "total_fields": costs["total"]["within_reference"],
              "stopped_storage": stopped <= baseline["stopped"]["home"]["allocated"]}
    if extended:
        checks["sidebar_reopened"] = all(run.get("extensions", {}).get("sidebar_delta") == 48 for run in runs.values())
        checks["remembered_denial"] = runs["native"].get("extensions", {}).get("remembered_denial") is True
        checks["scheduled_delivery"] = all(
            bool(task.get("target") and task.get("message")) and task.get("deliveries") == 1
            and task.get("history_reopened") is True and task.get("provider_requests", 0) > 0
            for task in (run.get("extensions", {}).get("schedule", {}) for run in runs.values())
        )
        checks["market_sources"] = all(
            market.get("sources") == market.get("listings") == 2 and market.get("reopened") is True
            and market.get("signed") is (product == "native")
            for product, run in runs.items() for market in [run.get("extensions", {}).get("market", {})]
        )
    else:
        checks["default_storage_target"] = stopped <= 60_000
    return {"workload": "session_storage_extended" if extended else "session_storage",
            "platform": sys.platform, **disks, "observed_fields": fields, "field_costs": costs,
            "design_budget": {"columns": 41, "within_columns": columns <= 41},
            "runs": runs, "private_draft_delta": draft_delta, "reference_private_draft_delta": reference_draft_delta,
            "shared_blank_delta": blank_delta, "reference_shared_blank_delta": reference_blank_delta,
            "shared_blank_runs": blanks, "stopped_native_state": native["stopped"]["managed"]["state"]["allocated"],
            "stopped_reference_allocated": baseline["stopped"]["home"]["allocated"],
            "stopped_native_columns": columns, "stopped_reference_columns": reference_columns, "stopped_native_allocated": stopped,
            "storage_target_bytes": 60_000, "within_default_storage_target": stopped <= 60_000,
            "checks": checks, "passed": all(checks.values())}


if __name__ == "__main__":
    product, root, phase, *options = sys.argv[1:]
    home = Path(root).resolve()
    market = json.load(sys.stdin) if "--reference-market" in options else None
    print(json.dumps(allocation(home, detailed=True) if phase == "inventory"
                     else snapshot(product, home, phase == "stopped", market)))
