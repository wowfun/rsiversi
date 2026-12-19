---
name: Independent CI failure domains
comment: Product-owned verification jobs with one required aggregate status
---

## Problem

One Unix matrix job combined `rsi-meta` conformance with every non-meta
workspace lint and test. A failure therefore obscured the owning product,
repeated unrelated work on both operating systems, and coupled changes to the
foundation's single conformance authority with consumer verification. Branch
protection also needs one stable status without making the aggregate a place
that silently omits a newly added job.

## Decision

The complete workflow runs on pull requests, pushes to `main`, and manual
dispatch. Concurrency separates event types and identifies a pull request by
number, so a manual diagnostic cannot cancel its required checks. Feature-branch
pushes do not compete with the pull request's merge-tree verification. Document
archive validation uses the pull request base, push predecessor, or `origin/main`
for a manual run; an absent event field must not become an empty base reference.
The preparation step shallow-fetches a missing exact commit (including a force-push
predecessor) and verifies it without requiring ancestry or full repository history. Only the all-zero
first-push predecessor is empty. Documentation structure, archive notes,
architecture, rustdoc and doctests have independent outcomes. A baseline fetch
failure affects notes only; product lint does not suppress unrelated tests.

The foundation conformance command also collects independent step failures.
Its ELF export inspection depends only on the echo-bidi release build, so a
Clippy failure cannot suppress either tests or a successfully built artifact's
inspection. Failed build prerequisites are reported explicitly instead of
inspecting a stale artifact from a previous run.

CI uses independent jobs for documentation, `rsi-meta` conformance, Base
services, `rsi-ai`, `rsi-agent`, the standard `rsi` product, repository tools,
dependency audit, lockfile consistency, and Windows `rsi-meta`.
An independent Windows Server job uses whole-workspace Clippy for compilation
and lint, with separate native behavior checks. Supported native mechanics and explicit
unsupported boundaries both require executed tests, including a built CLI's
preservation of old data. Their independent outcomes remain required by the
aggregate; compilation alone cannot substitute for either boundary. The
[workflow](../../../../.github/workflows/ci.yml) owns the package selectors and
step budgets. This gate does not establish Windows 11, ordinary-user application,
GUI or sandbox support; foundation conformance remains with the existing Windows
conformance job.
The Windows gate executes unfiltered targets of affected packages. Native-backend
fixtures are admitted only on their implemented platforms; pure SQL, parser and
cache tests remain portable. Focused refusal preflights cannot replace those
default suites. Structural selector tests reject compile-only commands, target
selectors and trailing test-harness arguments without freezing test counts.
Windows lint covers all workspace targets, independently of the executed package
suites. Baseline receipts use LF on every host.
Clippy already type-checks that same graph with `--keep-going`, so repeating it
through `cargo check` provides no additional target coverage. Explicit Bash
defaults propagate pipeline producer failures without per-step shell setup;
Windows jobs override that default with PowerShell. Checkouts discard their
credential helper before running repository code.
Fixture-path and executable lookups assign before export, because an export
builtin otherwise replaces the lookup's failure status with its own success.
Documentation reuses its own Cargo cache. The audit executable has a separate
cache keyed by its pinned version and runner, so product-lock changes do not
force a tool rebuild. Independent Desktop modes collect failures across the
loop and fail the step after attempting every mode; one broken surface cannot
hide later acceptance evidence. Native input reacquires only explicitly stale
WebDriver targets rejected before dispatch, preserving the unknown-outcome fence.
Windows repository-tool tests have a separate required job, keeping default
coverage and timeout headroom without shaving product-check deadlines to fit the
hosted runner's limit.
Both product and repository-tool Windows jobs verify AMD64 before admitting the
native toolchain. Native filesystem behavior has at least ten minutes of step
budget; the owning workflow retains aggregate setup headroom within the hosted
runner limit. These are deadlines, not claims about measured remote CI time.
Desktop's test deadline includes compilation of its own cold native feature
graph. Earlier workspace checks and differently selected product tests do not
establish that this graph is ready to execute; narrowing its test targets would
hide required behavior rather than remove that build cost.
SSH native lifecycle, cache/execution, watchdog, source-reader and actual-SSH
checks have independent steps after their shared toolchain, helper and native
prerequisites. The native manager/namespace preflight does not require the helper
artifact; helper failure cannot suppress that independent evidence.
A failed check remains required but does not suppress unrelated
checks. Guarded prerequisites have unique step identities checked alongside their
references, so a renamed ID cannot silently suppress dependent verification.
The native cache target includes its internal publication-race tests, explicitly
opts into native filesystem requirements, and removes the job's enlarged stack
setting. Its harness cases run serially: unrelated concurrent forks can briefly
inherit another case's writable staging descriptor and refuse exec with `ETXTBSY`.
The case-owned concurrency remains exercised; production execution does not retry.
Windows credential writer fixtures start a new bounded attempt only after the
typed pre-mutation lock-admission timeout, preserving all concurrent records and
the separate held-lock deadline assertion. Unknown mutation outcomes still fail
immediately. Native ConPTY tests serialize their PowerShell fixture cases with
asynchronous admission: simultaneous cold shells exhausted readiness deadlines on
fresh Windows runners while a later-starting case succeeded. Internal cancellation
and backpressure still run concurrently; production concurrency and readiness
deadlines do not change. Checkout, toolchain and cache actions have their own SSH deadlines;
the job budget covers these along with the verification steps.
Base independently compiles and exercises UDS test-support contracts on Linux;
its ignored timing report remains opt-in.
Home clipboard input fairness uses a controlled pending future rather than racing
the native helper deadline against full-frame rendering. The native PTY fixture
still exercises timeout and cleanup; asynchronous input and actual helper lifetime
have separate causal witnesses.
Conformance remains the only command that enumerates the foundation test
surface and runs on Linux, macOS, and Windows. Product lint and tests run in
their product jobs; the Base job owns `rsi-host` and every Base service family,
while the standard product has its own end-to-end Headless boundary. The Agent
job exercises the same feature-unified graph as its ordinary package
tests; it does not repeat a command-line feature that another workspace member
already enables. SQLite reader and GUI frame instrumentation have explicit
`test-support` lint and behavior-test steps in their respective owning jobs.
Small deterministic invariants run there; larger timing reports remain opt-in.
Repository-wide formatting runs once in the repository-tools
job rather than being charged to every platform-specific foundation
conformance run. Repository `code-check` is an optional diagnostic and does not
run in CI.

