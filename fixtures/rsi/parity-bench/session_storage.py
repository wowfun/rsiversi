"""Filesystem snapshots and paired browser runs over saved conversations."""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from process_family import allocation, prepare_home
from paired_evidence import paired_timing


def sqlite_schema(home, roots):
    schema = {}
    for root in roots:
        for path in root.rglob("*"):
            if path.suffix not in {".sqlite", ".sqlite3", ".db"} or not path.is_file():
                continue
            with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
                tables = {}
                shadows = []
                for namespace, name, kind, columns, *_ in db.execute("PRAGMA table_list"):
                    if namespace != "main" or name.startswith("sqlite_"):
                        continue
                    if kind in ("table", "virtual"):
                        tables[name] = columns
                    elif kind == "shadow":
                        shadows.append(name)
                root_pages, = db.execute("SELECT count(*) FROM sqlite_schema WHERE rootpage > 0").fetchone()
            schema[path.relative_to(home).as_posix()] = {
                "tables": tables, "shadow_tables": sorted(shadows), "root_pages": root_pages}
    return schema


def snapshot(product, home, stopped):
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
        result["schema"] = sqlite_schema(home, roots)
    return result


def column_count(stopped):
    return sum(sum(db["tables"].values()) for db in stopped["schema"].values())


def run_pair(directory, reference, binary, assets, screenshots, mode):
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


def benchmark(directory, reference, binary, assets, screenshots, *, timing=None):
    runs = run_pair(directory, reference, binary, assets, screenshots, timing)

    if timing:
        metric = "switch_ms" if timing == "trajectory_switch" else "open_ms"
        measurement = paired_timing({name: run.get(metric) for name, run in runs.items()}, 7, 10)
        return {"workload": timing, "turns": runs["native"]["turns"],
                "platform": sys.platform, "runs": runs, **measurement}

    blanks = run_pair(directory, reference, binary, assets, screenshots / "shared-blank" if screenshots else None,
                     "shared_blank")
    filesystem = None
    if sys.platform.startswith("linux"):
        filesystem = subprocess.check_output(
            ["findmnt", "-n", "-o", "FSTYPE", "-T", tempfile.gettempdir()], text=True).strip()
    return storage_report(runs, blanks, filesystem)


def storage_report(runs, blanks, filesystem):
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
    checks = {"disk_backed": filesystem not in {"tmpfs", "ramfs"}, "private_draft": draft_delta == 0,
              "crash_reopen": blank.get("reopened") == [blank["shared_blank_session"], blank["previous_session"]],
              "shared_blank": blank_delta <= min(110, reference_blank_delta), "native_columns": columns <= min(41, reference_columns),
              "stopped_storage": stopped <= min(60_000, baseline["stopped"]["home"]["allocated"])}
    return {"workload": "session_storage", "platform": sys.platform, "filesystem": filesystem,
            "runs": runs, "private_draft_delta": draft_delta, "reference_private_draft_delta": reference_draft_delta,
            "shared_blank_delta": blank_delta, "reference_shared_blank_delta": reference_blank_delta,
            "shared_blank_runs": blanks, "stopped_native_state": native["stopped"]["managed"]["state"]["allocated"],
            "stopped_reference_allocated": baseline["stopped"]["home"]["allocated"],
            "stopped_native_columns": columns, "stopped_reference_columns": reference_columns, "stopped_native_allocated": stopped,
            "storage_target_bytes": 60_000, "checks": checks, "passed": all(checks.values())}


if __name__ == "__main__":
    print(json.dumps(snapshot(sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3] == "stopped")))
