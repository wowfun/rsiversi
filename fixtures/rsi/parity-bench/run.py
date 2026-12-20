"""Execute the paired browser workload and report its measured acceptance result."""

import argparse
import hashlib
from importlib import import_module
import json
from pathlib import Path
import subprocess
import sys

from paired_evidence import paired_timing
from process_family import measure_pair
from suite import PROBE_WORKLOADS, REQUIRED_SURFACES, WORKLOADS, run_all, run_ceremony


CLIENT_BUILD_RECORD = Path(".dsh-build/client-build-environment.json")
BUILD_COMMIT_KEY = "DSH_CLIENT_COMMIT_HASH"


def checkout_revision(checkout):
    return subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True).strip()


def reference_revision(reference, source):
    revision = checkout_revision(reference)
    if reference != source and source.is_dir():
        expected = checkout_revision(source)
        if revision != expected:
            raise ValueError(f"reference build checkout is {revision}, expected {expected} from {source}")
    record = reference / CLIENT_BUILD_RECORD
    try:
        built = json.loads(record.read_text(encoding="utf-8"))["environment"][BUILD_COMMIT_KEY]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise ValueError(f"cannot read reference client build revision from {record}: {error}") from error
    if built != revision[:7]:
        raise ValueError(f"reference client was built at {built}, checkout is {revision}. Rebuild the reference.")
    return revision


def check_binary(version, ceremony):
    if version.strip().endswith("+parity-counters") != ceremony:
        raise ValueError("only --ceremony-only requires and accepts the parity-counters build")


def measure(name, directory, reference, binary, assets, captures, *, ceremony=False):
    if name == "credential-matching":
        raw = subprocess.check_output(["node", str(directory / "credential-matching.mjs"), str(reference)],
                                      cwd=directory.parents[2], text=True)
        result = json.loads(raw)
        timing = paired_timing(result["samples_ms"], 9, 10)
        result.update(timing, native_median_ms=timing["median_ms"]["native"],
                      reference_median_ms=timing["median_ms"]["reference"])
        return result
    options = {}
    if name.startswith("visual-"):
        module, options["surface"] = "shell_visual", name.removeprefix("visual-")
    elif name == "session-storage-extended":
        module, options["extended"] = "session_storage", True
    elif name in ("conversation-open", "trajectory-switch"):
        module, options["timing"] = "session_storage", name.replace("-", "_")
    elif name == "browser-operations":
        module, options["browser_operations"] = "cold_workflow", True
        options["ceremony"] = ceremony
    elif name in ("cold-boot", "sidebar-browser", "attachment-upload", "settings-and-plugins", "schedule-crud"):
        return import_module("paired_workload").benchmark(name, directory, reference, binary, assets, captures)
    elif name in PROBE_WORKLOADS:
        runs = measure_pair(name, directory, reference, binary, assets, captures, ceremony=ceremony)
        if ceremony:
            return {"ceremony_runs": runs}
        return import_module(name.replace("-", "_")).evaluate_report(runs)
    elif name == "active-web-memory":
        module, options["active_memory"] = "cold_workflow", True
    elif name in ("idle-desktop-memory", "active-desktop-memory"):
        module, options["active"] = "desktop_memory", name == "active-desktop-memory"
    elif name == "shell":
        module = "process_family"
    else:
        module = name.replace("-", "_")
    return import_module(module).benchmark(directory, reference, binary, assets, captures, **options)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--reference", type=Path, help="built copy of the current reference checkout")
    workloads = parser.add_mutually_exclusive_group()
    workloads.add_argument("--all", dest="workload", action="store_const", const="all",
                           help="run the ordinary release suite")
    workloads.add_argument("--ceremony-only", dest="workload", action="store_const", const="ceremony-only",
                           help="measure paired operations with the instrumented build")
    for workload in (*WORKLOADS, "browser-operations"):
        workloads.add_argument("--" + workload, dest="workload", action="store_const", const=workload)
    workloads.add_argument("--shell-visual", nargs="?", const="blank", choices=REQUIRED_SURFACES,
                           help="compare a workbench surface across locales, sizes, densities and themes")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--screenshots", type=Path, help="retain browser captures for the selected workload")
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent
    root = directory.parents[2]
    source = (root / ".references/rsi/deepseek-harness").resolve()
    reference = args.reference.resolve() if args.reference else source
    name = "visual-" + args.shell_visual if args.shell_visual else (args.workload or "credential-matching")
    if name != "credential-matching" and (not args.binary or not args.assets):
        parser.error("this workload requires --binary and --assets from the same checkout")
    binary = args.binary.resolve() if args.binary else None
    assets = args.assets.resolve() if args.assets else None

    ceremony = name == "ceremony-only"

    def run_case(case, captures):
        return measure(case, directory, reference, binary, assets, captures, ceremony=ceremony)

    try:
        revision = reference_revision(reference, source)
        digest = None
        if binary:
            check_binary(subprocess.check_output([binary, "--version"], text=True), ceremony)
            with binary.open("rb") as executable:
                digest = hashlib.file_digest(executable, "sha256").hexdigest()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        if name != "all" and not ceremony:
            parser.error(str(error))
        result = {"workload": name, "status": "failed", "passed": False,
                  "error": type(error).__name__, "phase": "build inputs"}
        if ceremony:
            result.update(mode="ceremony_only", timings_excluded=True)
    else:
        if ceremony:
            result = run_ceremony(run_case)
        else:
            result = run_all(run_case, args.screenshots) if name == "all" else run_case(name, args.screenshots)
        result["reference_revision"] = revision
        if digest:
            result["native_binary_sha256"] = digest
    result["native_checkout_revision"] = checkout_revision(root)
    report = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    return 0 if name == "browser-operations" or result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
