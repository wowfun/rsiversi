"""Execute the paired browser workload and report its measured acceptance result."""

import argparse
import json
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent
    root = directory.parents[2]
    reference = root / ".references/rsi/deepseek-harness"
    revision = subprocess.check_output(
        ["git", "-C", str(reference), "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != "841f76d3c51966375ebed9b25512ebce4ac02079":
        parser.error(f"unexpected reference revision {revision}")
    raw = subprocess.check_output(
        ["node", str(directory / "credential-matching.mjs"), str(reference)],
        cwd=root, text=True,
    )
    result = json.loads(raw)
    result["reference_revision"] = revision
    result["native_revision"] = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=root, text=True
    ).strip()
    result["target_ratio"] = 10
    result["passed"] = result["ratio"] >= result["target_ratio"]
    report = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
