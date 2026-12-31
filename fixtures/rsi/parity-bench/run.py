"""Execute the paired browser workload and report its measured acceptance result."""

import argparse
import hashlib
from importlib import import_module
import json
from pathlib import Path
import subprocess
import sys

from paired_evidence import paired_timing, valid_duration
from process_family import measure_pair
from suite import FEATURE_RATIO, PROBE_WORKLOADS, REQUIRED_SURFACES, WORKLOADS, run_all, run_ceremony


SCOPE = json.loads(Path(__file__).with_name("scope-manifest.json").read_text(encoding="utf-8"))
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


def verify_scope(paths):
    actual = {parts[2] for path in paths if len(parts := path.split("/")) == 4
              and parts[:2] == ["packages", "client"] and parts[3] == "package.json"}
    expected = [*SCOPE["foundation"], *SCOPE["ui"], *SCOPE["excluded"]]
    if len(expected) != len(actual) or set(expected) != actual:
        raise ValueError(f"client package scope mismatch: {sorted(actual.symmetric_difference(expected))}")


def file_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").digest()


def assets_digest(directory):
    digest = hashlib.sha256()
    files = sorted(p for p in directory.rglob("*") if p.is_file())
    if not files:
        raise ValueError("missing Web assets")
    for path in files:
        digest.update(path.relative_to(directory).as_posix().encode("utf-8") + b"\0")
        digest.update(file_digest(path))
    return digest.hexdigest()


def check_ceremony(path, identity):
    report = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(report, dict):
        raise ValueError("invalid ceremony report")
    for key, required in identity.items():
        if report.get(key) != required:
            raise ValueError(f"ceremony report mismatched {key}")
    if (report.get("mode") != "ceremony_only" or not report.get("instrumented_binary_sha256")
            or not isinstance(report.get("results"), dict)):
        raise ValueError("invalid ceremony report")
    measured = run_ceremony(lambda name, _: report["results"][name]["report"])
    if report.get("passed") is not measured["passed"]:
        raise ValueError("ceremony report contradicts its coverage")
    return measured["passed"]


def check_binary(version, ceremony):
    if version.strip().endswith("+parity-counters") != ceremony:
        raise ValueError("only --ceremony-only requires and accepts the parity-counters build")


def measure(name, directory, reference, binary, assets, captures, *, ceremony=False):
    if name == "credential-matching":
        command = ["node", directory / "credential-matching.mjs", reference]
        if assets:
            command.append(assets)
        raw = subprocess.check_output(command, cwd=directory.parents[2], text=True)
        result = json.loads(raw)
        timing = paired_timing(result["samples_ms"], 9, FEATURE_RATIO)
        result.update(timing, native_median_ms=timing["median_ms"]["native"],
                      reference_median_ms=timing["median_ms"]["reference"])
        return result
    if name == "agent-mode":
        runs = measure_pair(name, directory, reference, binary, assets, captures, ceremony=False)
        native, other = runs["native"], runs["reference"]
        passed = (
            bool(native.get("browser")) and native["browser"] == other.get("browser")
            and isinstance(native.get("approvals"), list) and native["approvals"] == other.get("approvals")
            and all(run.get("survived") is True for run in runs.values())
            and all(valid_duration(run.get("metrics", {}).get(key)) for run in runs.values()
                    for key in ("cold_read_ms", "warm_write_ms", "warm_read_ms", "promotion_ms"))
        )
        return {"workload": "agent_mode", "runs": runs, "passed": passed}
    options = {}
    if name.startswith("visual-"):
        module, options["surface"] = "shell_visual", name.removeprefix("visual-")
    elif name in ("session-storage-extended", "session-storage-populated"):
        module, options[name.removeprefix("session-storage-")] = "session_storage", True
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
    parser.add_argument("--release-binary", type=Path, help="ordinary companion of the counter build")
    parser.add_argument("--ceremony-report", type=Path, help="matching operation evidence for --all")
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

    native_revision = None
    try:
        native_revision = checkout_revision(root)
        revision = reference_revision(reference, source)
        if revision != SCOPE["revision"]:
            raise ValueError(f"expected reference {SCOPE['revision']}, got {revision}")
        verify_scope(subprocess.check_output(["git", "-C", str(reference), "ls-tree", "-r", "--name-only",
                                               revision, "--", "packages/client"], text=True).splitlines())
        identity = {"reference_revision": revision}
        if binary:
            check_binary(subprocess.check_output([binary, "--version"], text=True), ceremony)
            ordinary = binary
            if ceremony:
                ordinary = (args.release_binary or root / "target/release" / binary.name).resolve()
                check_binary(subprocess.check_output([ordinary, "--version"], text=True), False)
                identity["instrumented_binary_sha256"] = file_digest(binary).hex()
            identity.update(native_binary_sha256=file_digest(ordinary).hex(), web_assets_sha256=assets_digest(assets))
            if name == "all":
                companion = args.ceremony_report or (args.output or Path("all.json")).with_name("ceremony.json")
                ceremony_passed = check_ceremony(companion, identity)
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
        elif name == "all":
            result = run_all(run_case, args.screenshots, ceremony_passed=ceremony_passed)
        else:
            result = run_case(name, args.screenshots)
        result.update(identity)
    result["native_checkout_revision"] = native_revision
    report = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    return 0 if name == "browser-operations" or result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
