# Paired workbench benchmarks

Run `python fixtures/rsi/parity-bench/run.py` from either platform with Node
and the browser dependencies installed for the Web product fixture. The runner
checks the reference checkout revision and uses its built client plugin. Set
`RSI_PLAYWRIGHT_EXECUTABLE_PATH` to select an installed Chromium executable.
Use `--output FILE` to keep the JSON measurements. A measured ratio below the
plan target returns a failing exit status.
Use `--reference PATH` for a native-filesystem build of the pinned checkout.

The credential workload runs both shipped matchers synchronously inside one
browser document on the same deterministic 5,000 messages. Before timing it
compares every match offset and display string. The reported median uses
alternating measurement order after warm-up. This measures matching only.
Rendering, clipboard interaction and provider calls have separate checks.

The `--shell` workload starts each product in its own empty home using the
selected native release binary and Web assets. It samples the resident browser
and host process trees after the first interactive shell appears. Windows reads
private working sets from PerfProc. Linux sums process PSS from smaps_rollup.
The report includes cold launch-to-shell latency and allocated regular-file
bytes in each product home, including the largest files by physical size.
The browser profile and reference source tree
are outside both homes. This workload covers the idle shell.
