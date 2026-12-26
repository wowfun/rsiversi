"""Resident product process-family memory and product-owned file allocations."""

from contextlib import contextmanager
import ctypes
import json
import os
from pathlib import Path
import stat
import statistics
import subprocess
import sys
import tempfile

from paired_evidence import blank_adjusted

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from process_memory import SAMPLES, sample_family
from product_home import create_product_home, disk_path


def family_comparison(runs, *, web=False, desktop=False):
    products = {}
    for product in ("native", "reference"):
        rows = runs.get(product, {}).get("memory_samples", [])
        if len(rows) != SAMPLES or not all(
            type(row.get("bytes")) is int and type(row.get("browser_bytes")) is int
            and 0 < row["browser_bytes"] < row["bytes"] and row.get("processes", 0) >= 2
            for row in rows
        ):
            return {"status": "untested", "full_family_passed": False, "memory_passed": False}
        totals = [row["bytes"] for row in rows]
        products[product] = {"mean_bytes": statistics.mean(totals), "sampled_peak_bytes": max(totals),
                             "host_mean_bytes": statistics.mean(row["bytes"] - row["browser_bytes"] for row in rows),
                             "browser_mean_bytes": statistics.mean(row["browser_bytes"] for row in rows)}
    native, reference = products["native"], products["reference"]
    avg = reference["mean_bytes"] / native["mean_bytes"]
    peak = reference["sampled_peak_bytes"] / native["sampled_peak_bytes"]
    passed = min(avg, peak) >= 10
    report = {"mean_memory_ratio": avg, "peak_memory_ratio": peak, "memory_target": 10, "products": products,
              "samples_per_product": SAMPLES, "interval_ms": 500, "full_family_passed": passed}
    if web:
        blank = runs.get("blank", {})
        samples = blank.get("memory_samples", [])
        if (not blank.get("browser") or len(samples) != SAMPLES
                or any(runs[side].get("browser") != blank["browser"] for side in products)
                or any(type(row.get("browser_bytes")) is not int or row["browser_bytes"] <= 0 for row in samples)):
            return {**report, "status": "untested", "memory_passed": False}
        report.update(browser_diagnostics(runs))
        adjusted = {
            key: blank_adjusted(native[key], reference[key], floor, report["memory_target"])
            for key, floor in (("mean_bytes", report["about_blank_mean_bytes"]),
                               ("sampled_peak_bytes", report["about_blank_range_bytes"][1]))
        }
        report["blank_adjusted"] = adjusted
        passed = all(value["passed"] for value in adjusted.values())
    elif desktop and ("blank_native" in runs or "blank_reference" in runs):
        floors = {}
        for side in ("native", "reference"):
            blank_rows = runs.get(f"blank_{side}", {}).get("memory_samples", [])
            if len(blank_rows) != SAMPLES or any(
                type(row.get("browser_bytes")) is not int or row["browser_bytes"] <= 0
                for row in blank_rows
            ):
                return {**report, "status": "untested", "memory_passed": False}
            values = [row["browser_bytes"] for row in blank_rows]
            floors[side] = {"mean_bytes": statistics.mean(values), "sampled_peak_bytes": max(values)}
        adjusted = {}
        for key in ("mean_bytes", "sampled_peak_bytes"):
            n_adj = native[key] - floors["native"][key]
            r_adj = reference[key] - floors["reference"][key]
            ratio = r_adj / n_adj if min(n_adj, r_adj) > 0 else None
            adjusted[key] = {
                "blank_native": floors["native"][key],
                "blank_reference": floors["reference"][key],
                "native": n_adj,
                "reference": r_adj,
                "ratio": ratio,
                "target_ratio": report["memory_target"],
                "passed": ratio is not None and ratio >= report["memory_target"],
            }
        report["blank_adjusted"] = adjusted
        passed = all(value["passed"] for value in adjusted.values())
    return {**report, "status": "passed" if passed else "failed", "memory_passed": passed}


