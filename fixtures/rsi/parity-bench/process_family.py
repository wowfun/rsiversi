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

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from process_memory import SAMPLES, sample_family
from product_home import create_product_home, disk_path


def family_comparison(runs):
    products = {}
    for product in ("native", "reference"):
        rows = runs.get(product, {}).get("memory_samples", [])
        if len(rows) != SAMPLES or not all(
            type(row.get("bytes")) is int and type(row.get("browser_bytes")) is int
            and 0 < row["browser_bytes"] < row["bytes"] and row.get("processes", 0) >= 2
            for row in rows
        ):
            return {"status": "untested", "full_family_passed": False}
        totals = [row["bytes"] for row in rows]
        products[product] = {"mean_bytes": statistics.mean(totals), "sampled_peak_bytes": max(totals),
                             "host_mean_bytes": statistics.mean(row["bytes"] - row["browser_bytes"] for row in rows),
                             "browser_mean_bytes": statistics.mean(row["browser_bytes"] for row in rows)}
    native, reference = products["native"], products["reference"]
    avg = reference["mean_bytes"] / native["mean_bytes"]
    peak = reference["sampled_peak_bytes"] / native["sampled_peak_bytes"]
    passed = min(avg, peak) >= 10
    return {"mean_memory_ratio": avg, "peak_memory_ratio": peak, "memory_target": 10, "products": products,
            "samples_per_product": SAMPLES, "interval_ms": 500, "status": "passed" if passed else "failed",
            "full_family_passed": passed}


def browser_diagnostics(runs):
    blank = runs["blank"]
    assert all(run["browser"] == blank["browser"] for run in runs.values()), "different Chromium versions"
    floor = [row["browser_bytes"] for row in blank["memory_samples"]]
    assert len(floor) == SAMPLES and min(floor) > 0
    deltas = {}
    above_noise = True
    for product in ("native", "reference"):
        browser = [row["browser_bytes"] for row in runs[product]["memory_samples"]]
        assert len(browser) == SAMPLES
        deltas[product] = statistics.mean(browser) - statistics.mean(floor)
        above_noise &= min(browser) > max(floor)
    return {"about_blank_mean_bytes": statistics.mean(floor), "about_blank_range_bytes": [min(floor), max(floor)],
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


def measure(directory, product, reference, binary, assets, screenshots):
    with temporary_home("rsi-bench-") as home:
        supplied_file = prepare_home(home)
        args = ["node", str(directory / "idle-shell.mjs"), product, str(home),
                str(reference), str(binary), str(assets)]
        if screenshots:
            args.append(str(screenshots / f"{product}.png"))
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
            for product in ("native", "reference", "blank")}
    native, baseline = runs["native"], runs["reference"]
    memory = family_comparison(runs)
    disks = measured_disks(reference, binary, assets)
    storage_target = min(500, baseline["home"]["allocated"])
    storage_passed = disks["disk_backed"] and native["home"]["allocated"] <= storage_target
    return {"workload": "idle_shell", "platform": sys.platform, "runs": runs,
            "native_binary": str(binary), "assets": str(assets),
            "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
            **memory, **browser_diagnostics(runs),
            **disks, "idle_storage_target_bytes": storage_target,
            "storage_passed": storage_passed, "passed": memory["full_family_passed"] and storage_passed}
