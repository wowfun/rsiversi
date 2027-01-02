# rsi-agent-kernel

Before a required Tool approval the Kernel reads the latest committed
[permission domain](../permission/README.md), rechecks the Turn claim and
resolves the producing model from the existing Tool source proof. A
program's nested call takes its selection from the started parent effect.
`ToolReviewStarted` is evidence only. It leaves the pending call, effect
admission, sibling order and recovery state untouched.

For a new Agent delegation the Kernel reads the Host's optional
`rsi.subagent` namespace. `max_depth` counts child edges from the main agent.
Zero disables new delegation. `max_live` counts active descendants throughout
the main agent's tree, excluding the main agent. The [child model policy](../turn-protocol/README.md#child-model-selection)
governs discovery and new spawn admission at one Settings revision per call. A pending wake-up, open turn,
or active activation counts once for that child. Idle retained
sessions still count toward the separate durable tree bound. Roster reads use
this same live-work rule while projecting descendants. The count can exceed
the current limit after a settings change. Embeddings without the namespace
use the protocol depth and maximum descendant count. The Host owns its
Settings defaults. Lowering limits or tightening
`allowed_models` leaves existing work and idempotent retries intact.
Agent and plugin children share the smallest free positive path segment and
unique task name rules under their direct parent. Agent spawns use the
Store's validated tree snapshot once for sibling
selection. Each spawn uses the current Tool names for both delegation and
the reserved reporting name check. The collision check precedes any narrowing
by the child's role.
For a named role, the Kernel hashes the borrowed v1 JSON request directly
into the durable spawn receipt. Field order and explicit nulls participate
in its identity. The receipt binds the original Tool and model origin
independently of subsequent edits to the role definition.
When the live limit is tighter
than the durable bound, spawns in the same tree share the root submission
key, acquired in the usual session order. A delegated task uses the
[agent message limit](../session-protocol/README.md).

A model effect summarizing an explicitly selected region is owned by the open
Turn. It can read earlier messages while an existing tool or conversation call
is running. One region can be in flight per Turn. Its start and settlement
preserve the conversation's tool-call provenance and scheduling decisions.

Publication computes the fingerprint on the immutable Header before acquiring
the global Kernel lock. Job status reads borrow the cached digest from the
resident Header before and after awaiting the current source. Both checks
retain the live claim, executor registration and retirement fences.

Fork reconstruction captures authenticated inherited intervals once per reader,
using the Store protocol's interval capture and retained validation leases.
Each page still checks the issuing claim and live source availability. A reader
cannot select a source outside its captured chain or extend its immutable cut;
checkpoint readers retain the terminal, durable-only maintenance checks before
and after each page. Source availability covers the whole captured chain even
when a caller has finished an earlier interval. A live validation lease cannot
prevent retirement. The Store checks the selected page and the kernel checks
the other live parents. Inherited pages use ordinary page admission with the
captured proof and release it before a checkpoint rechecks its boundary.
Independent grants survive parent retirement under
the Store's descendant binding. The [reader contract](../turn-protocol/README.md) owns its lifetime.

The [composition generation contract](../docs/subsystems/composition-generations.md)
owns candidate preparation, rejection, replacement and cold recovery. Kernel owns
the atomic selection/Domain commit. Fact and control writers share submission admission with
publication, keeping the checked predecessor stable through commit and resident
pin installation. An indeterminate publication stops admission until recovery;
a proved commit wakes observers even when its original acknowledgement was lost.

A pending Session command shares its immutable invocation and authority with
the admitted callback. A second waiter with the same Session and request ID
must match the complete command source, including argument order, any explicit
predecessor and continuation binding. [Agent commands](../turn-protocol/README.md)
bind their durable control predecessor at publication. Compare request
identities only on a collision and outside admission
locks. Resolve the command callback once from the pinned generation. Recheck
revocable authority after waiting for admission and before commit. The
canonical receipt remains authoritative after publication.

Kernel adds terminal boundaries and submits the resulting atomic commit.
The [Store](../store-protocol/README.md) owns admission of that batch,
including the complete Fact suffix across supplied and referenced inputs.

Input claiming and model entry are separate. Kernel retains only the Fact
coordinates and message counts of unprepared claims, including direct Turn text.
`StepInputsPrepared` resolves every referenced coordinate against that set, clears
the set once and retains whether preparation was rejected. Reordered or repeated
presentation cannot consume an acceptance twice. Conversation model admission
requires no outstanding input claim and no rejected decision. Claiming still
retains exact original content and acceptance provenance for Store validation.
A mailbox claim commits one ordered batch. Wake and next-Step claims
share the mapping from selected identities to consecutive Fact positions.
Store supplies the accepted payloads. Both paths stage the Turn before
commit, checking the open Step once per batch and recording the positions
and most recent Human input. Only a committed batch enters resident state.
An activation atomically opens with message acceptance, Step start and one or
more claimed inputs. A claim at exactly two Facts past that acceptance can
therefore attest a single initial input to the [observer](../turn-protocol/README.md)
without reading the message again.
Rejection ends input preparation for that Turn; a later empty decision cannot
reopen model admission.

A live nonterminal Turn proves the driver is busy. Waiters on that Session
share a completion signal until the last Turn leaves, the Session is evicted
or a permanent write failure stops progress. Intermediate flushes wake only
readers of durable progress. Idle waiting neither forces an append nor
holds submission admission while a Turn runs. A waiter queued behind a
new Turn observes the same activity when admitted. Its observation leaves
the drained Step queue intact. Only the
indexed control check under submission admission establishes idleness.
Subscribe before that check and follow activation cleanup and waking input
until one idle cut is observed. Idle waiting never polls,
loads a composition, reads message bodies or captures an Agent subtree.
Dropping a waiter releases its subscription. Shutdown ends pending waits.

Turn admission and replay remember the latest direct Human claim and the
latest one covered by input preparation. The latter sets the historical
read boundary for [contributions](../composition-protocol/README.md).
Neither cursor outlives the resident Turn.

At a model Step boundary, Kernel selects the next-Step mailbox directly
unless the same admission key still records a complete drain.
Earlier next-Turn payloads cannot consume its page or hide a pending steer.
Direct waits observe the first pending next-Step source through the metadata-only
mailbox summary. Only foreground program waits need the selected identities.
Neither path reads message bodies.