Linux user-namespace policy is relaxed only for native Sandbox enforcement and
standard-product tests that activate the required backend. Compilation and
linting run first under the runner policy; each test step restores every
changed sysctl on exit. The isolated frontend smoke activates the same backend
inside its own scoped policy lifetime, with build and request failure logs
retained before restoration. The deterministic required-backend failure test also
runs without relaxing policy.

Whole-package lint/test commands establish a package's single CI owner. A
focused integration or environment preflight in a consuming product job does
not transfer that ownership; the coverage check recognizes whole-target commands
rather than treating every package selector as another owning test suite. Every
owner must select the package for both Clippy and executed whole-target tests;
compile-only or focused preflights cannot satisfy that requirement. The Linux SSH
job owns the Execution and SSH families, including the helper executable. Native
SSH preflights restore any temporarily relaxed namespace sysctl after completion.

The Linux desktop job owns native admission, paired asset checks, independent
build-family compatibility, frame-ACK failure, document-close deadlines, and the normal conversation
close/restart path. It prepares the paired distributions before running scenarios.
The primary and independent-family builds have separate step budgets. Different
Rust flags invalidate Cargo fingerprints, so the foreign family cannot be budgeted
as an incremental rebuild. The job budget includes both possible cold builds;
only the scenario that consumes the foreign family depends on its success.
Independent desktop fault scenarios require a successful shared build and run even
when another scenario fails; missing-ACK and close-deadline checks do not depend
on sandbox preflight. Tool-using scenarios additionally require that preflight.
Their phase diagnostics and bounded redacted child logs are always uploaded.
Sandbox preflight follows the distribution builds. Policy remains active only
through the dependent native scenarios and is restored by an always-running final step.
The browser job also runs the shared document typecheck and ownership
tests before product interaction.

