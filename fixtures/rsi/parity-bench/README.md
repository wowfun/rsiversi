# Paired workbench benchmarks

Run `python fixtures/rsi/parity-bench/run.py` from either platform with Node
and the browser dependencies installed for the Web product fixture. The runner
checks the reference checkout revision and uses its built client plugin. Set
`RSI_PLAYWRIGHT_EXECUTABLE_PATH` to select an installed Chromium executable.
Use `--output FILE` to keep the JSON measurements. A measured ratio below the
plan target returns a failing exit status.
Use `--reference PATH` for a native-filesystem build of the pinned checkout.
With `--screenshots`, a readiness failure also captures the visible page.

The runner owns the reference checkout location. The idle-shell driver owns
the external process's home override and launch announcement. Those two
fixture entry points may name the compared product. The product and shared
measurement helpers remain subject to the external-coupling check.

The credential workload runs both shipped matchers synchronously inside one
browser document on the same deterministic 5,000 messages. Before timing it
compares every match offset and display string. The reported median uses
alternating measurement order after warm-up. This measures matching only.
Rendering, clipboard interaction and provider calls have separate checks.

The `--shell` workload starts each product in its own fresh home using the
selected native release binary and Web assets. It samples the resident browser
and host process trees when the New Session button becomes actionable in
both shells. The actionability check leaves the idle view open. Windows reads
private working sets from PerfProc. Linux sums process PSS from smaps_rollup.
Each sample identifies the part of that total belonging to the browser and its
descendants, using the same process snapshot.
The report includes cold launch-to-shell latency and allocated regular-file
bytes in each product home, including the largest files by physical size.
The browser profile and reference source tree are outside both homes. On
Linux both homes start with an enabled Documents directory. Its supplied XDG
user-directory setting is excluded from product-owned disk usage. Set
`TMPDIR` to a directory on a disk-backed Linux
filesystem for storage measurements. The report records that filesystem,
checks allocation against both 500 bytes and the reference home, and reports
the memory and storage results separately. The executable digest identifies
the measured build independently of the native checkout revision recorded at
run time. This workload covers the idle shell.
