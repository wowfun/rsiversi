# rsi-agent testing

Native Tool around-contribution tests drive the real Kernel and executor without
an application source. They verify nested await order, single body invocation,
short-circuit results, scoped execution authority and final durable output.
Composition tests retain the old callback catalog across replacement and removal;
admitted invocations keep that pin. Mixed native/application tests exercise the
explicit nesting boundary rather than assuming a merged external event order.

Program validation spans the closest protocol, Kernel, Store, Context and executor
targets because origin and ownership change durable replay. Kernel workflow tests
exercise exclusive receipts beyond ordinary mailbox capacity, creator retirement,
cancel/detach ordering, policy acknowledgement loss and restart revocation.
They also reject overlapping Session owners and a ninth live Host owner, then
admit a replacement after terminal cleanup even while the old owner is retained.
Acceptance-history parity checks walk multiple pages while a newer run is added;
the original seed excludes that run, and a fresh seed includes it.
The shared mechanical Store contract checks sequence-ordered mixed mailbox/Program
admission, exhausts progress capacity, proves suffix reads and rejects unpaired
child/notice graphs, then reopens SQLite. The shared budget function separately admits all 128 maximally escaped closure receipts; synthetic receipts cannot bypass Store graph validation. Default in-memory duplex tests exercise framing, RPC capacity, cancellation and
curated-result bounds without Node. Native Node tests require explicit `RSI_TEST_NODE`
and are opt-in locally; the Linux Agent CI job supplies pinned Node and runs them; they join cancelled RPC handlers and verify direct-process reaping.
Live browser probes and provider usage belong to the standard product fixtures;
deterministic suites do not resolve developer credentials or call live providers.
Self-contained Node extension tests (`minimal-peer.mjs`) exercise `rsi.extension.transport` v3
(`64` business + `16` `BodyTransfer` + `1` `ping` + `1` `close` slots), generation replacement,
and paged body transfers using `RSI_EXTENSION_NODE` with zero external repository dependencies.
The [Linux test job](../../../.github/workflows/ci.yml) runs the native
`rsi-plugin-host` tests, including provider fields and v3 transport.
The native-sized Tool body publication/reload acceptance uses a two-worker Tokio
runtime, matching the CLI and Desktop runtime shape. Large synchronous
serialization and reconstruction must not occupy the only thread servicing
process pipes and heartbeat deadlines. The process watchdog and body limits
remain unchanged in this fixture.
Time-context tests cover the default refresh interval, exact expiry, clock
rollback and zero interval. Context tests distinguish claimed, omitted, emptied
and entered input, including checkpoint recovery, selected fork history and Turn
eviction. The executor checks that the next preparation after a Tool result sees
the entered input's original Fact timestamp without adding another copy.
Agent catalog tests exercise current Step guidance through file edits, removals,
typed source failures and recovery. Human mention names are rechecked against
each current catalog without adding historical instruction inputs. Live checks
verify one catalog copy per request, stable repeated system evidence and cold
continuation; the Context projection target owns Step replacement and expiry.
Instruction-update tests preserve unchanged guidance across a checkpoint,
replace and explicitly clear it, and prevent inheritance across Step boundaries.
The executor proves repeated model/Tool rounds publish the text once while
retaining each round's explicit Tool capture; retries use the admitted assembly.
The end-to-end Tool scenarios check adjacent intent and start Facts before
I/O, separate settlements for each model attempt and the terminal sequence.
Workflow settlement tests drive the production observation loop and terminal
cleanup, including runtime retirement with a still-pending Program result.
Paused-clock tests bound both queued and admitted observation commands, preserve
their original owner after timeout, and prioritize authoritative completion.
Foreground observation returns acknowledged detach refusals without waiting for
the independent run's terminal result. Error projection preserves known refusal
categories through setup, and native Node tests still allow scripts to catch known
RPC refusals while uncertainty prevents continuation. Abort during RPC draining
retains the original pending handler until it actually finishes.
The Kernel transition matrix checks every event against live and terminal states,
including rejection without mutation and Accepted returning a typed error.

