"""Filesystem snapshots and paired browser runs over saved conversations."""
import json
import os
from pathlib import Path
import sqlite3
from statistics import median
import subprocess
import sys
import tempfile

from process_family import allocation, prepare_home


def snapshot(product, home, stopped):
    if product == "reference":
        return {"home": allocation(home, home / ".config/user-dirs.dirs"),
                "sessions": allocation(home / "sessions"), "domains": allocation(home / "storages")}

    roots = {name: home / name / "rsiversi" for name in ("config", "data", "state", "cache")}
    managed = {name: allocation(path) for name, path in roots.items()}
    state = roots["state"]
    result = {"managed": managed, "managed_allocated": sum(row["allocated"] for row in managed.values()),
              "sessions": allocation(state / "agent"), "domains": allocation(state / "base"),
              "legacy_base_files": sorted(path.name for path in state.glob("base.sqlite3*"))}
    if stopped:
        schema = {}
        for root in roots.values():
            for path in root.rglob("*.sqlite3"):
                with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
                    schema[path.relative_to(home).as_posix()] = {
                        name: columns for _, name, kind, columns, *_ in db.execute("PRAGMA table_list")
                        if kind in ("table", "virtual") and not name.startswith("sqlite_")}
        result["schema"] = schema
    return result


def benchmark(directory, reference, binary, assets, screenshots, *, timing=None):
    with tempfile.TemporaryDirectory(prefix="rsi-sb-", ignore_cleanup_errors=True) as temporary:
        root = Path(temporary)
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
            if timing:
                args.append("--" + timing.replace("_", "-"))
            subprocess.run(args, check=True, env={**os.environ, "RSI_STORAGE_PYTHON": sys.executable})
            runs[product] = json.loads((report / "result.json").read_text(encoding="utf-8"))

    if timing:
        metric = "switch_ms" if timing == "trajectory_switch" else "open_ms"
        medians = {name: median(run[metric]) for name, run in runs.items()}
        ratio = medians["reference"] / medians["native"]
        return {"workload": timing, "turns": runs["native"]["turns"],
                "platform": sys.platform, "runs": runs, "median_ms": medians,
                "ratio": ratio, "target_ratio": 10, "passed": ratio >= 10}

    native = runs["native"]["snapshots"]
    baseline = runs["reference"]["snapshots"]
    columns = sum(sum(tables.values()) for tables in native["stopped"]["schema"].values())
    draft_delta = native["private_draft"]["managed_allocated"] - native["workspace_ready"]["managed_allocated"]
    reference_draft_delta = baseline["private_draft"]["home"]["allocated"] - baseline["workspace_ready"]["home"]["allocated"]
    blank_delta = native["shared_blank"]["managed_allocated"] - native["private_draft"]["managed_allocated"]
    stopped = native["stopped"]["managed_allocated"]
    filesystem = None
    if sys.platform.startswith("linux"):
        filesystem = subprocess.check_output(
            ["findmnt", "-n", "-o", "FSTYPE", "-T", tempfile.gettempdir()], text=True).strip()
    checks = {"disk_backed": filesystem not in {"tmpfs", "ramfs"}, "private_draft": draft_delta == 0,
              "shared_blank": blank_delta <= 110, "native_columns": columns <= 42,
              "stopped_storage": stopped <= min(60_000, baseline["stopped"]["home"]["allocated"])}
    return {"workload": "session_storage", "platform": sys.platform, "filesystem": filesystem,
            "runs": runs, "private_draft_delta": draft_delta, "reference_private_draft_delta": reference_draft_delta,
            "shared_blank_delta": blank_delta, "stopped_native_state": native["stopped"]["managed"]["state"]["allocated"],
            "stopped_reference_allocated": baseline["stopped"]["home"]["allocated"],
            "stopped_native_columns": columns, "stopped_native_allocated": stopped,
            "storage_target_bytes": 60_000, "checks": checks, "passed": all(checks.values())}


if __name__ == "__main__":
    print(json.dumps(snapshot(sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3] == "stopped")))