def browser_diagnostics(runs):
    blank = runs["blank"]
    floor = [row["browser_bytes"] for row in blank["memory_samples"]]
    mean, low, high = statistics.mean(floor), min(floor), max(floor)
    deltas = {}
    above_noise = True
    for product in ("native", "reference"):
        browser = [row["browser_bytes"] for row in runs[product]["memory_samples"]]
        deltas[product] = statistics.mean(browser) - mean
        above_noise &= min(browser) > high
    return {"about_blank_mean_bytes": mean, "about_blank_range_bytes": [low, high],
            "browser_delta_bytes": deltas, "browser_delta_status": "measured" if above_noise else "indeterminate",
            "browser_delta_ratio": deltas["reference"] / deltas["native"] if above_noise else None}


if os.name == "nt":
    from ctypes import wintypes
    import _winapi

    FILE_SHARE_READ_WRITE_DELETE = 0x7
    FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000

    class FileStandardInfo(ctypes.Structure):
        _fields_ = [("allocation", ctypes.c_int64), ("size", ctypes.c_int64),
                    ("links", wintypes.DWORD), ("delete_pending", ctypes.c_ubyte),
                    ("directory", ctypes.c_ubyte)]

    def allocated_windows(path):
        # Zero desired access permits a metadata query even on an exclusive live file.
        handle = _winapi.CreateFile(str(path), 0, FILE_SHARE_READ_WRITE_DELETE, 0,
                                    _winapi.OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, 0)
        try:
            info = FileStandardInfo()
            if not ctypes.windll.kernel32.GetFileInformationByHandleEx(
                    wintypes.HANDLE(handle), 1, ctypes.byref(info), ctypes.sizeof(info)):
                raise ctypes.WinError()
            return info.allocation
        finally:
            _winapi.CloseHandle(handle)


def filesystem_at(path):
    if os.name == "nt":
        volume = ctypes.create_unicode_buffer(32768)
        kind = ctypes.create_unicode_buffer(256)
        api = ctypes.windll.kernel32
        if not api.GetVolumePathNameW(str(path), volume, len(volume)):
            raise ctypes.WinError()
        if not api.GetVolumeInformationW(volume.value, None, 0, None, None, None, kind, len(kind)):
            raise ctypes.WinError()
        return {"type": kind.value, "local_disk": api.GetDriveTypeW(volume.value) in (2, 3)}
    mount = json.loads(subprocess.check_output(
        ["findmnt", "--json", "-o", "FSTYPE,SOURCE", "-T", str(path)], text=True))["filesystems"][0]
    return {"type": mount["fstype"], "local_disk": mount["source"].startswith("/dev/")
            and mount["fstype"] not in {"tmpfs", "ramfs"}}


def measured_disks(reference, binary, assets):
    paths = {"reference": reference, "binary": binary, "assets": assets, "temporary": Path(tempfile.gettempdir())}
    volumes = {name: filesystem_at(path.resolve()) for name, path in paths.items()}
    return {"filesystems": volumes, "filesystem": volumes["temporary"]["type"],
            "disk_backed": all(volume["local_disk"] for volume in volumes.values())
            and len({volume["type"] for volume in volumes.values()}) == 1}


@contextmanager
def temporary_home(prefix):
    owner, home = create_product_home(tempfile.gettempdir(), prefix)
    with owner:
        yield home


def allocation(home, supplied_file=None, *, detailed=False):
    home = disk_path(home)
    if supplied_file is not None:
        supplied_file = disk_path(supplied_file)
    totals = {"allocated": 0, "logical": 0, "files": 0}
    files = []
    seen = set()
    for path in home.rglob("*"):
        if path == supplied_file:
            continue
        try:
            info = path.lstat()
            identity = info.st_dev, info.st_ino
            if not stat.S_ISREG(info.st_mode) or identity in seen:
                continue
            physical = allocated_windows(path) if os.name == "nt" else info.st_blocks * 512
        except FileNotFoundError:
            continue
        seen.add(identity)
        totals["files"] += 1
        totals["logical"] += info.st_size
        totals["allocated"] += physical
        files.append((physical, path.relative_to(home).as_posix(), info.st_size))
    if detailed:
        totals["entries"] = [{"path": path, "logical": size, "allocated": physical}
                             for physical, path, size in sorted(files)]
    else:
        totals["largest_files"] = [{"path": path, "allocated": size} for size, path, _ in sorted(files, reverse=True)[:10]]
    return totals


