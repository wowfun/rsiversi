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

`activate` re-runs `configuration.validate()`, canonicalizes the
operator-configured regular executable file, sets the probe working directory to
the executable's parent directory, and runs an out-of-band startup probe
checking `process.versions.node >= 22.18.0` and matching `process.arch` under
`env_clear()` plus the allowlisted environment, null `stdin`/`stderr`, a 1 MiB
stdout cap, and a five-second timeout. The probe verifies that the canonicalized
regular executable responds with a compatible Node version and architecture; it
does not cryptographically attest native binary identity or pin an immutable
inode across later reopens. Executable configuration edits are operator-only:
`host_profile` Agent callers cannot modify `rsi.node.runtime` or
`rsi.agent.program.runtime` configurations (including while disabled or under
custom leaf aliases). On timeout, overflow, or read error, `activate` explicitly
kills and reaps (`kill` + `wait`) the probe child before returning an error so no
zombie process survives. When disabled or absent from a Profile, zero probing or
process creation occurs.

Actual runtime workers (`rsi-plugin-host`, `rsi-agent-program`) consume the
verified canonical path and environment from `NodeRuntimeContract` and spawn
workers strictly through `Process` and `Sandbox`.

## Automatic discovery

Capture absolute, nonempty PATH entries at Host startup without I/O. On the
first Local preparation, canonicalize directories in order. Exclude the
temporary home, every active workspace root and all descendants from both
the directory and resolved executable. A user tools directory outside those
trees is eligible. On Unix the directory must forbid group and other writes
unless sticky and root-owned. The regular executable must belong to the
effective user or root. Resolve only `node` (`node.exe` on Windows), with no
batch or shell fallback. Use the same bounded version and architecture probe
as explicit configuration, with an empty Unix environment or the Windows
system directory variables. Check the selected directory and binary against
each subsequent caller's roots before reuse. An unavailable runtime fails
the Tool preparation. It does not prevent Host startup.
