"""Resident Linux PSS and Windows private working set for a product family."""
import json
from pathlib import Path
import subprocess
import sys
import time

SAMPLES = 5


def windows_families(roots, browser_root, samples):
    script = Path(__file__).with_name("windows-process-family.ps1")
    raw = subprocess.check_output(
        ["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned", "-File", str(script),
         "-RootIds", ",".join(map(str, roots)), "-BrowserRoot", str(browser_root), "-Samples", str(samples)],
        text=True,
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


def sample_family(roots, browser_root):
    if sys.platform == "win32":
        return windows_families(roots, browser_root, SAMPLES)
    if not sys.platform.startswith("linux"):
        raise ValueError("Whole-family sampling requires Linux or Windows")
    rows = []
    for index in range(SAMPLES):
        if index:
            time.sleep(0.5)
        rows.append(linux_family(roots, browser_root))
    return rows


def find_child(parent, marker):
    """Identify the product Host or desktop renderer launcher by its actual parent and command."""
    if sys.platform == "win32":
        script = (
            f"$p = Get-CimInstance Win32_Process -Filter 'ParentProcessId={int(parent)}'; "
            "ConvertTo-Json -Compress -InputObject @($p | Select-Object ProcessId,CommandLine)"
        )
        records = json.loads(subprocess.check_output(
            ["powershell", "-NoProfile", "-NonInteractive", "-Command", script], text=True))
        matches = [int(row["ProcessId"]) for row in records
                   if marker.lower() in (row["CommandLine"] or "").replace(chr(92), "/").lower()]
    else:
        matches = []
        for entry in Path("/proc", str(parent), "task").glob("*/children"):
            for pid in entry.read_text().split():
                try:
                    args = Path("/proc", pid, "cmdline").read_bytes().split(b"\0")
                except FileNotFoundError:
                    continue
                if any(marker.encode() in arg for arg in args):
                    matches.append(int(pid))
    if len(matches) != 1:
        raise RuntimeError(f"Expected one matching product child of {parent}, found {len(matches)}")
    return matches[0]


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("browser", type=int)
    owner = parser.add_mutually_exclusive_group(required=True)
    owner.add_argument("--hosts", type=int, nargs="+")
    owner.add_argument("--host-child")
    owner.add_argument("--identify-child")
    args = parser.parse_args()
    if args.identify_child:
        print(find_child(args.browser, args.identify_child))
        sys.exit(0)
    hosts = args.hosts or [find_child(args.browser, args.host_child)]
    print(json.dumps(sample_family([args.browser, *hosts], args.browser)))
