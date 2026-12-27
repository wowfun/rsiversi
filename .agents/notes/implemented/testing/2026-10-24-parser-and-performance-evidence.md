---
name: Separate parser robustness and report-only performance evidence
---

## Problem

Deterministic generated tests do not explore arbitrary parser input, and existing
ignored performance probes had no routine evidence collection. Conversely, real
HTTP idle/flush tests cannot be made equivalent by pausing a Tokio clock.

## Decision

The isolated parser-fuzz fixture calls feature-gated parser-only seams without
filesystem mutation or network. Its corpus also runs deterministically in the
owning crates. The weekly/manual Linux performance workflow retains raw Store,
GUI and terminal measurements plus provenance. Mechanical correctness remains
asserted; elapsed time has no universal pass threshold. Existing paused-time
deadline-owner tests and the real HTTP transport probes remain separate evidence.
The fixture lock shares product dependency resolutions. Performance output lives
outside Cargo caches and must contain actual measurements as well as successful
process exits; otherwise a removed test filter could silently erase coverage.
Admission unit tests also run in ordinary CI with nonempty discovery. Their
platform probe is isolated from subprocess mocks because Python's platform
discovery itself can execute subprocesses on Linux.

Historical comparison admits only compatible recipe/build/hardware/toolchain
summaries from the same workflow's successful default-branch runs. Bounded lookup
and exact-member archive reads keep artifact history an external input, rather
than trusted execution. Missing/incompatible history remains visibly unmeasured;
relative and absolute timing changes are reported without an uncalibrated gate.
The executor fairness probe measures the existing admission order and keeps its
provider delays isolated; it does not infer starvation from source order alone.

Scheduled parser campaigns use pinned tooling, bounded inputs that include production-limit rejection cases,
and temporary generated corpus. Only bounded failure inputs and provenance are
retained; a corpus cache would add durable unreviewed state without a measured
benefit. The campaign remains separate from ordinary deterministic corpus tests.
Filtered native acceptance tests require their exact name before execution;
unfiltered target suites require nonempty ignored-test discovery. These checks
prevent empty runs from silently passing as evidence.
CI package selectors and scoped sandbox policy share small workflow-owned
helpers. The coverage check uses Cargo metadata so a new package cannot
disappear behind a successful targeted preflight. Independent paired Web
consumers share a build but retain their own failures. An integration timeout
can otherwise erase the only evidence of a failed foreground program.
Workflow contract tests check delegation and ordering. The helper tests
own preparation and EXIT restoration mechanics. The policy helper retains a recoverable ownership record across partial
setup or restoration failure instead of duplicating shell restoration loops.

## Alternatives considered

Making private parser types public broadens production API without a consumer.
Fuzzing full tools would mix grammar coverage with filesystem/provider failures.
Replacing HTTP integration waits with paused time would stop measuring real socket
delivery. A single wall-clock number on an uncontrolled runner cannot justify a
dependency upgrade or an algorithm rewrite.

Application-tool comparisons distinguish the native Rust transport from a Node
HTTP test client. Per-boundary timestamps can expose client-side queueing that
would otherwise be misattributed to persistence. The Serve opt-in probe reuses
the real typed start/observe implementation without publishing a diagnostic
production API. Browser startup and benchmark control I/O remain outside its
timed interval; provider turns and Kernel publication require their own evidence.
An additional generic test inventory or orchestration framework would duplicate
the owning test commands. A persistent fuzz corpus and a direct libfuzzer runner
add machinery unnecessary for the existing bounded weekly campaigns.

## Consequences

Fuzzing requires Linux/nightly explicitly and keeps a separate lockfile. Scheduled
performance work spends CI time without making timing a release gate. Neither
fuzz duration nor benchmark completion proves absence of defects. Dependency
duplicates and hidden-turn accounting remain measurement questions rather than
automatic cleanup targets.
