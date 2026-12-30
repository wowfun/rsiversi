# rsi-node

- Follow [the root architecture](../../docs/architecture.md).
- Keep `rsi-node` a pure base capability family: never depend on `crates/rsi/*`,
  `crates/rsi-agent/*`, `crates/rsi-jobs/*`, `crates/rsi-tools/*`, or `apps/*`.
- Never execute model-supplied paths or bypass `Process` + `Sandbox` for
  runtime worker execution. Use the [runtime contract](core/README.md) to
  select operator-configured binaries or discover them from startup PATH.
  Probe with `env_clear()`, strict platform
  allowlist, null `stdin`/`stderr`, 1 MiB cap, five-second timeout, and
  deterministic kill-and-wait reaping.
