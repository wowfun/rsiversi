# Paired workbench benchmarks

Run `python fixtures/rsi/parity-bench/run.py` from either platform with Node
and the browser dependencies installed for the Web product fixture. The runner
checks the reference checkout revision and uses its built client plugin. Set
`RSI_PLAYWRIGHT_EXECUTABLE_PATH` to select an installed Chromium executable.
Use `--output FILE` to keep the JSON measurements. A measured ratio below the
plan target returns a failing exit status.

The credential workload runs both shipped matchers synchronously inside one
browser document on the same deterministic 5,000 messages. Before timing it
compares every match offset and display string. The reported median uses
alternating measurement order after warm-up. This measures matching only.
Rendering, clipboard interaction and provider calls have separate checks.
