# rsi-node-runtime

Owns `rsi.node.runtime` (`NodeRuntimeConfiguration`, `NodeRuntime`,
`NodeRuntimeContract`, `NodeRuntimeFactory`, `UpdateMode::RestartRequired`).

Static `prepare` validates an absolute native `node` binary path (rejecting
`.cmd`/`.bat` batch wrappers) and an explicit platform environment allowlist
(`SystemRoot`, `WINDIR`, `COMSPEC`, `PATHEXT`, `TEMP`, `TMP`, `USERPROFILE`,
`LOCALAPPDATA`, `APPDATA` case-insensitively on Windows; `HOME`, `TMPDIR`,
`PATH`, `LANG`, `LC_ALL`, `SSL_CERT_FILE`, `SSL_CERT_DIR` on Unix; rejecting
`NODE_*`, `LD_*`, `DYLD_*`, NUL bytes, and duplicates) without spawning or
probing any process.

`activate` canonicalizes the operator-configured regular executable file and
runs an out-of-band startup probe checking `process.versions.node >= 22.18.0`
and matching `process.arch` under `env_clear()` plus the allowlisted
environment, null `stdin`/`stderr`, a 1 MiB stdout cap, and a five-second
timeout. On timeout, overflow, or read error, `activate` explicitly kills and
reaps (`kill` + `wait`) the probe child before returning an error so no zombie
process survives. When disabled or absent from a Profile, zero probing or
process creation occurs.

Actual runtime workers (`rsi-plugin-host`, `rsi-agent-program`) consume the
verified canonical path and environment from `NodeRuntimeContract` and spawn
workers strictly through `Process` and `Sandbox`.
