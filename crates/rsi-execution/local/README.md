# rsi-execution-local

This library groups explicitly supplied native Sandbox, Process, Duplex, PTY and
Files capabilities into one Execution backend. It does not discover or replace
providers. Composition supplies an exact finite program catalog; each program
has an absolute executable path and a complete child environment. Missing
selectors fail closed. Distinct selectors may resolve to the same executable with
different environments; the opaque resolved program keeps that selection intact. No ambient PATH, HOME or environment lookup occurs.
The provider checks all invocation paths and environment bounds synchronously
without filesystem I/O or rewriting the executable spelling. The catalog
holds at most 128 selectors. Its 1 MiB limit counts the names and values
reported by [Process](../../rsi-process/core/README.md) for each program.
Launch framing counts only toward the individual environment limit.
It shares the
immutable catalog with the caller. Resolution copies only the selected program
and its child environment for launch-specific preparation. Sandbox owns
file admission when preparing the actual process; missing, directory or
nonexecutable Unix targets fail there. This preserves multicall argv[0] and
native Windows application execution aliases.
Preparation applies Sandbox-owned temporary-directory selection to that
program's environment, then freezes it into the opaque plan. The pinned
provider moves both into one [native launch](../../rsi-process/core/README.md).
Sandbox preparation capacity
is preserved as `ProcessError::Capacity`; other preparation failures retain
their typed Sandbox cause under the [Process error contract](../../rsi-process/core/README.md).
No preparation failure opens a process.

Workspace coordinate canonicalization uses this machine only. Each admitted
lookup runs the physical path and final directory checks together on one
blocking worker, including a complete [directory list](../protocol/README.md).
The final check rejects a newly observed symlink. Canonical Windows drive paths use
the shared native path representation from `rsi-workspace-path`, so Execution
coordinates and durable workspace coordinates name the same canonical directory.
Only an already canonical filesystem path is normalized; this does not admit
UNC or device aliases into Files or private storage.
The adapter cannot be constructed
as an SSH backend: `provider()` always issues Local coordinates with zero target
revision and connection epoch. Native process owners retain the
whole provider tuple through settlement. Start admission settles at verified
publication; a running terminal cannot hold a completed start grant open. Existing native provider retirement
can still reject a pinned operation; the adapter never substitutes a new provider.

Tests exercise the public Execution lease with the real Linux native providers,
explicit temporary workspaces and isolated child environments. The Windows
directory test includes the verbatim canonical drive spelling returned by the OS.
Scripted core tests
cover lost replies and admission revocation separately from native process evidence.
