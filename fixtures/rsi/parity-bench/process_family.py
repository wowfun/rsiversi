"""Resident product process-family memory and product-owned file allocations."""

import ctypes
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time


def windows_families(roots, browser_root, samples):
    # One PerfProc snapshot contains PID, parent PID and private working set.
    script = r"""
$ErrorActionPreference="Stop"
$roots = @(%s)
$browserRoot = %d
for ($i=0; $i -lt %d; $i++) {
  $rows = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess,CreatingProcessID,WorkingSetPrivate
  $owned = [System.Collections.Generic.Dictionary[uint32,bool]]::new()
  foreach ($root in $roots) { $owned[[uint32]$root] = $root -eq $browserRoot }
  do {
    $previous = $owned.Count
    foreach ($row in $rows) {
      if ($row.IDProcess -and !$owned.ContainsKey($row.IDProcess) -and $owned.ContainsKey($row.CreatingProcessID)) {
        $owned[$row.IDProcess] = $owned[$row.CreatingProcessID]
      }
    }
  } while ($owned.Count -gt $previous)
  $found = @($rows | Where-Object { $owned.ContainsKey($_.IDProcess) })
  $browser = @($found | Where-Object { $owned[$_.IDProcess] })
  foreach ($root in $roots) { if ($root -notin $found.IDProcess) { throw "Process root $root missing from private working sets (observed $($found.IDProcess -join ","))" } }
  [pscustomobject]@{
    bytes=[int64](($found | Measure-Object WorkingSetPrivate -Sum).Sum)
    browser_bytes=[int64](($browser | Measure-Object WorkingSetPrivate -Sum).Sum)
    processes=$found.Count
  } | ConvertTo-Json -Compress
  if ($i+1 -lt %d) { Start-Sleep -Milliseconds 500 }
}
""" % (",".join(str(int(pid)) for pid in roots), int(browser_root), samples, samples)
    raw = subprocess.check_output(
        ["powershell", "-NoProfile", "-NonInteractive", "-Command", script], text=True
    )
    return [json.loads(line) for line in raw.splitlines() if line.strip()]


def linux_family(roots, browser_root):
    proc = Path("/proc")
    parents = {}
    for stat in proc.glob("[0-9]*/stat"):
        try:
            parents[int(stat.parent.name)] = int(stat.read_text().rsplit(")", 1)[1].split()[1])
        except (FileNotFoundError, ProcessLookupError):
            continue
    owned = {pid: pid == browser_root for pid in roots}
    while descendants := {pid: owned[parent] for pid, parent in parents.items() if parent in owned and pid not in owned}:
        owned.update(descendants)
    total = browser_bytes = count = 0
    for pid, in_browser in owned.items():
        try:
            lines = (proc / str(pid) / "smaps_rollup").read_text().splitlines()
        except (FileNotFoundError, ProcessLookupError):
            if pid in roots:
                raise
            continue
        pss = next(int(line.split()[1]) for line in lines if line.startswith("Pss:")) * 1024
        total += pss
        if in_browser:
            browser_bytes += pss
        count += 1
    return {"bytes": total, "browser_bytes": browser_bytes, "processes": count}


if os.name == "nt":
    from ctypes import wintypes
    import msvcrt

    class FileStandardInfo(ctypes.Structure):
        _fields_ = [("allocation", ctypes.c_int64), ("size", ctypes.c_int64),
                    ("links", wintypes.DWORD), ("delete_pending", ctypes.c_ubyte),
                    ("directory", ctypes.c_ubyte)]

    def allocated_windows(path):
        with path.open("rb") as file:
            info = FileStandardInfo()
            handle = wintypes.HANDLE(msvcrt.get_osfhandle(file.fileno()))
            if not ctypes.windll.kernel32.GetFileInformationByHandleEx(handle, 1, ctypes.byref(info), ctypes.sizeof(info)):
                raise ctypes.WinError()
            return info.allocation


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


def allocation(home, supplied_file=None):
    totals = {"allocated": 0, "logical": 0, "files": 0}
    files = []
    seen = set()
    for path in home.rglob("*"):
        if path == supplied_file or not path.is_file() or path.is_symlink():
            continue
        try:
            stat = path.stat()
            identity = stat.st_dev, stat.st_ino
            if identity in seen:
                continue
            physical = allocated_windows(path) if os.name == "nt" else stat.st_blocks * 512
        except FileNotFoundError:
            continue
        seen.add(identity)
        totals["files"] += 1
        totals["logical"] += stat.st_size
        totals["allocated"] += physical
        files.append((physical, path.relative_to(home).as_posix()))
    totals["largest_files"] = [{"path": path, "allocated": size} for size, path in sorted(files, reverse=True)[:10]]
    return totals


def prepare_home(home):
    (home / "Documents").mkdir()
    if sys.platform.startswith("linux"):
        supplied = home / ".config/user-dirs.dirs"
        supplied.parent.mkdir()
        supplied.write_text('XDG_DOCUMENTS_DIR="$HOME/Documents"\n', encoding="utf-8")
        return supplied
    return None


def measure(directory, product, reference, binary, assets, samples, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-bench-") as temp:
        home = Path(temp)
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
                if sys.platform == "win32":
                    memory = windows_families(roots, browser_root, samples)
                elif sys.platform.startswith("linux"):
                    memory = []
                    for i in range(samples):
                        if i:
                            time.sleep(0.5)
                        memory.append(linux_family(roots, browser_root))
                else:
                    raise RuntimeError("This workload supports Linux and Windows")
                result.update(memory_samples=memory, mean_bytes=statistics.mean(m["bytes"] for m in memory),
                              peak_bytes=max(m["bytes"] for m in memory), home=allocation(home, supplied_file))
            finally:
                driver.stdin.close()
            if driver.wait() != 0:
                raise RuntimeError(f"{product} failed during shutdown")
    return result


def benchmark(directory, reference, binary, assets, screenshots):
    if screenshots:
        screenshots.mkdir(parents=True, exist_ok=True)
    runs = {product: measure(directory, product, reference, binary, assets, 5, screenshots)
            for product in ("native", "reference")}
    native, baseline = runs["native"], runs["reference"]
    avg = baseline["mean_bytes"] / native["mean_bytes"]
    peak = baseline["peak_bytes"] / native["peak_bytes"]
    disks = measured_disks(reference, binary, assets)
    storage_target = min(500, baseline["home"]["allocated"])
    storage_passed = disks["disk_backed"] and native["home"]["allocated"] <= storage_target
    memory_passed = min(avg, peak) >= 10
    return {"workload": "idle_shell", "platform": sys.platform, "runs": runs,
            "native_binary": str(binary), "assets": str(assets),
            "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
            "mean_memory_ratio": avg, "peak_memory_ratio": peak, "memory_target": 10,
            **disks, "idle_storage_target_bytes": storage_target,
            "memory_passed": memory_passed, "storage_passed": storage_passed,
            "passed": memory_passed and storage_passed}