Protocol suites exercise constructor and deserialization rejection, exact
round trips, Agent preset identity grammar and required Header membership,
sequence invariants, byte limits, and dependency direction. The
Memory testkit proves append/read behavior, Store-level turn-lifecycle
admission, open-session presence and closure, checkpoint replacement,
aggregate-byte pagination, and pre-commit failure injection.

Human steering scenarios run through the Kernel against both Memory and SQLite:
idle routing, active Step consumption, terminal/recovery promotion, immutable
same-ID retries, acceptance FIFO around fixed follow-ups, and explicit message
cancellation. SQLite scenarios also run its offline canonical/index verifier.
Claim tests cover complete metadata selection independently of payload paging,
reference-generated Fact order, atomic rollback, and a large opt-in queue whose
expanded bodies exceed the ordinary append budget. SQLite claim admission checks
that referenced input bodies are resolved individually and survive verification
and reopening without introducing another durable payload owner.
Agent wait regression checks assert that resuming from its own mailbox does not
read a payload page. SQLite mailbox summaries trace metadata-only queries with a
1 MiB held input and check acceptance order, discard transitions and reopening.
SQLite integration tests separately cover session and per-turn pagination,
open-turn indexing and cursor pagination, optimistic conflicts, rejection of
representative old schemas, index integrity,
CAS integrity, fast reopen with dormant corruption, indexed-access rejection,
explicit full verification, reader/writer WAL snapshots, exclusive writer leases, and direct database
tampering with header or Fact rows above their framing bounds. Checkpoint-row
tampering also proves reads reject a mismatched immutable-header fingerprint
or a cursor beyond the durable session tail before returning opaque bytes.
Cancelled blocking waiters retain the writer lease through actual reader,
writer and CAS completion. A reusable Session-proof flight can also notify its
waiters before its final Store owner is dropped. Tests that cancel readers during
Kernel shutdown or finish cold proof reads wait for that final lease before
offline verification: a bounded wait may retry only `WriterLocked`, while any
other verification result is asserted immediately. Kernel worker completion or a
proof result alone does not prove that every SQLite job owner has closed.
The fork-reader lifetime test keeps an idle reader across Kernel shutdown and
owner release, proves that later reads fail, and verifies the Store offline while
that reader is still held.
Paused checkpoint reads reject loss of maintenance Session availability during
their final inherited page. Nested reads recheck an already-consumed ancestor's
availability without reauthenticating its immutable boundary.
Metadata scans above the validation-cache capacity
must not validate history. Canonical pages remain readable with unrelated damaged
indexes, reject selected malformed rows and missing coordinates, and leave proof
counters unchanged. Explicit preparation, indexed decisions and mutation still
reject that damage. Large Fact page boundaries and count lookahead
assert that the next JSON body is not materialized. Subtree snapshots reject
cycles and oversized lineage; transaction guards detect children inserted after
a caller's snapshot, including children created by that same commit. Cold subtree
reads and quiescence guards reject a descendant with a missing turn index; warm
reads reuse the established proof. Stored-length admission also bounds control
pages before their next JSON body is materialized.
The report-only Store benchmark measures metadata and first validation before
any mixed writes. Each mixed sample appends to a different session at the same
initial Fact count, so a growing target history does not confound that phase.
Separate operational matrices traverse every member of 257- and 512-session
working sets over repeated cycles and read a fixed one-Fact page against long
control histories. Report latency distributions and actual API call counts;
unit tests own exact decode counts and deterministic lane-blocking assertions.
Use `--features test-support` for the Store's cumulative cold-validation
metrics. The optimized `store_scaling` benchmark with that feature also
samples small reads against a near-maximum encoded Fact page and sustained writes,
retaining lane-separated samples in an explicit `RSI_STORE_BENCH_EVIDENCE` directory.
The same benchmark measures explicit new/repeated CAS puts; set
`RSI_STORE_BENCH_CAS_ONLY=1` to run that matrix alone. Large inline Fact bodies do
not imply CAS publication. `RSI_STORE_BENCH_SKIP_MIXED=1` skips only the large
mixed-lane workload. Mixed lanes start with validated sessions; an empty validation
series means this warm phase required no cold validation. The separate cold phase
measures validation latency. Capture includes the separate CAS lane and retains only the
first 4096 completions per lane; distributions from a truncated capture describe
that prefix, not the entire workload.
CAS publication tests inject failures before and after required operations and
crash a subprocess at file, link, namespace and metadata boundaries. Crash injection
requires the exact child-test selector and explicit fixture environment; each
intentional exit reports its boundary. The child entrypoint is ignored in ordinary
test runs and selected explicitly by its parent subprocess tests. These tests
establish process-crash ordering and refusal, not physical power-loss durability.
Offline inspection tests preserve storage and cover bounded corrupt keys, exact
EOF, cancellation, native references and no-follow filesystem access. Completion
tests check that a stop marker cannot hide a different fatal error.
Async inspection tests dispatch the synchronous scan onto a blocking worker, with an
explicit visitor barrier proving the runtime can cancel a still-running scan.
Concurrent warm reads are sampled during cold validation without a pass/fail
timing threshold or a claim that process memory is OS-cold.