def prepare_home(home):
    (home / "Documents").mkdir()
    if sys.platform.startswith("linux"):
        supplied = home / ".config/user-dirs.dirs"
        supplied.parent.mkdir()
        supplied.write_text('XDG_DOCUMENTS_DIR="$HOME/Documents"\n', encoding="utf-8")
        return supplied
    return None


def measure(directory, product, reference, binary, assets, screenshots, *, active=False):
    with temporary_home("rsi-bench-") as home:
        supplied_file = prepare_home(home)
        args = ["node", str(directory / "idle-shell.mjs"), product, str(home),
                str(reference), str(binary), str(assets)]
        if screenshots:
            args.append(str(screenshots / f"{product}.png"))
        if active and product == "blank":
            args.append("--active")
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as driver:
            try:
                line = driver.stdout.readline()
                if not line:
                    raise RuntimeError(f"{product} did not reach shell readiness")
                result = json.loads(line)
                roots = result.pop("roots")
                browser_root = result.pop("browserRoot")
                result.update(memory_samples=sample_family(roots, browser_root), home=allocation(home, supplied_file))
            finally:
                driver.stdin.close()
            if driver.wait() != 0:
                raise RuntimeError(f"{product} failed during shutdown")
    return result


def benchmark(directory, reference, binary, assets, screenshots):
    if screenshots:
        screenshots.mkdir(parents=True, exist_ok=True)
    runs = {product: measure(directory, product, reference, binary, assets, screenshots)
            for product in ("native", "blank", "reference")}
    native, baseline = runs["native"], runs["reference"]
    memory = family_comparison(runs, web=True)
    disks = measured_disks(reference, binary, assets)
    storage_target = baseline["home"]["allocated"]
    within_500_byte_floor = native["home"]["allocated"] <= 500
    storage_passed = (
        disks["disk_backed"]
        and native["home"]["allocated"] <= storage_target
        and native["home"]["logical"] <= baseline["home"]["logical"]
    )
    return {"workload": "idle_shell", "platform": sys.platform, "runs": runs,
            "native_binary": str(binary), "assets": str(assets),
            "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
            **memory,
            **disks, "idle_storage_target_bytes": storage_target,
            "within_500_byte_floor": within_500_byte_floor,
            "storage_passed": storage_passed, "passed": memory["memory_passed"] and storage_passed}

def measure_pair(name, directory, reference, binary, assets, screenshots, *, ceremony):
    """Run exactly one paired pass, with a fresh home for each product."""
    runs = {}
    with temporary_home("rsi-pair-") as root:
        for product in ("native", "reference"):
            home = root / f"{product}-home"
            home.mkdir()
            prepare_home(home)
            report = ((screenshots or root) / product).resolve()
            report.mkdir(parents=True, exist_ok=True)
            args = ["node", directory / f"{name}.mjs", product, home, reference, binary, assets, report]
            if ceremony:
                args.append("--ceremony")
            elif screenshots:
                args.append("--screenshots")
            subprocess.run(args, check=True, env={**os.environ, "RSI_MEMORY_PYTHON": sys.executable})
            filename = "ceremony.json" if ceremony else "result.json"
            result = json.loads((report / filename).read_text(encoding="utf-8"))
            if name == "file-preview" and not ceremony:
                result["diff_rows"] = json.loads((home / "diff-rows.json").read_text(encoding="utf-8"))
            runs[product] = result
    return runs
