# CI execution contracts

CI uses explicit Bash fail-fast and pipeline failure propagation on Unix;
Windows jobs retain PowerShell. Steps inherit their declared shell unless they
need a different interpreter. A failed pipeline producer fails its step even
when a downstream filter succeeds. Checkouts do not persist Git credentials.
Commands that resolve fixture paths or executable inputs assign their result
before exporting it; a declaration builtin must not hide a failed lookup.
Verification builds share workflow-level line-table debug information and
disabled incremental compilation. Debug assertions and source locations remain
available while native dependency graphs stay within runner disk capacity.
Windows workspace Clippy checks every target with `--keep-going`; a second
workspace `cargo check` is redundant. Executed native behavior remains separate.
Documentation uses a shallow checkout and fetches only a missing exact baseline
commit; archive validation reads that commit's tree without walking history.
Independent Desktop modes aggregate failures while attempting every mode.
Lockfile audit fails when Git cannot enumerate the tracked locks, including when
it emits a partial list before failing. Desktop acquires sandbox policy after
building its distributions and restores it after the dependent native probes.

Workflow steps source `standard-packages.sh` and pass its Bash array as quoted
arguments to Cargo alongside the explicit plugin Host selector. The Linux
job exercises the real extension transport and provider field mappings in
that package. Cargo expands the quoted package patterns. Every workspace
package outside the Meta conformance suite belongs to one whole-package
test job and one strict Clippy job. Targeted preflights do not count toward
this coverage.
Jobs that use `rg` for test discovery install ripgrep explicitly on Linux.

The paired product, foreground PTC, integrations and terminal probes each
resolve the Web bundle before starting their consumer. Each runs when its
own build and harness prerequisites succeed, even after a sibling fails.
Readiness logs are preserved before the build. Product and PTC failures
publish evidence before the integration probes. Neither PTC failure uploads
nor the combined archive include the staged executable.

Windows resident-Host tests run compiled artifacts through an ephemeral scheduled
task under the current user. Both Cargo and the Actions runner can impose Jobs
that forbid the Host's required breakaway. The task receives only the toolchain
environment, including the selected `RUSTUP_TOOLCHAIN` for registry crates.
When the parent does not export that variable, the runner resolves the active
workspace toolchain with Rustup before crossing the task boundary. The task
writes its output and exit status to a unique temporary directory,
has a bounded lifetime and is unregistered in `finally`. The same runner executes
the opt-in frontend watch test after checking its exact compiled test name.

`sandbox-policy.py prepare STATE full|apparmor` records the existing Linux sysctl
values before changing them. The full profile changes only supported userns and
AppArmor keys; the AppArmor profile requires its key. State is created exclusively
with mode 0600, flushed and synchronized before the first host mutation.
`restore STATE` accepts at most 4096 bytes, validates ownership and the exact
supported keys, attempts every recorded restoration, and removes the record only
after success. Missing state is an idempotent no-op; failed restoration retains it.
Scoped Bash steps source `sandbox-policy.sh full|apparmor`. This single owner
installs an EXIT trap before preparation, preserves the command's
failure status, and fails an otherwise successful step when restoration fails.
Desktop keeps its policy through its dependent steps and restores with `always()`.
Ordinary build steps do not acquire sandbox policy.

The slow ACP phase-budget, real Session Browser, and private-Git sandbox tests
remain locally opt-in. Their owning Linux jobs first assert each exact test name
exists, then execute it with `--ignored --exact`; successful zero-test runs fail
the existence gate. Browser tests consume the existing isolated Node, Chromium
and user-manager setup. Native macOS coverage remains a separate CI responsibility.