Headless child-process tests drain bounded stdout and stderr from spawn, record
durable acceptance, provider entry, and signal stages, and race stage waits
against child exit and the existing deadline. A timeout captures diagnostics
before killing and reaping the child; partial output is never lost by dropping
an `output()` future. Captured-output overflow fails the test explicitly.

Kernel tests use deterministic clocks and a controllable Store. They cover lazy
empty sessions, live-before-durable observation, the 200 ms batching boundary,
ordered retry after flush failure, cancellation races, final flush, startup
interruption repair, terminal visibility only after its prefix is durable, and
the prohibition on replaying uncertain effects. Persistent flush failure must
also enter an already-attached observation, and shutdown snapshots its flush
waiters so concurrent terminal-session eviction cannot fabricate a missing
session. The same latch rejects later submissions to the failed session.
Recovery preserves durable cancellation classification, and direct execution
tests prove an ordered intent/start publication preserves exact identities and
rejects invalid batches without partial admission. Executor tests require the
complete prefix to be durable before provider or Tool invocation. A paused-clock
executor test allows pure contribution output to remain live during provider
preparation, then checks durable evidence on successful dispatch, preparation
failure and cancellation. Shutdown
waits on every captured session even when one fails, and a
claim-horizon test submits a later private prompt before the first claim and
proves that prompt is absent from the earlier model request.
An executor integration test installs an unfiltered checkpoint covering two
queued acceptances before the first queued turn is claimed, then proves that
the claim replays its own acceptance and excludes the later prompt.
Race tests also prove a claim read cannot skip a prefix committed while Store
I/O is in flight, and that a later turn accepted during that I/O cannot cross
the claim's already captured live horizon. A byte-limited durable page with a
captured speculative suffix must resume through every durable
Fact before returning that suffix, even when the page has spare count capacity.
Repeated invalid resumes of historical idle sessions do not consume the
resident-session bound. Capacity rejection leaves turn control
unchanged and succeeds after the admitted prefix is flushed; checkpoint Store
I/O failures remain typed at the executor-facing seam, and mutated terminal
claims cannot invoke checkpoint maintenance. A tightened Store-read
budget proves checkpoint maintenance declines both unfiltered rebuild reads and
writes instead of producing an unreadable cache. Cold outcome lookup and
recovery prove they do not read unrelated session Fact pages, while concurrent
resumes prove that one session has at most one in-flight control-state load.
Agent-control regressions exercise the complete running/parked/resumed/waiting
Store vocabulary, recovery from shutdown during a durable park, Fresh mailbox
admission racing a write-behind Header, exact idempotent claim receipts with
cold recovery, serialized cancellation against direct commits,
post-activation claim handoff, and idle-session capacity reclamation.
The shared Store contract also proves typed activation/quiescence guard failures
and backend-equivalent rejection of duplicate task, message, and activation
identities. SQLite verification separately rejects a fabricated claimed state
for a message whose canonical control stream never claimed it.
Controlled barriers cover source-claim retirement, executor replacement,
cancelled commit waiters, terminal drain, and shutdown timeout while admitted
mutations remain in flight. Exact spawn retries wait for the original admitted
creation and recover its receipt; mismatched messages or lineage are rejected.
Queue races pause an admitted commit before Store application: identical operation
IDs replay one receipt, changed requests conflict, and caller cancellation cannot
release Session admission early. Successor-ID collisions with ordinary submission
are checked in both commit orders. The shared Store contract independently rejects
a complete conversion suffix bound to an absent Turn and checks atomic rollback.
Activation terminal tests reject publication that bypasses atomic settlement.
Staging a large publication releases global state while retaining the same
session's admission. Control-tree selection rejects failed history validation
even when metadata remains readable. Independent ready roots progress while one root's
preparation is blocked, with at most four preparations. A permanently failing
first waiting root cannot starve later pages or ordinary flushing; failed
enumeration backs off and health clears only after a complete healthy scan.
Workspace tests retain four blocked jobs across cancellation and generation
withdrawal, and distinguish aggregate byte rejection from complete small
invocation results.
Draft and composition tests cover default and explicit selection, failed
replacement preserving the prior pin, drop without Store state, single-flight
generation construction, current-selection replacement, retained old-generation
stability, current-plugin cold recovery, broken-source failure before admission, and
last-pin reclamation. Kernel tests prove the fresh pin moves exactly once into
resident state, resume tokens preserve resident pins, token failure/drop
releases cold pins, and each request series captures one exact admitted pin.
Generation tests cover unpublished candidate drop, current-state loading,
changed Domain membership, stale handles, lost acknowledgements and caller
detachment across publication. Cold recovery prepares current plugins against
committed state, rejects incompatible retained codecs, and keeps removed owners
readable in historical cuts. Delta tests preserve unchanged canonical positions
and prove repeated selections do not duplicate large payloads. Standard
application tests also prove generation preparation precedes durable Workspace
registration for both fresh and resumed sessions.
Composition snapshot tests replace only the executable catalog while leaving the
Profile unchanged, check nominal/isolation/update-mode cache identities, and
replace a snapshot during blocked activation. They prove failure does not return
a stale cache hit, old pins retain their complete catalog through Scope cleanup,
and overlapping Portable providers bind consumers inside the same generation.
Composition tests also run beneath explicit service Local isolation. Generation
contributions must inherit that mapping while their pins remain independent of
composition-provider retirement; acquiring a fresh Runtime root would violate it.

