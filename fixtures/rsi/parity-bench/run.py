"""Execute the paired browser workload and report its measured acceptance result."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--reference", type=Path, help="built reference checkout at the pinned commit")
    parser.add_argument("--shell", action="store_true", help="measure idle process families and disk")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--screenshots", type=Path, help="capture both interactive idle shells")
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent
    root = directory.parents[2]
    reference = (args.reference or root / ".references/rsi/deepseek-harness").resolve()
    revision = subprocess.check_output(
        ["git", "-C", str(reference), "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != "841f76d3c51966375ebed9b25512ebce4ac02079":
        parser.error(f"unexpected reference revision {revision}")
    if args.shell:
        from process_family import benchmark
        if not args.binary or not args.assets:
            parser.error("--shell requires --binary and --assets from the same checkout")
        result = benchmark(directory, reference, args.binary.resolve(), args.assets.resolve(), args.screenshots)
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
    result["native_checkout_revision"] = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=root, text=True
    ).strip()
    report = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
