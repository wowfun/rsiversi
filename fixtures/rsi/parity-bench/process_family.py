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


def windows_families(roots, samples):
    # One PerfProc snapshot contains PID, parent PID and private working set.
    script = r"""
$ErrorActionPreference="Stop"
$roots = @(%s)
for ($i=0; $i -lt %d; $i++) {
  $rows = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess,CreatingProcessID,WorkingSetPrivate
  $owned = [System.Collections.Generic.HashSet[uint32]]::new()
  foreach ($root in $roots) { [void]$owned.Add($root) }
  do {
    $previous = $owned.Count
    foreach ($row in $rows) {
      if ($row.IDProcess -and $owned.Contains($row.CreatingProcessID)) { [void]$owned.Add($row.IDProcess) }
    }
  } while ($owned.Count -gt $previous)
  $found = @($rows | Where-Object { $owned.Contains($_.IDProcess) })
  foreach ($root in $roots) { if ($root -notin $found.IDProcess) { throw "Process root $root missing from private working sets (observed $($found.IDProcess -join ","))" } }
  [pscustomobject]@{bytes=[int64](($found | Measure-Object WorkingSetPrivate -Sum).Sum); processes=$found.Count} | ConvertTo-Json -Compress
  if ($i+1 -lt %d) { Start-Sleep -Milliseconds 500 }
}
""" % (",".join(str(int(pid)) for pid in roots), samples, samples)
    raw = subprocess.check_output(
        ["powershell", "-NoProfile", "-NonInteractive", "-Command", script], text=True
    )
    return [json.loads(line) for line in raw.splitlines() if line.strip()]


def linux_family(roots):
    proc = Path("/proc")
    parents = {}
    for stat in proc.glob("[0-9]*/stat"):
        try:
            parents[int(stat.parent.name)] = int(stat.read_text().rsplit(")", 1)[1].split()[1])
        except (FileNotFoundError, ProcessLookupError):
            continue
    owned = set(roots)
    while descendants := {pid for pid, parent in parents.items() if parent in owned} - owned:
        owned.update(descendants)
    total = count = 0
    for pid in owned:
        try:
            lines = (proc / str(pid) / "smaps_rollup").read_text().splitlines()
        except (FileNotFoundError, ProcessLookupError):
            if pid in roots:
                raise
            continue
        total += next(int(line.split()[1]) for line in lines if line.startswith("Pss:")) * 1024
        count += 1
    return {"bytes": total, "processes": count}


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


def allocation(home):
    totals = {"allocated": 0, "logical": 0, "files": 0}
    files = []
    seen = set()
    for path in home.rglob("*"):
        if not path.is_file() or path.is_symlink():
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


def measure(directory, product, reference, binary, assets, samples, screenshots):
    with tempfile.TemporaryDirectory(prefix="rsi-bench-") as temp:
        home = Path(temp)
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
                if sys.platform == "win32":
                    memory = windows_families(roots, samples)
                elif sys.platform.startswith("linux"):
                    memory = []
                    for i in range(samples):
                        if i:
                            time.sleep(0.5)
                        memory.append(linux_family(roots))
                else:
                    raise RuntimeError("This workload supports Linux and Windows")
                result.update(memory_samples=memory, mean_bytes=statistics.mean(m["bytes"] for m in memory),
                              peak_bytes=max(m["bytes"] for m in memory), home=allocation(home))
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
    return {"workload": "idle_shell", "platform": sys.platform, "runs": runs,
            "native_binary": str(binary), "assets": str(assets),
            "memory_metric": "Private Working Set" if os.name == "nt" else "PSS",
            "mean_memory_ratio": avg, "peak_memory_ratio": peak, "memory_target": 10,
            "passed": min(avg, peak) >= 10 and native["home"]["allocated"] <= 500}