Context builder tests compare the default provider's requests with the existing
fold, reject cross-builder/config/version/header/limit caches before provider
restore, and preserve state after failed restoration. A second provider adds a
distinct deterministic request marker and its own checkpoint payload framing;
the executor test replaces the composition catalog after Session admission and
proves both execution and delayed maintenance retain the admitted builder.
Composition tests reject an absent builder despite an ancestor supply, reject
duplicates with complete candidate cleanup, and preserve the prior pin.

Context tests fold real Facts and prove deterministic compaction, complete-turn
removal, tool call/result adjacency, Media references, and hard byte/message
bounds. Fork tests reject child Facts until the complete balanced seed interval
has arrived, and checkpoint tests reject an accepted mailbox turn before its
first model-visible message has entered. Executor tests cross actual Local contracts and inject provider/Tool
implementations to prove intent/start durability before I/O, successful and
failed Tool-result retirement, publication of successful parallel siblings
before propagating a failed sibling, interleaved same-session submission, retry
admission, Approval plus Sandbox policy propagation, retained Tool settlement
without a shorter recovery timeout, and shutdown release only after an aborted
worker has joined. A paused clock and a gated Language stream check both
live publication triggers, a pending read during cancellation, provider
release and the accepted prefix in durable settlement. Direct Image tests commit multiple Media refs one at a time and force a tail failure to prove
`partial_failed` preserves the durable prefix without media bytes. Kernel tests,
not the executor suite, own durable interruption repair and cancellation races.
Executor Tool tests use two different immutable catalogs and prove schema
projection, prepare, retained query/wait/commit, delayed retirement, and
elapsed-budget cleanup never cross their claim generation.
Executor replacement cannot take over Running or Unsettled controlled work,
even after a retained Tool finishes. Compaction recovery tests restart the
Kernel after joining their deterministic provider and executor, preserving
complete summaries while rejecting partial ones across the service boundary.
Files Tool integration uses the ordinary Files provider and contribution through
the sealed catalog, Kernel and Executor. For every Sandbox mode it distinguishes
header-required approval, contribution-required approval and policy denial.
Denied reads cannot reach the Sandbox read planner or publish a Tool start;
allowed reads retain exact bytes and no process enforcement stamp. A contribution
catalog changed after Session admission cannot relax that Session's pinned policy.
The deadline selector has a deterministic simultaneous-readiness regression:
an already-terminal drive result wins over elapsed cancellation in the same
scheduler poll.
Pool tests use controllable provider gates to prove different Sessions progress
concurrently, one Session remains ordered, the configured peak is respected,
and a lane failure cannot run shared cleanup while another lane is settling.
Checkpoint scheduler tests hold one request in flight and prove per-Session
latest-value coalescing, cross-Session FIFO, capacity behavior, non-starvation,
and bounded shutdown. Closing admission rejects later requests but drains every
request accepted before closure, including an in-flight Session's coalesced
successor, without treating the optional cache as durable truth.

