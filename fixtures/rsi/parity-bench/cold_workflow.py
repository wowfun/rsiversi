"""Paired cold product and browser launches over one seeded workspace conversation."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

from process_family import measured_disks, prepare_home


def benchmark(directory, reference, binary, assets, screenshots, *, browser_operations=False):
    runs = {"native": [], "reference": []}
    with tempfile.TemporaryDirectory(prefix="rsi-cold-workflow-") as temporary:
        root = Path(temporary)
        for pair in range(3):
            order = ("native", "reference") if pair % 2 == 0 else ("reference", "native")
            for product in order:
                name = f"{pair + 1}-{product}"
                home = root / name
                if product == "reference":
                    home.mkdir()
                    prepare_home(home)
                report = ((screenshots or (root / "reports")) / name).resolve()
                args = ["node", str(directory / "cold-workflow.mjs"), product, str(home),
                        str(reference), str(binary), str(assets), str(report)]
                if screenshots:
                    args.append("--screenshots")
                if browser_operations:
                    args.append("--browser-operations")
                subprocess.run(args, check=True)
                runs[product].append(json.loads((report / "result.json").read_text(encoding="utf-8")))

    versions = {run["browser"] for samples in runs.values() for run in samples}
    if len(versions) != 1:
        raise ValueError("Cold workflow used different browser versions")
    if browser_operations:
        return {"workload": "browser_operations", "platform": sys.platform, "runs": runs}
    medians = {product: median(run["times"]["settled"] for run in samples)
               for product, samples in runs.items()}
    ratio = medians["reference"] / medians["native"]
    disks = measured_disks(reference, binary, assets)
    return {**disks, "os_page_cache": "shared", "workload": "cold_workflow", "platform": sys.platform, "runs": runs,
            "median_ms": medians, "ratio": ratio, "target_ratio": 50, "passed": disks["disk_backed"] and ratio >= 50}
