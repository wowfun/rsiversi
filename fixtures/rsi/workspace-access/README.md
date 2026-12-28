# Workspace access fixture

The deterministic resolver implements the public Execution location and admission
seams for Workspace registry and API tests. It lets those consumers vary metadata
visibility and authority without a real remote host. The fixture counts admission
requests and exposes the retained guards to check their lifetime across revocation
and cancellation. These observations cover controller access checks. Real SSH
connectivity and native filesystem enforcement need separate checks.

The `rsi-workspace` and `rsi-workspace-api` integration tests include this module
by path. Run their `workspace` test targets; no standalone Cargo workspace or
lockfile is needed here.
