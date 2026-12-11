"""Execute the paired browser workload and report its measured acceptance result."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--reference", type=Path, help="built copy of the current reference checkout")
    workloads = parser.add_mutually_exclusive_group()
    workloads.add_argument("--shell", action="store_true", help="measure idle process families and disk")
    workloads.add_argument("--shell-visual", nargs="?", const="blank", choices=("blank", "shortcuts", "settings", "sidebar-more"),
                           help="compare a workbench surface across locales, sizes, densities and themes")
    workloads.add_argument("--session-storage", action="store_true", help="measure drafts and 45 durable turns")
    workloads.add_argument("--conversation-open", action="store_true", help="measure opening a saved 240-turn conversation")
    workloads.add_argument("--trajectory-switch", action="store_true", help="measure switching from Chat to Trajectory in a 240-turn conversation")
    workloads.add_argument("--cold-workflow", action="store_true", help="measure cold launch through preview during a streamed turn")
    workloads.add_argument("--browser-operations", action="store_true", help="count browser API calls during the paired workflow")
    workloads.add_argument("--terminal-throughput", action="store_true", help="measure 1 MiB and 5 MiB live PTY-to-paint throughput and screen parity")
    workloads.add_argument("--file-preview", action="store_true", help="measure paired diff and multi-format document previews")
    workloads.add_argument("--conversation-scale", action="store_true", help="measure 200-turn/500k process folding and 100k live streaming plus Lifecycles 3 & 4 ceremony")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--screenshots", type=Path, help="retain browser captures for the selected workload")
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent
    root = directory.parents[2]
    source = (root / ".references/rsi/deepseek-harness").resolve()
    reference = args.reference.resolve() if args.reference else source
    try:
        revision = reference_revision(reference, source)
    except ValueError as error:
        parser.error(str(error))
    if args.shell or args.session_storage or args.shell_visual or args.conversation_open or args.trajectory_switch or args.cold_workflow or args.browser_operations or args.terminal_throughput or args.file_preview or args.conversation_scale:
        if args.cold_workflow or args.browser_operations:
            from cold_workflow import benchmark
        elif args.terminal_throughput:
            from terminal_throughput import benchmark
        elif args.file_preview:
            from file_preview import benchmark
        elif args.conversation_scale:
            from conversation_scale import benchmark
        elif args.shell:
            from process_family import benchmark
        elif args.shell_visual:
            from shell_visual import benchmark
        else:
            from session_storage import benchmark
        if not args.binary or not args.assets:
            parser.error("this workload requires --binary and --assets from the same checkout")
        options = {}
        if args.browser_operations:
            options["browser_operations"] = True
        if args.shell_visual:
            options["surface"] = args.shell_visual
        if args.conversation_open or args.trajectory_switch:
            options["timing"] = "trajectory_switch" if args.trajectory_switch else "conversation_open"
        result = benchmark(directory, reference, args.binary.resolve(), args.assets.resolve(), args.screenshots, **options)
        with args.binary.open("rb") as executable:
            result["native_binary_sha256"] = hashlib.file_digest(executable, "sha256").hexdigest()
    else:
        raw = subprocess.check_output(
            ["node", str(directory / "credential-matching.mjs"), str(reference)],
            cwd=root, text=True,
        )
        result = json.loads(raw)
        result["target_ratio"] = 10
        result["passed"] = result["ratio"] >= result["target_ratio"]
    result["reference_revision"] = revision
    result["native_checkout_revision"] = checkout_revision(root)
    report = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    return 0 if args.browser_operations or result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