Session API oracle/pressure evaluation has its own driver-build and execution
steps, independent of standard unit/TUI outcomes, with always-uploaded evidence.
Its execution budget includes cold oracle fault checks and three task deadlines.
Desktop diagnostic unit tests run after the native scenarios, so a diagnostic
assertion cannot suppress otherwise available WebKit evidence.

Verification CI disables incremental builds and retains line tables
instead of full debug information for development and test artifacts. Full-debug
Base artifacts exhausted a runner's disk after cache restoration; one workflow
profile prevents that class of storage failure across native jobs without
duplicating per-job settings. Independent development builds inherit the same settings. This
bounds hosted-runner disk use while preserving source locations in backtraces;
full debugger variable inspection remains a local build choice. Capacity readings
before evaluation distinguish resource exhaustion from oracle behavior.

The browser job caches root workspace dependencies and installed Rust tools;
dependency audit caches its pinned executable independently of product locks and
caches registry data without a target directory. Tool installation stays locked.
Standalone fixtures keep their own lockfiles and targets. Audit enumerates
Git-tracked lockfiles, fetching registry and advisory evidence for every graph
as required by the [independent audit decision](2026-10-14-independent-lockfile-audit-index.md).
A separate read-only lockfile gate discovers workspace
roots through Cargo and runs full locked metadata, aggregating stale, missing
and orphaned lock diagnostics. Discovery uses current authored files regardless
of staging: deleted manifests do not create phantom workspace roots, while
surviving workspaces still require their lockfiles. Its explicit online mode fetches dependencies;
local verification defaults to offline. This detects manifest drift that a
vulnerability audit of old dependency versions cannot establish.
The lockfile job also installs the source bootstrap's pinned npm tools with
`npm ci --ignore-scripts`. Declaration-equality tests catch pin drift, while
the install establishes that npm accepts the resolved package and integrity data.

Platform-dependent filesystem and process fixtures cannot establish portable
behavior merely because their input types compile. Git metadata equality also
requires deterministic fixture maintenance, not a weaker equality assertion.

Acceptance uploads retain diagnostics and build identities while excluding the
native executable copies used to freeze scenarios. The owning fixtures record
those hashes before execution, including failure paths; desktop uploads also
retain its distribution receipt, frozen input manifest, and build log.
The paired addon archive likewise excludes its produced example and frozen
browser copy: uploading both duplicates execution inputs without improving the
retained hash, receipt, build-log or browser evidence.
Early retention covers readiness command logs before the paired build and Web
product failure captures and Workflow reports before independent integration probes.
Waiting for those probes delayed diagnosis despite completed failing steps.
The [Web fixture contract](../../../../fixtures/rsi/web-product/README.md) owns
that evidence boundary. The final archive still retains the complete step
outcomes and visual evidence.

The always-running `ci-required` job depends on every independent contract and
consumes the complete `needs` object, failing if it is empty or any result is
not `success`. There is no second per-job result mapping. A repository-tool test derives the set
of top-level workflow jobs and proves that the aggregate names every other job,
so adding a job without aggregation is a test failure. Behavior tests execute
the actual aggregate script with successful, failed, cancelled, skipped and
missing results.

The manual package-repository workflow has the same deadline and unique-guard
checks as verification CI. Web and native producers run independently; signing
requires both to succeed and runs in the protected release environment.
Artifact consumers are guarded by the exact successful producer, not merely
toolchain setup; a compilation failure cannot masquerade as a missing test file.

## Alternatives considered

Keeping a single workspace matrix was rejected because its apparent simplicity
hides ownership and duplicates Linux-only feature checks on macOS. Making every
individual status a branch-protection requirement was rejected because job
renames and matrix expansion would turn repository policy into a second CI
inventory. Reimplementing `rsi-meta` package enumeration in separate jobs was
rejected because it would create competing conformance authorities.

Combining the product jobs behind a shared dispatcher was rejected: removing
setup lines would introduce conditional routing without measured critical-path
savings. Dropping browsers or the desktop's second build would discard distinct
platform and build-family evidence. Native executables dominate the measured
acceptance archives, so excluding those copies removes upload work without
weakening the scenarios or adding another packaging mechanism.

