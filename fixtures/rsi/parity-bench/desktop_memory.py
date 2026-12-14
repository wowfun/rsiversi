"""Compare a real native desktop workbench with its Electron counterpart."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from process_family import family_comparison


def desktop_command(directory, binary, assets, scenario):
    windows = sys.platform == "win32"
    if not windows and not sys.platform.startswith("linux"):
        raise ValueError("Desktop comparison requires Linux or Windows")
    prefix = [] if windows else ["xvfb-run", "-a", "-s", "-screen 0 1920x1200x24"]
    verify = directory.parent / "desktop-product" / ("verify_windows.py" if windows else "verify.py")
    native = [sys.executable, str(verify), scenario, "--binary",
              str(binary.with_name("rsi-desktop" + binary.suffix)), "--assets", str(assets)]
    if not windows:
        driver = shutil.which("WebKitWebDriver")
        if not driver:
            raise FileNotFoundError("WebKitWebDriver")
        native.extend(["--driver", driver])
    return prefix, native


def benchmark(directory, reference, binary, assets, screenshots, active=False):
    mode = "active" if active else "idle"
    prefix, native = desktop_command(directory, binary, assets, f"--{mode}-memory")

    runs = {}
    with tempfile.TemporaryDirectory(prefix="rsi-desktop-bench-") as temporary:
        root = Path(temporary)
        native_report = root / "native"
        home = root / "home"
        home.mkdir()
        baseline = root / "reference"
        baseline.mkdir()
        reference_command = ["node", str(directory / "desktop-memory.mjs"), str(reference),
                             str(home), str(baseline), str(native_report / f"{mode}-family.json"), sys.executable]
        for product, report, command in (("native", native_report, [*native, "--report", str(native_report)]),
                                         ("reference", baseline, reference_command)):
            subprocess.run([*prefix, *command], stdout=sys.stderr, check=True)
            receipt = report / f"{mode}-family.json"
            runs[product] = json.loads(receipt.read_text(encoding="utf-8"))
            if screenshots:
                screenshots.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(receipt, screenshots / (product + ".json"))
                shutil.copyfile(report / f"{mode}-desktop.png", screenshots / (product + ".png"))
        artifacts = json.loads((native_report / "native-artifacts.json").read_text(encoding="utf-8"))

    memory = family_comparison(runs)
    return {"workload": f"{mode}_desktop_memory", "platform": sys.platform,
            "reference_distribution": "Electron development project with prepared primary runtime",
            "native_desktop_sha256": artifacts["desktop"]["sha256"], "runs": runs,
            **memory, "passed": memory["full_family_passed"]}
