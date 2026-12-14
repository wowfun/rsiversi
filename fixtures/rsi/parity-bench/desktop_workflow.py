"""Paired cold Desktop workflow on the native WebView and Electron."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from cold_workflow import evaluate_milestones
from desktop_memory import desktop_command
from process_family import measured_disks


def benchmark(directory, reference, binary, assets, screenshots):
    prefix, native = desktop_command(directory, binary, assets, "--cold-workflow")
    runs = {"native": [], "reference": []}
    with tempfile.TemporaryDirectory(prefix="dw-") as temporary:
        root = Path(temporary)
        for pair in range(3):
            for product in (runs if pair % 2 == 0 else reversed(runs)):
                name = f"{product}-{pair}"
                report = root / name
                if product == "native":
                    command = [*native, "--report", str(report)]
                else:
                    home = root / f"home-{pair}"
                    home.mkdir()
                    report.mkdir()
                    command = ["node", str(directory / "desktop-workflow.mjs"), str(reference),
                               str(home), str(report), sys.executable, str(root / "native-0/workflow.json")]
                subprocess.run([*prefix, *command], stdout=sys.stderr, check=True)
                runs[product].append(json.loads((report / "workflow.json").read_text(encoding="utf-8")))
                if screenshots:
                    capture = screenshots / name
                    capture.mkdir(parents=True, exist_ok=True)
                    for view in ("settled.png", "reopened.png"):
                        shutil.copyfile(report / view, capture / view)
        artifacts = json.loads((root / "native-0/native-artifacts.json").read_text(encoding="utf-8"))

    result = evaluate_milestones(runs)
    views_match = all(run["view"] == runs["native"][0]["view"] for samples in runs.values() for run in samples)
    disks = measured_disks(reference, binary, assets)
    return {"workload": "desktop_workflow", "native_desktop_sha256": artifacts["desktop"]["sha256"],
            "reference_distribution": "Electron development project with prepared primary runtime",
            **result, **disks, "os_page_cache": "shared", "views_match": views_match,
            "passed": views_match and result["passed"] and disks["disk_backed"]}