Plugin lifecycle tests use `rsi-meta` Contexts. They verify every ordinary
factory's exact hard dependencies, publication and withdrawal behavior, and
generation replacement. The standard `rsi` package's Headless end-to-end tests
own product composition, SQLite, output, signals, exit codes, Jobs shutdown,
Profile selection, and workspace identity. Jobs tests prove cooperative
cancel-all, bounded timeout, closed admission during finalization, exact scope
isolation, and that the Headless finalizer changes the sole terminal outcome
before its Fact is published.
Executor evidence includes a non-returning third-party finalizer and proves the
executor deadline converts it into the sole durable failure. Reclaiming a turn
whose completed Model event could not be followed by a terminal Fact fails it
as interrupted rather than dispatching another model effect.

Default tests are isolated from credentials, real user state, and live network
services. Native Windows and macOS behavior is reported only by their native
runners; Linux validation does not imply that coverage.
Fixtures pass canonical temporary workspace authorities to production code;
platform temporary-directory aliases must not accidentally become the symlink
under test. Explicit malicious-link cases retain their original test paths.
Filename-preview bounds use in-memory invalid bytes and real multibyte names;
they do not require a filesystem to admit invalid UTF-8 names.

Human-interaction tests park a real Kernel activation, advance its injected clock
by a day, and block executor admission during resume. They fill the released
tree lane with children and cancel a blocked resume, proving that cleanup releases
its mutation lease. The real executor also runs the human-wait seam with a single
lane while another Session completes. Built-product tests exercise exact prepared
approval metadata, identical answer retries, denial without Tool start, root-only
questions, same-Host reconnect, answer-draft interruption, restart repair, and
continuous CLI observation across two Turns. A one-permit Store-read fixture
prevents regression of deadlock between suspended observation and interaction
refresh. Completed-output tests carry a nonzero Bash exit and truncated text
through context, then request raw UTF-8 boundary pages through `output_read`.

Native Windows CI explicitly executes the process identity library tests. The
Linux sandbox job checks that the execution source-reader and PTY lease tests
are present before selecting their exact ignored names; zero selected tests is
a failure. Native macOS remains a separate platform validation requirement.