Inbox suspension is durable and independent of pending message horizons. Ready
selection and direct mailbox claims honor the captured pause state. A genuinely
new waking submission or command batch resumes a paused inbox in the same atomic
append as acceptance; replaying an old message or command receipt does not resume
it. Non-waking next-Step inputs and queue edits preserve suspension. New child
completion notices retain their existing wake policy. Kernel supplies
the resume controls. An explicit [queue resume](../turn-protocol/README.md#queue-mutation)
checks its exact Control cursor while holding the same admission gate and
commits the resume receipt before notifying the scheduler.

Session cancellation captures one admitted inbox/Turn cut, drains the resident
Fact tail and atomically commits pause, optional discards and CancelRequested
Facts. Only durable acknowledgement or an exact control/Fact-prefix proof can
install cancellation into resident state and signal executors. Caller detachment
does not abandon that installation. Receipt proof reads bounded pages rather
than one Store request per record, and checks the controls' Fact anchors as well
as their bodies. An idle stop does not load a composition merely to clear input.
If both a cancellation write acknowledgement and its proof read fail, the affected
resident Fact stream stops accepting work until recovery. A proved absent commit
does not impose this state; the caller may make another explicit attempt.

Inbox-only cancellation uses the same admitted batch,
but preserves accepted Turns and the pause bit. It does not load an execution
composition. Both inbox-only clear and Session stop reconcile lost commit
acknowledgements from their exact canonical records, without retargeting later
input.

Cold recovery uses the session Facts and an optional read-only
`PluginToolReceiptReader` scanning bounded `{state}/plugin-receipts/` files when
configured. The reader borrows the Session, effect, result identity and
optional registration from the interrupted call. A match supplies its
verified result and the [owner's cleanup](../../rsi/plugin-receipts/README.md).
The Kernel admits the result as a Session Fact and runs cleanup only
after the durable repair commit. A committed Tool result survives restart.
A started external or
short-circuited model-origin Tool with an exact verified cold receipt appends
its `ToolResult` before the interrupted `StepEnded` and `TurnTerminal` without
starting any plugin process or re-executing the Tool. A started call without a
committed result or matching cold receipt leaves its effect uncertain on the
interrupted Turn. Recovery never repeats the call. Cancellation retains its
recorded outcome.
Startup enumerates the open-Turn index once per selected Session. The same
snapshot supplies both watermarks for the repair commit.

For an application tool, the producing request's `StepPrepared` binds the
tool name to its native result owner and external registration. Admission and
recovery share one ordered set of these bindings. Kernel checks the owner on
admission, including rejections. A new request can capture a new
registration only after outstanding calls from the preceding request settle.
An exact model call can be rejected while another call is active: recording a
refusal starts no effect and consumes only that unconsumed source identity.
The original source, call name, arguments and registration-owner checks still
apply. Argument comparison uses the [Session protocol](../session-protocol/README.md)
transient digest of the parsed value, preserving array order and ignoring object
key order. Rejection cannot close an already admitted execution or authorize a new
model request while any sibling effect remains active.

Initial publication binds the Workspace identity in the Domain baseline,
so retry comparison covers both registration and held inputs. A Turn retains its admitted directories until it ends.

A started Tool caller carries the producing Conversation intent position
sealed on admission. This determines both cursors of its `BeforeStep` fork
before any Tool in the batch runs. The canonical control anchor is resolved
only when a fork is requested. Direct and program-origin siblings share
the cut. The child starts with the frozen generation's initial domains,
including the MCP manifest, and the selected workspace binding at control
one. Mutable domains, permission grants, pending inbox items and human
waits stay with their parent. Permission and depth ceilings apply again.

Independent fork baseline preparation captures the domain state at the Store's immutable
completed-turn control cut. Frozen target-generation transforms receive only a
bounded source Fact reader and those snapshots. The whole stage has a 30-second
deadline; completion, cancellation or owner loss withdraws its reader. Required
transforms and ordinary inheritance publish only as the child baseline.
Before a forked source has completed any local Turn, its immutable creation
baseline at control 1 supplies that state; current-Turn mutations are excluded.
`None` always uses target defaults. Full history follows inherited Header bindings;
Last windows select local parent Turns and never broaden into ancestor messages.

Command callbacks may retain publication observers with their typed replacements.
The Kernel releases Session mutation admission before notifying them with the
exact canonical control. It releases the callback context before staging the
result. A definite precommit refusal records rejection before notifying any
observer. Uncertain Store outcomes retain the observer's uncertainty. A
nonempty notification batch shares one five-second deadline. A failed acknowledgement does not revoke a stored
receipt or allow the callback to run again on an identical request.
Durable continuation dispatch checks the same execution authority, revision,
idle subtree and fair turn as local reservation. It publishes the domain
change alone, advances the lease to the committed cut and schedules no local
mailbox scan.
Initial automatic continuation reservations accept one bound-domain proposal and
no publication observers; their existing first-message admission owns the receipt.

Fresh Session admission retains the complete draft baseline's resource owners
until its first durable publication. Speculative resident acceptance and a caller
dropping its submission future do not release unpublished CAS roots. Rejected
admission drops only its own frozen copy; a retained draft may still retry.

`StepPrepared` freezes narrowed Tool names before each provider retry series.
One durable Step may contain multiple series. Replacement requires no active
effect and no unconsumed Tool call from the preceding model response.
Kernel shares the [immutable selection](../session-protocol/README.md#step-tool-selection)
from the Fact through model-origin and nested Program Tool
intents, and through their caller authorities. New Step selection cannot widen
an outstanding effect. A name outside the producing selection has no Tool start
authority even if it occurs in a provider response or the full sealed catalog.

Projection captures admit at most 16 callers, each with a 30-second deadline
including generation selection. Pending captures share a domain read and pure
producer execution only for the same Session, Header, resident generation pin
(or the same cold selection) and requested durable watermarks. Resident
refreshes may use a committed watch cursor as the minimum cut. Other
resident reads obtain current Store watermarks. Cold reads always select a
fresh summary and respect both its durable positions and any observed
minimum. The Domain page must cover both requested sequences. The Kernel
compares the selected immutable Headers directly. The published snapshot
retains its canonical Header digest. Cold captures
restore their committed generation from that shared Domain read. Resident captures
also compare its selection identity: if a newer generation committed before resident
installation was acknowledged, the read uses the code belonging to its durable cut.
Those watermarks are a lower bound; the returned
cursor is the actual captured current cut. Completed captures are never cached.
Each flight expires by its creator's deadline. Cancelling one waiter preserves
other waiters; dropping the final waiter cancels producer work. Shutdown cancels
all captures. Resident selection remains per caller and drafts keep their own
retained generation. Sharing adds no detached work or uncharged result cache.

Retirement excludes admitted command preparation as well as submitted work.
Command registration waits for bounded Session submission admission before
acquiring the Kernel state and pending-command locks. A retirement reservation
excludes registration until it settles. An abandoned reservation lets waiting
commands proceed. Registration releases submission admission before executing
or waiting for the callback.
Acknowledged retirement releases Session residency, pending execution leases and
that Session's evidence cache entries.

Controlled-work observations retain Running and Unsettled entries within a
1,024-entry Kernel-instance bound. Only confirmed Settled entries can be reclaimed.
An abandoned reporter cannot later publish settlement; recovery from Unsettled
requires confirming native cleanup and restarting the owning Service Host. Purge
reports UnsettledWork separately from ordinary capacity. Exhaustion refuses new
work; time-based eviction cannot prove that unknown native work has stopped.

Agent waits observe only the caller's next-Step mailbox. The Kernel subscribes
before checking for pending input. A foreground program remembers the last
reported pending IDs on its claim, keyed by the coordinator effect. A repeated
wait ignores them until a new identity appears. The first check precedes parking.
A five-second fallback covers missed external commits without loading payloads. Claim cancellation,
retirement and shutdown independently interrupt the wait and retain owned cleanup.
Continuation peer walks use the Session prefix of the ordered registry and prune
expired entries in that prefix.

The Executor's active-turn setting governs concurrent foreground model requests.
Each claimed Session can open one live language attempt immediately. Its lease
owns that Session's stream until dropped. Starting the attempt validates the
exact `(claim, started effect, purpose)` under the Kernel state lock once and
captures lock-free atomic liveness fences for the claim and started model
effect; per-delta live publishes check those fences atomically without acquiring
the global Kernel state mutex, and authoritative claim retirement, executor
withdrawal, session eviction, turn removal, or model settlement flips the fences
immediately. The resident Turn owns the cancellation token and the authority
to invalidate its fences on drop. A speculative Fact batch carries neither.
Successful installation moves the same token and claim under the state lock,
preserving cancellation delivered during staging.
Evidence accumulates within the
Session protocol's per-attempt bound, and snapshots share immutable blocks.
Store, Context and observer payload credits remain independent.
At lease admission the same claim validation also captures the accepted
Fact head for [model observation](../turn-protocol/README.md). It includes
pending Facts. It grants no claim or durability authority. Snapshot pages are at most 256 KiB and bind one revision;
slow consumers resynchronize instead of stalling execution. Settlement is
announced as durable only after its atomic Fact commit. Abandonment is explicit.

Only the Executor publication lane admits model attempt settlements. Model
identities are scoped to a Turn. Under Session admission the Kernel rejects
duplicates within each batch. Publication and replay record the first model
intent's Fact sequence. Once an intent exists the Kernel checks the pending
suffix, then consults the Store only if the durable prefix reaches that first
intent. Without a Store lookup the same claim read supplies the staging
snapshot. After a lookup the Kernel reads the current claim again before
staging. Installation always verifies live ownership and the publication
gate under the state lock. Reuse fails before live publication. Completed identities do not
accumulate in resident Turn state. The Store's uniqueness constraint
independently protects direct append paths.
The effect map holds each active ID once. Transitions require the key,
matching effect kind and expected started state. Model purpose, Tool result
identity and image ordering remain separate checks. A Tool effect also keeps
its intent Fact sequence for the lifetime of that invocation.

Fact publication reserves process capacity before sealing its receipt and
installing the staged Turn. Only complete acceptance exposes that receipt.
Session capacity refusal returns the unpublished bodies unchanged.

Mixed domain commits cannot append these records or terminal Facts. Rejection leaves
all staged Facts and domain revisions unchanged. Request evidence follows the
[Session protocol's per-request capacity](../session-protocol/README.md).

Claim issuance validates the private issuer seal, execution binding and claim
horizon before consuming the queue entry or installing an executor owner.
An invalid binding quarantines that Session, reports a permanent observation
error, and releases its unused prepared tree lane. Other Sessions continue claiming.
No effect is started for the quarantined Turn; restart uses ordinary interruption
recovery. Queue entries are removed only after successful issuance or quarantine.

Execution admission belongs to the exact pending message or accepted Turn, not a
mutable Session-wide caller slot. A bounded live registry retains up to 4,096
pending-message leases, grouped by Session so pending-input reconciliation visits
only that Session's entries. Capacity remains shared across Sessions and retained
unpublished reservations. A command reserves its complete input batch before
writing. A failed reservation releases its new slots. Successful publication
installs the complete batch under one registry lock. Replacing a pending
binding reuses its slot. Promotion keeps the input Pending and retains its lease; only
claim, discard or successor retirement releases that entry. Claiming transfers the exact lease into Turn control. A retry
of an already claimed message cannot replace that Turn's authority. SSH ready
messages without a current live lease remain waiting after restart. Explicit
resubmission of the same pending input can supply fresh authority without
duplicating its durable acceptance. Claims and their Agent callers retain the
same provider generation through settlement.
Public mailbox claims consume the pending input's retained execution lease, never
one substituted on the resume token. Continuation arm captures its caller's lease;
both the first reservation and later atomic reserve commands publish that lease
with their pending message after acknowledgement. Rechecking a revoked lease
cannot silently substitute a fresh connection or native execution.

Evidence reference admission retains at most 1,024 original digest descriptors
per Kernel, keyed by Session and Fact sequence. A request checks all cached
sections by reference in one visit. Missing originals need one Store resolver
read per distinct sequence outside the cache lock. Recovery uses a separate
bounded cache while loading unfinished Turns. Evicting the least recently
used original only causes another validated read.

The current-Turn Jobs read port relays an Executor-published weak status source.
It authenticates publication against the exact claim and validates the active
Session/Header/Turn before and after each borrowed preview outside Kernel locks.
Claim replacement or retirement invalidates the source. Restart has no live
sources. The separate Session-scoped completion owner uses the originating
tool effect as both notification identity and attribution. Job numbers can
repeat after restart. Each detached or promoted effect can complete once.
The returned view follows the [shared Jobs contract](../../rsi/session-protocol/README.md).

Continuation admission owns a separate sealed live authority bound to Session,
domain and composition. The registry admits one retained owner per
`(Session, domain)`, at most 64 per domain and 128 in total. Different domains in
one Session must retain the same Header and composition generation. This allows
independent Goal and Schedule owners without granting concurrent Session Turns. Internal command receipts freeze exact reservation data and
domain revision. Durable reservation commands atomically commit their domain
update and matching NextTurn message while the complete Session subtree is idle.
The staged reservation retains that exact message source through the Store
write. Canonical confirmation publishes its guard without rechecking the
immutable issuer or recomputing the text digest.
On an unpaused inbox, held command context can enter the first Step of an
independently admitted continuation. It cannot wake the Session or grant human
authority. Other pending messages retain priority, as does a paused inbox
holding messages. Admission still requires a free mailbox slot.
Pre-commit contention, including capacity rejection, neither commits nor revokes
the lease. Waiting for another owner observes revocation and last-owner release
without retaining that owner. Mailbox claim keeps its existing
atomic activation/Turn/Step/input commit. Ordinary submission rejects fabricated
Continuation sources. Ordinary waking acceptance atomically discards pending
automatic input, and claim rechecks live authority, domain revision and priority.
No-live-lease automatic input is ineligible during startup scanning. Pending-only
discard never cancels a message that already belongs to a Turn.
Lease registration is fenced with shutdown admission after asynchronous binding
reads. Revocation prevents subsequent admission; an already admitted Store
transaction may settle during the overlapping control operation. Pause waits
for pending-only discard under the same Session submission admission, so a
concurrently committed claim is observed as claimed before Pause returns.
Arming a draft checks revision zero and the bound identity and digest against
the candidate's frozen baseline. First reservation checks that binding again
against its supplied candidate. A durable arm also checks the revision and
validates the complete Store page against the selected codecs before a lease
can be issued.
A continuation lease retains its exact Header and composition across mailbox
publication and resident Session eviction, whether armed from a draft or durable
state. Publishing an entry must not replace the generation that authorized it.
A retained continuation pin can be reused only
when its selection matches the committed digest and its codecs validate retained
states. Continuation lookup searches every retained domain for that Header and
selection: pins can share one linked owner while carrying different captured
selections. Registry order must not choose the cold composition. If no retained
pin matches, cold recovery prepares the current composition.
A later generation cannot be overridden by an older retained owner. Changed
generations still reject the old continuation's authority.

Durable turn scheduler and write-behind ordinary plugin. The Kernel is the sole
owner of live session state, Fact sequencing, cancellation classification,
executor claims, 200 ms batching, flush retry, and startup interruption repair.
Submission returns the caller-owned turn identity and exact acceptance sequence
only after that acceptance is durable; its bounded durability wait reports a
flush failure rather than waiting forever when the worker or Store cannot make
progress.
It hard-requires the mechanical `rsi.agent.store` and standing
`rsi.agent.composition` Local contracts and publishes the application and
executor Turn contracts atomically. The Kernel installs its eight [Local supplies](../../rsi-meta/docs/subsystems/supplies-and-capabilities.md)
in one registration before spawning its flush and settlement workers. The worker handles abort
both tasks on drop, including if the Runtime rejects shutdown registration.
Orderly shutdown takes ownership of both handles and joins them after the
drain, even if the caller times out.

Every resident session owns one immutable
composition pin. Fresh admission consumes the draft's exact pin. Resume
preparation issues a move-only, Kernel-bound token containing the authoritative
Header and either the existing resident pin or a validated current cold generation;
only submission of that token can hydrate the session. Resolution therefore
precedes application Workspace mutation, resident capacity, and Fact-log
reads. Fresh and cold sessions use the current healthy source. Cold hydration
publishes changed Domain states and explicit removals before installing the pin. Resident replacement is published at a settled request boundary.
The executor-facing claim seam
returns that resident pin only after validating the issuer seal, live claim
identity, and pointer identity of the one resident Header allocation.

Session command discovery lists the public descriptors in the prepared composition
and reads the current durable control cursor from Store metadata. Command execution
reads Domain state for the callback. Cold preparation supplies that same
snapshot when the selected generation is unchanged. If preparation publishes
a recovery control, the callback reads the new cut. Under submission admission,
the Kernel rechecks the command revision and proposed changes against current
heads and stream positions without loading state or generation payloads.
The command commit owns the prepared input batch. Admission and publication
use that same ordered batch to route messages and request a ready scan. The
candidate retains domain resources through the write.

The independent Session projection read service reports `ProjectionCapacity`
when concurrent capture admission is exhausted.
Its change subscriptions use the shared observer pool and report `ObserverCapacity`.
A state-only command wakes these observers when its durable write commits.
Commands that publish a live input also notify after installing that input.
The read service retains an existing resident pin without acquiring a claim.
It reads current durable watermarks for a resident. A cold view gets the
Header and both watermarks together from the Session summary. Blank rows
do not have an executable generation. Overlapping readers at the same cut
share a single prepared Domain read. That read establishes the history
proof before plugin selection or callback execution. The cold view selects
current plugins without hydrating the Session.
Its declared Domains must accept the durable states; each projection unit owns
its view decode. Capture uses the Store's simultaneous durable Fact/control
watermarks and verifies the requested selected horizon before presenting state.
Bounded capture admission and cancellation are independent of mutation admission;
projection callbacks never run under the Kernel state or Session mutation lock.

Turn domain mutations accept exact-generation validated proposals and optional
Facts as one request. Kernel assigns the claimed Turn as their source, flushes
the preceding speculative suffix, validates the entire candidate state and
budget, and commits both streams atomically under retained source and Session
admission. Read-only domain revision guards are checked under that same admission
without writing the guarded domains. An existing canonical receipt precedes those
checks and remains authoritative. Per-request record/byte limits and retained
memory reservations bound admission; there is no cumulative Turn allowance.
A receipt binds the source, replacements and accompanying Fact bodies.
Same-ID changes conflict. A successful new submission hands the caller the
same immutable Facts as the atomic append after installing their watermarks.
A control-only update advances the durable control position without staging a
Turn replacement or waking Fact observers. A mixed update stages one private
Turn and prepares shared Facts only after reserving the whole batch. Each
commit publishes one activity revision, including when an exact durable
receipt resolves a lost acknowledgement. Retrying an existing receipt leaves
that revision unchanged.

The [activity revision](../turn-protocol/README.md) keeps up to one activity
selection's worth of consecutive single-Session runs in memory. A repeated
publication for the same Session advances only the revision. A multi-Session
commit clears the known suffix. Readers share a snapshot without a new
watch or per-Session subscription. Retirement, runtime changes and Fact
receipts use the same publication path. Fact receipts advance the revision
before waking durability waiters. Ordinary publications update the revision
and select the interested channels together. Both steps finish before waking
any observer. A wake can register or drop another watch. Concurrent deliveries
merge both cursor positions monotonically and cannot undo retirement.

The live Turn-start event marks a first Fact during the existing append
walk. Only a confirmed commit publishes this signal. Queue admission alone
cannot promote a blank in the directory.
For an already committed request the Kernel reads only its original span
through the claim, including when the span crosses a Store page boundary.
An exact single ToolResult may accompany settlement proposals after cancellation
while the claim's mutation gate remains open. Kernel still validates the active
started Tool identity and every proposal; this exception cannot start effects,
reopen ending admission or bypass per-request bounds. Its bounded domain
capture does not open a Step or acquire execution authority.
Result-unknown reconciliation queries that canonical request before releasing
ownership or permitting a new mutation. `finish_turn` owns the bounded atomic
ending transition and returns its shared Fact handles after the commit.
The Step ending, when present, and terminal use the same staging rules as
ordinary publication. Domain mutations cannot append ending records, Kernel-owned
Tool supersession markers or executor-owned model attempt settlements.
Only atomic message entry may supersede outstanding
model calls. Generation history follows the retention rules in the
[generation contract](../docs/subsystems/composition-generations.md).

The [Store](../store-protocol/README.md) decides mailbox capacity at commit.
A refused message, command batch or child reservation returns `Capacity`
without attempting uncertain-outcome recovery. A command that injects
only next-Step input needs no prior mailbox read. A directory change reads
occupancy to omit its optional notice when full.

Submission admission bounds active operations and pending operations separately,
to 256 each. Excess pending work returns `Capacity` before registering Session
keys. An operation locks its sorted, deduplicated Session keys (target, optional
parent and shared root when applicable) before taking one active slot.
Same-Session waiters consume no active slots. A ready acquisition registers
no shutdown waiter and arms no timer. A blocked operation retains its FIFO
position and the original deadline across keys and slot admission. Shutdown
takes precedence when resuming it, including behind an idle compaction.
Proof-bearing retained settlement remains bounded but may finish after
closure. Owned commits keep their admission until settlement.

A resident Session keeps its admission key across operations. Executor
publication and next-Step mailbox entry take the key from the validated
claim's Session. They join the same queue as callers resolving a Session ID
and still validate live ownership at the mutation boundary. A retained key
holds no slot or lock while idle. The last owner removes the exact
allocation, leaving any concurrently registered replacement intact.

Agent mutations prepare and acquire target admission before their final source
check. That check, under the short Kernel state lock, verifies the exact claim,
executor registration, open mutation gate, and execution cancellation. An
accepted mutation holds a move-only source lease through its owned commit task,
Store retries, and resident installation even when the caller stops waiting.
Tool callers additionally bind the ID and intent Fact sequence of an active,
started Tool. The Kernel checks both coordinates under the claim, including
on each side of a settlement domain read. A later use of the ID cannot revive
a caller. The producing response owns the frozen model and Tool selection
for the entire batch, including Program calls. A new Step can only replace it
once active effects close. Each model-origin ToolIntent names a completed Conversation model effect in the same Turn and must match
that response's exact call identity, name and arguments. Only a settled
ToolCalls response supplies these proofs. Staged updates share the response's
immutable proofs by call ID. Each stage owns its outstanding slots, so
failure or cancellation cannot spend a live call. It admits at most 256 calls, 32 MiB aggregate
output and 4 MiB of arguments per call. The
[settled projection](../session-protocol/README.md) supplies a live
response and block proof without decoding or fingerprinting arguments in
the Kernel. A plain or restored settlement instead rebuilds a SHA-256
fingerprint of the typed JSON arguments per call and checks it against
the independently supplied value. Both sides use the current build's Rust
`Hash` representation of borrowed text or non-string JSON. Neither path
retains the model output or parsed trees. Neither has a separate durable
record. Each slot can be consumed once. Final consumption
or supersession releases the whole table.
Model effect IDs cannot be reused within a Turn. Their bounded set is charged
by the existing maximum-provider-attempt count and rebuilt during recovery.
Direct calls, Program children and their callers share the producing
request's immutable model selection and effective effort.
Application Tool admission binds the name to its captured result owner, requires
model origin and admits only the `Unavailable` program role. A request-selected
application registration takes precedence over a same-name Local Tool, including
when that Local Tool is callable from a program. Approval evidence follows the
execution policy; membership in an application catalog does not independently
require an approval receipt.
Pre-start rejection consumes the same exact call proof without requiring
execution settings and grants no caller authority. Invalid JSON cannot produce bound arguments or a typed digest and
cannot be replaced with an invented value to record a rejection; executor preparation fails
before approval or Tool start. Such an unstarted call can still be superseded.
Recovery applies these same
proof checks. A bare rejection with no producing Conversation is invalid history,
not an automatically repairable legacy record. This pre-release format has no
compatibility migration: preserve an incompatible Store for inspection and start
with a fresh Store; the standard product's explicit backup-and-reset operation is
documented in [its launcher contract](../../rsi/README.md). Context caches are
disposable: older fold encodings rebuild from Facts under the selected builder,
while older summaries remain ineligible as specified by the
[Context contract](../context/README.md).
Spawn requires this Tool authority and freezes its selection in the child
Header; an explicit child model resets inherited effort. Claim-only callers
remain available to internal domain and supervision operations.
Spawn retries serialize on the child identity and return the existing initial
message receipt only when the parent, invoking Turn, fork selection, task, Header
and message match. Cancellation stops the waiter; an admitted creation remains
discoverable through that exact retry or ordinary Agent listing.
Release or executor withdrawal closes that gate and defers claim retirement
until the last accepted mutation completes, then clears its owner and requeues
only nonterminal Turns. Terminal publication closes and drains the same gate
before acquiring any submission admission. Fact staging consumes its private
copy of the Turn state. Once a terminal commits, the next queued Turn can use
the released tree lane immediately. Drain uses the
one-minute durability deadline and never forcibly releases accepted ownership.
Before terminal admission, a rejected or abandoned attempt restores mutation
admission after the last retained mutation drains, provided that the same claim
is still live and has not been retired. Restoration installs a fresh stop token;
it cannot revive a cancelled, replaced, or terminal claim. Once the terminal
commit task owns admission, its gate remains closed through Store reconciliation.
The live owner retains the exact immutable issuance accepted by this
Kernel. Its identity proves the issuer at use. A separate issuance with
the same coordinates cannot substitute for it. Live validation also
checks the current executor registration, resident acceptance, resident
Header identity and the same atomic fence as live model publication.
Retained mutations must match both that issuance and the original mutation
gate, including while retiring. Maintenance without a live owner checks
the private issuer seal directly.
Reopening a drained mutation gate preserves that fence, so retiring the
claim closes all prior live leases. One mutex owns the gate's admission phase (`Open`, `Closed`,
`ReopenPending`, `TerminalAdmitted`, or `Failed`), retained wait and active
lease count. The terminal drainer flag changes only under that mutex. A
publisher checking just that flag under Kernel state reads it atomically.
Retirement and draining are independent. Lock order is Kernel state then
gate state. A gate guard never survives an await or an attempt to acquire
Kernel state. Only drainer release can mark the gate `ReopenPending`.
The last lease release and drainer drop use the same reopening rule, and an
admitted terminal never reopens.
An indeterminate retained mutation fails business admission while preserving
explicit claim release. Once Store reads recover, domain receipts and terminal
outcomes remain queryable from canonical history; failed resident state cannot
mask a committed result. Execution resumes only through cold recovery.
Factory preparation borrows the desired configuration and validates limits
once. Activation consumes the private typed limits. Public recovery constructors
still validate raw caller-supplied limits.

Durable observers subscribe to Session changes before their first read.
Submission, cancellation, and flush barriers capture a durable watermark or
subscribe to the exact flush status under the same Kernel lock as the source
sequence. Only an outstanding prefix needs a worker wake and a timed wait.
Completed Session eviction may close the sender but cannot erase a published
watermark. Waiting never looks up that Session again to recover its receipt.
Successful Store commit watermarks notify only touched Sessions. A Fact-only
flush invalidates cached Activity cuts, publishes the resident durability
receipt, then wakes history readers. A model publisher can use its receipt
immediately. History and live delivery can still race and the full settlement
remains available on replay. Fresh submission always holds the Header with its
initial Domain control and resources until atomic publication, which also
notifies that root's tree-membership watch.
One atomic commit retires the execution leases of its claimed, discarded
and replaced inputs together before notifying Session observers. Its Session
watermarks, edited domains and new child membership publish under one watch
registry lock, with one directory revision and wake. Lost acknowledgements
can signal affected domains and tree membership but cannot advance a
Session cursor without a confirmed receipt.
Watch entries exist only while subscribed and keep the highest committed Fact
and control positions for that Session. A Fact-only flush advances only the
Fact position. A receipt recovered by request identity publishes its positions
just like an acknowledged write. Late receipts cannot lower either position.
Durable observers subscribe before opening with a control page. That page
also gives the Fact tail at the same snapshot, so a caught-up Fact cursor
needs no extra read. Later receipts wake observers for work beyond their own
cursors. Retirement forces a Store read even if a receipt arrives late. Other
subscribers still receive runtime changes without new log records. Observers
recheck both positions every five seconds for writes recovered outside the
local notification path, even when one stream stays active.

Observer retention has its own default 64 MiB canonical-payload budget, separate
from read materialization.
The pool is shared by all Sessions and observers of one Kernel: retained handles
from one consumer can cause `Capacity` in another. Release those handles before
retrying from the last delivered cursor.
A read reserves its page's actual retained bytes before releasing transient read
admission. Retained admission never waits:
failure releases the page and returns `Capacity` without delivering a cursor.
Durable observations retain at most one page, alternating controls and Facts;
live Facts are also charged. The item handle owns the charge through all
consumer clones, including a renderer queue after the stream is detached.
Configuration can tighten the pool only while admitting one maximum Fact.
Activation terminals must use `finish_turn`, which commits the
terminal and activation transition together; raw terminal publication is only
valid for direct Turns.
Agent interruption publishes its cancellation Fact only after the direct atomic
commit succeeds. Ordinary external cancellation retains write-behind behavior.

A parked human or Agent wait retains its mutation lease while its durable resume
is recoverable. One claim can own only one wait through completion of its cleanup;
a second park is rejected before touching durable state or elapsed admission.
Resume checks the exact activation under retained Session admission
and accepts an already-running activation after a lost commit acknowledgement.
An attempted park owns reconciliation before its commit acknowledgement: cleanup
reads back the activation and resumes a committed park, including when the park
acknowledgement was lost. A failed park reports its original cause; if cleanup
also fails, the bounded diagnostic includes both failures.
I/O, cursor contention, and admission waits retry every five seconds independently
of cancellation or shutdown. Retained submission admission still observes the
bounded queue/slot capacity after producer closure; Capacity is a retryable
pre-mutation result and does not release the parked wait's retained ownership.
A deterministic ownership, lifecycle, or Store
validation failure stops retrying, latches a bounded permanent Session failure,
and releases the wait's local ownership. The failed Session cannot be reclaimed
for another model run; durable recovery remains responsible for its unfinished
activation. The resume caller waits at most one minute; timeout or caller drop
cancels lane reacquisition while the tracked cleanup retains ownership until
storage recovers. Failed executor parking uses the same bounded waiter and owned
cleanup. An unavailable or corrupt Store cannot be reported as a completed resume
or a successful drain. Only human waits pause elapsed execution; Agent waits retain the
ordinary execution budget.

Flush and waiting-activation settlement have independent workers. Runtime
settlement retains its cursor across 16-session slices, isolates local errors,
and exposes bounded read-only health; startup recovery remains fail-closed.
Global diagnostics clear only after a complete error-free scan, while an
enumerator failure backs off independently of wake notifications.
Finite admitted tasks share one task tracker. Shutdown closes producers and
admission before draining that tracker with flush still running. The
settlement worker finishes its admitted Store page read before exiting.
Abandoning an asynchronous reader can leave its blocking database task
holding the writer lease. The public shutdown wait has one five-second budget
for the whole drain, including worker joins. Slow admitted work can outlive
that budget. Background drain retains all live resources through final
flush, worker exit, and resident quiescence.
Parent settlement that becomes eligible after the settlement producer exits
remains a durable waiting activation for the next recovery. Shutdown drains
accepted commits, not every subsequently eligible ancestor transition.

Durable waking-message selection rotates a cursor and caches at most 256 roots
under a short scheduler lock. Recovery, settlement, child enumeration and
root selection all check progress against their requested cursor and count. Page reads and preparation run outside that lock,
and ordinary candidates use source metadata without reading their mailbox.
Continuation candidates retain pending-only cleanup under submission admission,
even when their Session cannot be claimed. Cancellation stops new scan work;
an admitted discard keeps its existing commit ownership.
An exhausted root listing stays idle until new work or the five-second
fallback. A successful activation counts as exhaustive only when it
consumes the last candidate. A skipped root, unfinished page or further
candidate keeps normal discovery live. Preparation has at most four jobs
and one job per root. New durable input
requests another root scan even while the previous final page still has a
blocked preparation; retained preparations continue to count against the bound.
One reservation exclusively owns the page read or the exact root. The
scheduler installs its result and returns its slot under one lock. Cancellation
releases the caller immediately. A page read already in progress remains
shared with replacement waiters and joined by shutdown. An abandoned slot
requests a new scan. A candidate reserves one of
its tree's three lanes before composition preparation and transfers
that lane through the resident Turn into the executor claim. Failure in one root's bounded Store scan is
isolated from later roots and from the executor lease; an otherwise idle claim
loop retries skipped roots every five seconds as well as on commit notification.
Enumeration failures retain their cursor but fence further page reads for five
seconds, including reads triggered by unrelated claim notifications.
Transient enumeration I/O is retried. Other global enumeration errors propagate
through `claim` and stop the receiving executor pool; the health snapshot retains
the bounded diagnostic.

The live scheduler is a bounded working set, not a mirror of durable history.
Recovery streams lexical pages of sessions selected by the Store's open-turn
index, retains only nonterminal control, repairs it, and releases the idle
session. Closed historical sessions are not visited. Admission, recovery and
claim release queue eligible Turns. Claiming consumes the candidate, and only
nonterminal work can return on release. Only a terminal receipt can expose a
new head Turn to claim waiters. It also requests a mailbox scan, even
without a resident successor or while another root is preparing. Direct and
activation endings wake the scheduler after releasing Session admission.
Other receipts advance durability and deliver committed cancellations without
rescheduling the current Turn.

The terminal Fact owns the outcome. Activation settlement and parent
delivery borrow it. Each durable control owns the result it publishes.
Only the head Turn can reach a pending terminal. It records the sequence
for control writers. The receipt advances the durable watermark and
removes the Turn under the same state lock. Outcome queries then use the
indexed Store.
Permanent flush failures defer to canonical history. Runtime terminal commits
evict idle Sessions.

The per-Session Turn limit counts open Turns. A head awaiting its terminal
receipt releases one admission slot while keeping its successor ineligible
for a claim. Replay removes a terminal immediately, so its resident count
already reflects that boundary.

The write-behind worker parks without a periodic timer at zero
reserved bytes. It subscribes to process-capacity changes before checking
that counter. The first reservation from zero wakes it to arm a 200 ms
deadline. Further reservations leave the deadline in place. Explicit
barriers for pending Facts request an immediate scan, and slow Store I/O
cannot cause back-to-back catch-up ticks. Store and read contention retry
after 100 ms without charging the I/O failure count. Consecutive I/O failures
double that delay up to five seconds. The eighth latches a permanent failure.
A successful receipt restarts the count. Permanent flush
failure is sticky on the session and terminates both explicit durability waits
and attached observations with `TurnError::Flush`; later submissions to that
session receive the same failure. Store diagnostics crossing the Turn seam are
UTF-8-safe and bounded to the durable Agent diagnostic limit. Ordinary Store
access failures use `TurnError::Store`; they are not mislabeled as a durable
flush failure. Store corruption, including invalid page or capacity responses,
crosses the Turn seam as `TurnError::Invariant`. Recovery terminalizes durably cancelled work
as `Cancelled` and all other unfinished work as `Interrupted`. Effect start
Facts require their matching intent to have crossed the durable watermark.

Instrumented builds count a submission lock or a budget at its acquisition
attempt, including capacity refusals. Reusing a held permit or awaiting an
already pending FIFO request does not count a second time. The
[shared observers](../../rsi-counters/README.md) compile out of ordinary builds.

`KernelLimits` owns four process-wide admissions independently of per-session
bounds: total speculative Fact bytes, Store-read materialization, retained
observation bytes, and attached observers. Defaults are 64 MiB, 64 MiB, 64 MiB,
and 1,024 respectively and configuration may only tighten them. Ordinary pages
first reserve 1 MiB. A typed first-record capacity reply releases that worker and
permit before joining the FIFO budget queue for the exact reported record size.
Every page uses a fixed cursor; a second capacity refusal or an invalid reported
size is Store corruption. The preparation lease remains pinned across this single
fallback, never a held-permit upgrade. Returned pages must match their requested
cursor, turn and effective count, including speculative Fact merging. A claim
page that starts at or beyond its durable watermark returns the captured
resident suffix directly. Later Turns stay hidden but advance its scan
cursor. Store-backed pages recheck the claim after I/O and append the
speculative suffix only after scanning through the captured durable watermark. A byte-limited Store page can contain fewer Facts
than the requested count while leaving durable Facts unread; its cursor must not
jump over those Facts to the pending suffix. The indexed mailbox
retains its fixed pending-prefix admission. Checkpoint reads use a one-shot
ByteAdmission. Its worker owns the preparation lease and one global permit
for the actual encoded length until materialization finishes, even if the
caller disconnects. Global pressure is a cache miss. Local pressure keeps
its original meaning and Context owns the returned bytes. Checkpoint writes
skip only blobs larger than the configured read budget; smaller caches remain usable.
Indexed turn-boundary and cold Header reads use the same admission. Retry checks
read and compare the small Header before materializing the acceptance, then
consume that acceptance without cloning it across another Store round trip.
Fork capture reserves one Header read at a time. Completed source Headers become
operation-owned retention: at most 32 Headers, each bounded to 1 MiB encoded.
That 32 MiB encoded bound is separate from transient Store-read admission; it is
not a process-wide retained-heap limit. Reader leases and Kernel ownership also
remain live until the reader is released.
Capacity and completion paths use the Store's metadata-only mailbox summary,
so reading an exact count and Fact/control tails does not reserve or decode the
payload prefix. Identity-only Agent-tree scheduling and settlement reuse the
Store's one-call recursive descendant snapshot.
Tree selection for control and approval operations validates the requested
Session before using its Header lineage, even when presentation can read its
bounded metadata independently.
Waiting activation settlement is retried by the Kernel worker after an
in-process settlement failure and by a bounded five-second fallback scan, so a
durable descendant terminal does not require process restart to settle its
ancestors.
Installed Sessions, hydration leaders and fresh reservations share a
256-Session limit. A fresh submission checks for a durable identity once
under its Session key. An existing identity permits an exact Turn retry
only. Direct Turn acceptance checks capacity and publishes the prepared
Session and Fact together under one state lock. Mailbox creation reserves
capacity across its asynchronous commit. Cold admission reserves before
loading control state.
Followers for the same Session share the leader's reservation. A resident
submission checks authority and takes its reservation under one state lock.
Resuming work rechecks any live Auto authority. On cold mailbox admission the
same permission selection supplies both the review binding and the default
sandbox. Reuse applies only to the matching durable control position. A resident
or changed Session resolves the current selection. The message override and
delegated ceiling still apply.

A stop targeting a resident Turn needs no
new execution authority and stays available after withdrawal. A stop that
requires cold recovery reads one current domain cut under submission admission
for both generation selection and adoption. Cold installation still requires
all execution checks because it can wake other queued Turns.
Slot and same-Session admission waits share the one-minute durability
deadline. Shutdown closes both wait paths before the final flush.
An application maintenance callback reserves the driver under this same key,
then releases the submission mutex so mailbox edits and submissions can commit
under the ordinary admission deadline. Only idle compaction holds that mutex
for its command and extends the wait of a queued submission.
Its owner lives in memory. Release signals waiters on that callback and
reschedules a deferred claim. An empty callback leaves the public activity
revision unchanged. A Host restart recovers ordinary durable mailbox entries.
Activation terminal preparation acquires the child and optional parent
submission admissions before taking and flushing its final live-tail snapshot;
a Turn accepted during earlier descendant preparation therefore becomes part of
that terminal's durable prefix instead of producing a contradictory-state error.
A write-behind append may already be in flight when submission admission is
acquired. A controls-only Agent commit that loses its Fact-tail compare to that
exact resident suffix waits for the suffix to become durable, refreshes only
the affected Fact-less append cursor, and retries once. Other Store conflicts
retain their ordinary failure meaning.
A submitted message moves into its acceptance. With admission held, only
Facts already pending can race that acceptance. When the observed Store cursor
covers them, the Kernel hands off the batch without retaining a retry copy.
Dropping a reservation releases its capacity. A cancelled hydration leader
settles all followers before removing the shared load. Installing a hydrated
Session releases its load reservation under the same state lock. Joined
readers observe one completion, even if shutdown races the leader. Only a
load with open Turns wakes claim waiters. Resume submissions pin the loaded
Session through admission. After a failed admission the last pin's release
immediately evicts an otherwise idle Session. Fact publication
consumes owned bodies and reserves aggregate process bytes before installing
any turn control or pending Fact. Closing Kernel admission fences publication
before it can install live or pending state. A candidate batch that cannot fit
even in an empty per-Session or configured process budget is invalid; capacity that this
Session can release returns the canonical unpublished bodies as
`FlushRequired`; transient process capacity held by another Session instead
waits, within the durability bound, for a global commit notification. A Session
that latches a permanent flush failure also wakes its own publication waiting
on that global capacity signal, so the publication observes `TurnError::Flush`
instead of expiring as generic capacity pressure.
Publication checks intent pricing against the claim's immutable Header during
staging. Only an admitted batch creates shared Fact handles and installs its
projected byte total. A flush releases the bytes of its committed prefix
together before waking observers. Cancellation tokens in that prefix fire
after watermark publication. Both pending capacity and retained mutation
drain use broadcast notifications captured before the operation or check that
could leave a caller waiting.
Observation consumes
watch watermarks with `borrow_and_update`, preserving durability advances that
arrive while the stream is not being polled. Durable observation reads bounded
pages and emits their Facts incrementally. Before retention or cursor advance,
both Fact and control pages must echo the requested cursor, respect the effective
count of the successful attempt (one record after a capacity retry), and pass their bounded contiguous-page validation. A mismatched response
ends observation without delivering any of that page.
In-process commits wake only observers of the affected Session; a bounded
five-second poll also reconciles missed commit acknowledgements. Tree-membership
watches follow this Kernel's root and child creation notifications, including
atomic and write-behind creation attempts with an uncertain Store acknowledgement. Such a notification
is a requery hint, never proof of commit. The standard
Host owns the sole Kernel and Store writer lease; concurrent external writes
are outside that ownership contract. Speculative lookup
is direct within the contiguous pending suffix. Flush selection snapshots only
`Arc` Fact handles while holding the global Kernel lock; materializing the
Store-owned batch occurs after that lock is released.

Successful shutdown releases resident sessions and generation pins after all
admitted tasks and workers have joined. A bounded timeout reports that drain
continues; escaped handles cannot admit new work, and background completion
releases pins only after actual admitted work finishes.

The Kernel stores Context checkpoints only after verifying that the claimed
turn is durably terminal and that the checkpoint covers the unchanged durable
and live tail. The terminal claim retains private immutable fields and its
Kernel issuer seal, so maintenance can reject foreign claims after normal live
claim ownership has retired. A maintenance-only unfiltered read can include later accepted
turns in the Context-owned checkpoint; each later claim carries its own exact
acceptance sequence so the executor restores only a checkpoint preceding that
claim. The Kernel checks terminal status and suffix thresholds once when
issuing a maintenance target. Each page must still match its issuer, indexed
durable tail and any resident Session's stable position. A changed tail or a
newly claimed turn defers replay to a later terminal. Queued input alone is
eligible. Store CAS and Context's exact-prefix proof protect publication
against concurrent writes. A cache failure leaves the Fact log intact.
Checkpoint reads use non-waiting shared byte admission: either concurrent reads
or a checkpoint larger than a tightened quota cause a cache miss and Fact replay.
Writes larger than the current quota are declined. No fixed read headroom is
reserved: a quota-sized checkpoint can be read when the shared pool is idle.
Startup recovery revalidates accumulated usage and any exhaustion marker
against the immutable session budget before choosing a repair outcome. Repair
uses only durable Header/Facts and does not build an Agent composition; the
current generation is acquired later by cold resume before resident admission.

`AgentKernel::observer_snapshot` exposes current, peak, and rejected admissions
for turn, durable Session, tree, and projection observers, plus their shared
total and retained observation payload bytes. Categories are diagnostics, not
separate quotas. Admission still uses the one configured total limit. Concurrent
fields are sampled independently; this snapshot is not an atomic ownership graph
and cannot authorize new work. Completed teardown, including retained idle
consumer handles, must return the current observer counts to the prior baseline.
Observation payload bytes remain charged until their last delivered clone drops.

Human submissions and admitted Goal continuations can reactivate a durable child
Session after its parent activation has settled. Its frozen tree lineage, shared
root admission and bounded parent-completion reservation remain unchanged. Agent
messages still require an active parent; an existing parent activation is guarded
atomically for every source. Attaching or inspecting a child never creates an
activation. The ready scanner skips activation-owned children whose source
requires an inactive parent to resume first. It uses the captured subtree,
continues to later messages, and leaves the skipped input pending. Claim
commit still checks the live parent. Plugin children have
independent execution lifetimes.

Speculative Turn copies share Tool source metadata. Ordinary text/reasoning
events do not copy it. Argument chunks expose an immutable prefix length per
snapshot and append under their own short lock outside the global Kernel mutex.
A divergent speculative append copies only that partial tail; ordinary streaming
appends retain the same bounded chunk. No snapshot observes an unpublished suffix.

Historical payload reads prepare validation before reserving materialization
bytes. Each read takes the validation lease by value. A page retry shares
the same proof. The caller polls the admitted read directly. If the caller
stops waiting, the original runtime finishes the in-flight read. The read
owns the Store, validation lease and byte permit until completion and
returns both guards with the result. A Store panic becomes an I/O error.
Observation transfers retained admission before releasing
transient admission. Metadata-only reads do not acquire history proofs.
The write-behind worker retains independent in-flight Session futures, at most
one per resident Session and 256 overall. Publishing a successful receipt also
selects the next batch from that Session's pending suffix under the same state
lock. The worker schedules that batch after unlocking. Other Sessions progress
independently while one waits. Shutdown drains accepted suffixes as well as
already selected batches. The ordinary timeout leaves its owned drain alive.

Cold resume and cold resource/projection reads obtain immutable Header metadata
and prepare history for the current Domain cut. During ready-message activation
the scheduler passes the Header checked for execution admission into cold resume.
Recheck the pending execution owner under submission admission before claiming.
The resume token supplies the immutable Header and composition only.
Mailbox submission uses the immutable Header on this Kernel's resume token.
The validated mailbox read checks current membership, both tails and any
existing acceptance. A fresh submission compares a durable Header before
returning a prior receipt. [Retirement](../store-protocol/README.md) prevents
reuse of a deleted Session identity.
Hydration takes the most recent working directory from the same
[open-Turn page](../store-protocol/README.md) as its durable tails.
A competing load takes precedence, and hydration still checks the Domain cut.
The committed selection on that cut selects a matching retained pin first.
Cold selection, preset changes and generation adoption take their
[composition inputs](../composition-protocol/README.md) from the current page.
Resume checks all still-declared states during adoption, including those no
plugin needs at activation. Read-only resolution checks them against the selected catalog without
adopting it. Both use the [catalog's admission rules](../composition-protocol/README.md#typed-domain-proposals)
once per retained state for that read. The scheduler may reuse an unchanged
cold selection while claiming its ready message. The open-Turn snapshot
under submission admission must have the same control tail. This reuse
requires no generation change, Domain mutation or plugin validator. It
ends with that claim attempt. Bind live review authority at installation.
Other hydration independently admits the cut it publishes.
The Kernel never decodes an integration's manifest
or installs Tools after the catalog is sealed. A new fork selects the current
composition and applies the existing per-Domain fork policy; integrations whose
catalog must stay with their selected generation reset to their initial state.

At acceptance and replay the Kernel binds the Header's shared output contract
only to an activation that claims the initial output message.
A structured conclusion must settle the exact started `report_result` Intent,
including its effect and retained-result identity, under the initial activation's
frozen output contract. Other Tools cannot publish structured conclusions even
through a settlement contributor. Kernel publication and replay enforce this
binding before accepting any result or accompanying Domain mutation.
Fact staging reads the current catalog and leaves the execution lease,
claim owner and admission lane resident. Installing staged Facts preserves
the reporting runtime and Jobs handles selected during staging.
Terminal outcome selection and its result reference use the same admitted Turn
snapshot after pending mutations drain. A conclusion that settles before terminal
admission must not become a missing-output failure. Descendant cancellation uses
that same final outcome. An unsuccessful parent stops each activation-owned
descendant with work in one admitted Session cut. It cancels open Turns and
pauses retained input together, so promoted steers cannot reopen the subtree.
The terminal drain fences new ordinary Fact publication;
the final installation rechecks that fence after staging outside the global lock.

Exact message-claim retries recover the existing durable acceptance receipt before
checking whether a new claim may start. A resident active Turn prevents a new
claim, but cannot hide an already committed exact receipt.

Scheduler-created message Turn identities bind both the recipient Session and
accepted control sequence. New identities encode a 64-bit SHA-256 session tag
and the accepted control sequence as `m{tag:016x}-{control_seq}`,
sharing the session prefix across turns while keeping parent and child turns
distinct in forked model context. Stored Turn IDs are opaque.
A per-Session sequence alone cannot name a Turn in
forked model context, which retains parent and child history together. Activation
and Step coordinates remain scoped by their durable Session records.

Ordinary successful child completion carries the public text of its final
Conversation model attempt only when that attempt finished with Stop without
Tool calls. An empty, incomplete, failed or Tool-producing final attempt does not
reuse an earlier answer. The reply fits within the existing 8 KiB **encoded complete-message** reservation, including
metadata and JSON escaping. The Kernel measures only the empty envelope
and truncates the existing text on a UTF-8 boundary when necessary. The
accepting control validates the complete message. NUL/DEL are shown as
literal escapes. Reasoning and
Tool calls are excluded. The Kernel reads only that exact child Turn, with a
4 MiB processed-Fact scan bound and at most 128 backward pages, starting at the
captured child tail and stopping at its latest Conversation intent. Store page
materialization retains the ordinary Store read-byte budget. Earlier large Tool
results do not consume the reply scan when the final attempt fits in the tail.
These are independent bounds: pages may contain multiple Facts even at the minimum
Store-read capacity. A Store returning shorter pages can exhaust the page bound
before the byte bound; lower global read capacity does not force one-Fact pages.
Read failures and exhausted scan bounds produce an explicit omission notice;
optional reply extraction cannot prevent durable terminal settlement.
Omitted or truncated replies are explicit. Only public reply projection needs
the child's flushed prefix before acquiring the parent/child submission pair.
It runs after the child's publication drain. Waiting-ancestor settlement scans
the immutable terminal Turn before taking that pair and then rechecks its
activation and Fact watermark. Slow reply reads cannot hold parent admission.
Cancellation may still append during the scan, so live completion resamples and
flushes the child's current tail under admission before staging its canonical outcome.
Structured output keeps its exact result locator. No extra Tool permission is required for
a child to return its ordinary final answer.

Safe-boundary mailbox entry returns zero for ending, cancelled or budget-exhausted
Turns even after their last Step closes. Terminal settlement promotes pending
completion notifications and bound Human Steer messages; explicit NextStep
messages remain non-waking for a future Step.

A successful wake or Step claim consumes every pending NextStep message.
The existing Session admission mutex records that the Step queue was drained.
Step checks, contribution reads and Fact or domain publications can reuse
this result after acquiring the same mutex in FIFO order. A Step check
that immediately acquires this mutex and sees a complete drain needs no
pending or active submission slot. Shutdown still takes precedence. Busy
or unknown queues use normal submission admission. Every admission
that can add input clears it before handing out the guard, including
parent, command and retained work.
New keys start unknown. A failed or cancelled claim never certifies a drain.

While holding the recipient's submission admission, the Kernel selects
the open message Turn from its resident Session. Recovery resolves every
unfinished Turn before accepting work or reconciling waiting parents.
The Kernel keeps an open Turn resident through its terminal commit, even
while parked. A child completion belongs to that Turn until settlement
can promote it, including during cancellation. A direct Turn or a settled
parent awaiting descendants has no message Step. New steer inputs require a
message Turn still accepting work. The mailbox snapshot and atomic append
remain the durable authority for pause, capacity and sequence checks.

Program-origin Tool calls are children of one still-started Coordinator effect.
Their monotonically admitted ordinals cannot be reused. The Kernel issues
the same Session background scope as a direct shell call while that parent
remains started. The scope never comes from arguments or serialized history. Live admission looks
up each Local role by name in the claim's frozen catalog outside the Kernel
state lock. While the effective Step uses SDK bindings, a Callable Tool requires
Program origin. The Kernel checks the frozen Step filter and delegation
when enforcing that requirement.
Recovery uses recorded provenance without consulting a replacement catalog.
The coordinator may overlap its own nested calls. Policy capture accepts
parallel-safe siblings of that coordinator. Only a parallel-safe Tool may
start alongside them.
The outer result cannot settle while any nested effect remains open. Each
internal call retains ordinary policy, approval and Turn budget accounting.
A resident Session allocates one transient binding scope on its first coordinator
start. Eviction discards it. New children and forks start with empty scopes.

Queue conversion checks current resident Turn authority under Session submission
admission. Running Turns and permanent flush failures are not evictable; startup
repair settles unfinished durable Turns before the service is exposed. A cold
Session therefore has no live conversion target. Receipt replay, replacement and
withdrawal do not load a new Agent composition or reserve resident capacity.
An accepted replacement moves the submitted content into the successor, preserving
the predecessor's source, options, delivery and queue position. Conversion retains
the original content and binds the successor to the specified live Turn.

New Agent mutations retain the original claim's current Execution admission
through their owned commit. Exact Tool-result settlement and terminal cleanup
remain available after revocation. They record already accepted work.
Reconciliation captures
the pending index before reading durable state and prunes only unchanged entries
from that observation; concurrent child publication cannot be erased by a stale
Store snapshot. Wait parking
retains admission only through its finite park transition, then releases it before
idle observation. Wait cleanup retains its existing lifecycle proof, not a new
business grant. Agent reads check current execution admission before I/O and before
publication. Quiescence clears pending input leases after accepted tasks drain,
so a retained Kernel handle cannot keep a stopped provider connection alive.

Session retirement reserves the same exact Session submission keys as mutations,
without waiting for active owners. It rejects loading, queued, claimed, pending
durability and uncertain cleanup before returning a guard.
The guard holds those keys through the Store retirement commit. Only after that
commit may it release the selected resident composition pins; shared generations
and unselected Sessions remain owned normally. Unknown capability means refusal.

A confirmed new Turn admission wakes local activity observers. A confirmed terminal also carries the Session ID, terminal Fact sequence and failure classification. Startup replay and historical reads emit no completions. The event conveys no Session access. Activity notifications use `ContainedEmit`: a panicking observer cannot starve later observers, unwind the caller, or convert an already-durable commit into an error, and failed listener counts accumulate in `activity_observer_health`.

Review publication flushes the pending suffix before committing an attempt.
[Review pages](../turn-protocol/README.md) use the same claim visibility
and Store admission as live reads. Stop at the committed anchor and recheck
claim ownership after I/O. A later Turn stays hidden even when its acceptance
precedes that anchor.

The Kernel serializes review publication under Session admission. Each
publication reads the current domain and watermarks together, allowing
other Session commands while the reviewer runs. The [review head](../session-protocol/README.md#response-reviews)
admits an outcome before object publication. The Kernel retains the object
through the domain append. Only an open originating Turn can publish. Only a
still-live matching claim receives the grant after durable publication.

Each Auto selection shares one authority across its Turns and staged Fact
updates. It belongs to one uninterrupted [enabled interval](../../rsi-settings/protocol/README.md).
Disabling Auto immediately invalidates that authority. A rapid re-enable cannot
revive a pending review or prompt. Subscribe to `safe_calls` after observing
enablement. Each response samples this live flag before checking the interval
so a disabled interval cannot supply an exemption. Starts check the interval
and the selection's withdrawal token without another Settings read.
The watcher cancels stale reviews and prompts before issuing conditional
permission changes. This includes idle Sessions
with live observers even after execution residency ends. For unloaded observed
Sessions, check the current selection and, if absent, the immutable Session
default. Only an Auto selection needs an executable composition to issue the
permission command. Unobserved, unloaded Sessions require a new selection or reactivation before execution. No background
scan or list of past Auto Sessions is retained.

A durable projection takes its import flag from the same Store page as its
Domain states and Fact watermark. The flag is absent from mutable plugin
inputs. Draft snapshots always report false.