Verification prerequisites are the actual toolchain and build steps. A failed
cache action remains a job failure but does not suppress otherwise runnable
checks. SSH lint, package tests and native consumers remain independent once
their prerequisites succeed. Setup, compilation and native commands each have
explicit deadlines; the default-stack cache check precedes slower native probes
so those probes do not delay its first failure evidence.
Workspace lock discovery includes nonignored new files before staging,
so staging alone does not change the set of checked workspaces.

## Consequences

Failures report the owning product directly and independent jobs can execute in
parallel. Checkout, toolchain, cache setup, and some dependency compilation are
repeated across jobs in exchange for isolated evidence. This cost has not been
measured closely enough to call it small or bounded; job consolidation requires
CI timing evidence and must preserve product failure ownership. `ci-required`
remains a stable protection seam, and its topology test prevents silent
weakening when the workflow grows.
Feature branches without a pull request require manual dispatch, which GitHub
only exposes after the workflow exists on the default branch. Evidence archives
identify the tested binaries but cannot restore them for exact binary replay.
Cache and artifact timing improvements require measured runs; smaller archives
alone do not establish an application or CI latency improvement.
Windows Desktop adapter tests run with repository/application tooling so the
resident-product job remains within the runner limit. CLI/catalog tests compile
once and every emitted test artifact executes outside Cargo's Job; failures
accumulate across artifacts. Minimal installer checks run on Windows and Linux.
Fixture path discovery runs from the repository root even when its consuming
browser command runs in the fixture directory.
Job deadlines cover the sum of explicit step deadlines plus ten minutes of setup
headroom, including conditionally selected platform steps. Every browser job
command has an explicit step deadline; setup actions share the headroom. The repository budget
test enforces this lower bound when steps are added and rejects explicit job
deadlines above the [GitHub-hosted runner limit](https://docs.github.com/en/actions/reference/limits)
of 360 minutes, including jobs without explicit step deadlines. A budget that
cannot satisfy both constraints requires splitting work instead of raising the
deadline beyond the platform limit. These checks validate configured deadlines,
not observed execution time or the sufficiency of setup headroom. The desktop
independent-family acceptance remains required; making it fail-soft would lose that
acceptance evidence without demonstrating a timing improvement.

The Web build, browser acceptance and paired-bundle integration probes have
separate step deadlines, outcomes and logs. Both consumers depend only on a
successful shared build and their environment prerequisites; a browser assertion
failure does not skip ACP/LSP/addon evidence. Namespace policy is restored by
each step that needs it. Browser consumers also name the independent shared
fixture-package installation prerequisite; none assumes another test step
completed its npm setup.
Product fixture readiness regressions run independently after fixture packages
and engines are installed. Their failure does not suppress paired-product probes;
their outcome and log identify a fixture boundary before expensive product builds.

The Web terminal fixture has its own step deadline, outcome and evidence archive.
It reuses the main product build when present, and can still run after later main
fixture failures. Its own namespace-policy preflight is restored at step exit.

Workflow browser acceptance has its own prerequisite-conditioned outcome and
retains an explicit Dock scope. The full fixture keeps its inline navigation
assertions available separately: a passing Dock run cannot stand in for that
boundary. This gives canonical history, Node execution and cleanup an automated
gate with bounded CI scope. The full fixture also exercises inline navigation;
local full-scope evidence does not expand what the Dock-only CI gate proves.
Fixture unit discovery includes the Workflow configuration helpers. Desktop
acceptance supplies Node explicitly and preserves its separate Workflow report.

Ordinary resident smoke compiles its integration executable in a separate
twenty-minute step, then allows ten minutes for its runtime scenarios. The
protocol gate meta-test pins its baseline, failure guard and five-minute bound.

Queued SSH publication cleanup belongs to the client's retained-result owner.
A capacity probe is itself a preparation: it can win the final target slot and
cause the supposedly retained preparation to be refused. Observing the actual
publication channel avoids that competing mutation. Client tests cover both
abandonment positions; the native helper test separately proves that real plan
destruction releases all twenty slots and permits a process to run.

The standard native selection names the plugin Host directly. The real
transport and provider-field cases travel with the product on every push.
A separate dispatch requiring a revision of another repository makes this
evidence depend on publication order and leaves ordinary changes unchecked.
Package compatibility outside this repository remains with the package owner.
