---
name: Program execution authority and durable Tool provenance
---

## Problem

A model-only ToolIntent format consumes every call from an exact completed Conversation
response in `kernel/src/tool_origin.rs`. Context locates that same call in
`context/src/outcomes.rs`. A program cannot reuse a model call identity for its
internal calls, and a detached workflow cannot retain its creator's retired Tool
claim. Fork lineage alone also routes child completions into the ordinary parent
mailbox, whose 64-message bound is independent of workflow concurrency.

## Decision

The [foreground coordinator decision](../simplification/2026-12-27-foreground-program-tools.md)
supersedes detached ownership and its continuation admission.

The protocol uses explicit Model and Program Tool origins. A foreground program call records
its exact started coordinator effect and monotonically admitted call ordinal.
The sealed Local Tool definition declares Unavailable, Callable, Coordinator or Workflow;
Portable definitions remain Unavailable, without a Portable wire change. Kernel
validates the durable declaration against that pin before publication, enforces
parent lifetime and overlap, and charges ordinary Tool and byte budgets. Recovery
validates historical provenance structurally and interrupts unfinished work; it
does not compare historical declarations with a different cold generation. Such
a comparison requires the original catalog, which is not durably retained. Context
retains provenance state for replay/checkpoints but forwards only the outer
program result. Program calls cannot recursively call coordinators or workflow creators.
The separate Workflow role authorizes detached creation from the exact started
model-origin effect; a product Tool name cannot grant that authority.

ProgramRun ownership is separate from immutable fork lineage. A detached run owns
its generation, frozen parent horizon, model and policy, initial child admission
allowance, durable progress and exclusive child-completion sink. Its authority
is minted before creator retirement; old TurnClaims are never revived. The Kernel publishes
one bounded completion notice after the run ends. Restart interrupts runs and
revokes unclaimed owned children/notices without replaying code or provider I/O.
Independent human input in those branches survives recovery. It can keep an old
initial activation waiting after its Turn has been interrupted, so startup retires
the run without waiting for that receipt. A late initial settlement is consumed
by the interrupted sink without changing its terminal ledger or publishing an
ordinary completion. Live run settlement still joins receipts; later human
activations retain their ordinary completion routing.

Explicit workbench cancellation establishes its durable request before signalling the live owner,
so a known pre-write capacity or validation refusal remains retryable without
having interrupted execution. An uncertain admitted write still signals the
owner; exact canonical readback can resolve a lost acknowledgement. The
[Turn contract](../../../../crates/rsi-agent/turn-protocol/README.md) owns these outcomes.

Program completion belongs to one tracked owner, installed before admitted work
is polled. Aborting its driver transfers the original pending spawn and effect
futures; it does not reconstruct an operation or publish settlement from Drop.
Workflow setup, observation commands and terminal work likewise live in one
retained owner. Callback construction and polling are contained together, and
admitted callback panic remains typed uncertainty through RPC, Jobs and Tool
projections. Pure definitions are frozen before admission. Process termination
starts before effect draining, but result delivery still waits for actual effects
and process settlement. A non-cooperating effect can therefore retain completion
indefinitely; a bounded result would need a separate observation contract.

Losing a foreground observer during setup cannot revoke a single-use operation
whose admission may already have committed. The retained driver completes setup
and cleanup; Kernel still checks creator cancellation at start and detach.
Foreground command acknowledgement is a separate bounded observation: timeout
reports uncertainty while the original command remains with its owner. Waiting
again for terminal completion on that timeout would reintroduce the same hang
when the command itself holds settlement. It does not authorize a watchdog to
publish Interrupted before actual effect and process settlement.

A common native Node runtime serves foreground `run_code` and workflow scripts
through Process duplex framing and Jobs. Process owns spawn/reap and Jobs owns
live controls; Agent owns durable provenance and run policy. Each workflow scope
includes its immutable run identity, and cleanup precedes terminal publication.
Otherwise a predecessor can cancel a successor or report cleanup failure after
already publishing success. Owned finalization retains child draining beyond the
interactive cancellation deadline instead of abandoning an unfinished ledger. Scripts have shell-
equivalent authority under the exact Sandbox plan, with no Node VM security claim.
The JavaScript client-foundation decision remains applicable to application
business logic; these scripts are explicit user-authorized execution effects.

SQLite indexes activation counterpart coordinates from canonical control JSON.
This adds write-time expression-index maintenance but keeps graph proofs inside
atomic commits independent of unrelated control history. The exact schema is
advanced; pre-release stores are rebuilt rather than migrated. The lineage index
retains a bounded execution-owner projection verified against the Header. This
avoids decoding up to 255 full descendant Headers inside warm subtree reads and
write-time idle guards while preserving cold canonical validation.

Foreground coordinator completion settles an already-started nested call under
its original cancellation/timeout instead of cancelling the shared Turn token.
A cancelled child waiter releases after bounded source-mutation draining; actual
child terminal settlement remains owned by the Program run. Tool Runtime exposes
exact-name definition lookup plus role-only projections so claim setup and role
checks do not copy schema payloads. The Session protocol owns the outstanding-call
bound used by dispatch and durable Context replay; Node receives it at startup.

Live readers share immutable folded state until a new canonical suffix arrives.
The cache still verifies each incremental mechanical head and never publishes a
precommit transition.

Immutable transition admission avoids copying the
unrelated child map, while canonical mutation uses the same rules. This preserves
precommit refusal without maintaining two lifecycle reducers.

Cancellation reuses tree snapshots but rechecks membership
after source mutation drain; a one-time membership snapshot could miss a child
admitted concurrently with cancellation.

The product exposes a separate trusted Session workbench seam. Local callers and
unrevoked authenticated Devices with location access can read and cancel a run
bound to their exact Session/Header. This is deployment-wide Session authority;
there is no reliable human-versus-plugin identity inside a Device credential.
Session-scoped plugins receive an explicit operation allowlist and do not
implicitly acquire the new Workflow controls. Retaining a mutation's execution
admission in a tracked Session task prevents a dropped presentation waiter from
releasing authority while its durable commit remains owned by Kernel.

Kernel remains the sole lifecycle fold. Clients consume bounded snapshots and
coalesced invalidations from the existing control observer, avoiding a second
reducer and cold-reopen gaps. Acceptance ordering requires an indexed Store column
because hashed run IDs are not time ordered. Cold rows replay canonical controls;
this preserves one authority at the cost of bounded replay I/O, rather than a
second denormalized lifecycle ledger. A detail read captures one validated
canonical state for its child page and optional CAS references. Separate script
and result operations repeat historical replay and can disagree after a progress
append; a single Local request preserves snapshot correlation while each CAS
body keeps its own admission. Canonical replay still checks the complete child
graph before paging; SQL pagination of lifecycle rows would bypass that proof.
Cancel receipts distinguish durable request
acceptance, existing terminal state and an orphan requiring restart. A lost reply
cannot establish rejection. Frozen CAS buffers acquire admission inside the worker
and share it until the last returned owner, including cancelled waiters and clones.

The standard Host ships a disabled Runtime leaf; the opt-in Workflow preset
includes standard and enables the entire Program tool group. Existing leaf
preview/commit can therefore configure and enable Node without a new add-plugin
operation. RestartRequired remains explicit, with a bounded Local-only impact
count. Session readiness exposes only closed categories and exact-generation
observations, preserving the existing diagnostics redaction decision. Users verify
Node by executing an approved Session workflow; configuration does not spawn a probe.

The shared Session contribution supplies Web/Desktop/TUI control and read-only
child history inspection. An interactive child pane and phase-child grouping are
outside this surface: current durable ChildAdmitted records have no phase field,
so showing the current phase as child membership would invent evidence. Tutorial
Skills are installed per workspace and require an enforced read-only Session;
prose restrictions alone cannot make parallel child collection read-only.

## Alternatives considered

Stringifying known refusals at each preparation, setup or control adapter erases
distinctions already owned by the Tool protocol. ProgramError therefore carries
those categories through retained operations, with one shared Tool projection.
Returning a known detach refusal keeps the foreground observation bounded;
waiting for terminal settlement after that refusal would couple it again to the
independent run's lifetime.
Known cleanup errors preserve the first execution failure for diagnosis;
uncertainty still takes precedence because a useful diagnostic cannot prove an
effect's outcome.

Inventing model responses would corrupt evidence and context. Retaining old Tool
claims would make detachment depend on a dead authority. Routing every child
completion through the parent defeats bounded curated output and exhausts mailbox
capacity. Durable background scheduling in Jobs would duplicate Agent recovery
ownership. A JavaScript VM alone cannot provide an OS security boundary.

## Consequences

The Session, Store and Context checkpoint formats change together and reject old
schemas explicitly. Node availability is an opt-in runtime dependency. Default duplex tests use fake
byte ports; Linux CI explicitly supplies the pinned Node runtime for integration
coverage. Dropping the last live run owner cancels its token but cannot reconstruct
its lost Jobs handle from history. Such an orphan remains stale until startup
recovery; pretending that a new owner can prove old process cleanup would weaken
the settlement guarantee. Framing is
length-prefixed JSON bounded to 1 MiB and 16 outstanding requests; complete script,
result and run-record budgets remain separate from transport framing.

Structured child and workflow result pages share the Tool protocol's bounded
fragment presenter; identity/revision authentication stays with each consumer.
This keeps UTF-8 and JSON-escaping budget fixes from drifting across two adapters.

Public tests cover source proof, nested policy/approval, bounded presentation,
checkpoint/replay/export, cancellation and retirement. Workflow tests exceed 64
sequential children without parent mailbox growth, detach across creator terminal,
and prove restart interrupts without replay. Live measurements distinguish model
requests, tokens and duration from deterministic mock evidence.

The run record budget reserves 4 MiB of its 8 MiB total for closure. Existing
4 KiB failure diagnostics can expand sixfold in JSON; 128 worst-case child
receipts exceed a 1 MiB reserve. Tests fill ordinary progress capacity before
settling all 128 escaped failures. This limits retained progress sooner in
exchange for a provable terminal path.
