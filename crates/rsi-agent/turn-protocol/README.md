# rsi-agent-turn-protocol

Tool approval resolution is claim-bound. The Kernel supplies the
[Session policy](../permission/README.md). A Host `ModelSupport` implementation
resolves a `ReviewerRoute` from the producing language selection and Session
protection, pairing the exact selection with provider calibration. An absent
route cannot silently switch to a Host default. The policy also receives
the first accepted human text and selected route of an unseeded root, without
claim authority. It must return immediately and may decline the input.

`begin_review` returns the previous denial’s Fact anchor alongside the
committed checkpoint. This lets the reviewer distinguish consecutive
denials from an intervening unreviewed batch in the same transcript pass.
After publication, `read_review_facts` supplies ordered
[transcript pages](../auto-review/README.md) through the response's durable
model settlement. Each page retains claim isolation and advances by the
original Fact coordinates. It excludes any speculative suffix.

`ResponseFallbackContract` is a single-use human choice for one complete
response on reviewer failure. Its lifetime is bound to the live claim and
source model effect. No answer is remembered. A denial, withdrawal or Never
policy precludes asking. Missing, oversized or unanswered requests cannot
grant a start. The prompt admits a nonempty ordered batch up to 64 KiB
of compact JSON. Admission measures borrowed arguments before taking an
owned copy. The immutable prompt carries its exact size for observation.
Deserialization admits the same complete body. Ordinary Tool approvals
use their own single-action protocol.

Resume checks the effective preset of the selected composition pin against
its creation Header, including any alias resolved during selection.

Regional compaction binds the plugin's selection to the observed native Fact
cut and open Turn. Only the driver retaining that Turn's live claim may
dispatch a model request. Its effect identity identifies the installed summary.

Trusted Host plugins can move a local Session to an existing directory. Each
change and its next-step notice share one commit. A full mailbox leaves the
move in effect and the Host reports the undelivered notice. Selecting the
current directory is idempotent. An idle Session stays idle. The next model
step and new Tools use the selected directory. If it disappears, the Kernel
returns to the creation directory and notifies the model. Processes already
launched retain their original cwd.

A resident activity row carries its tree root for subagents. This local roster
grants no visibility. Consumers must admit both the root and the descendant
before reporting running subagents.

The optional Session archive service supplies committed membership to the
executor at model admission. The navigation owner resolves subagent ancestry.
A blocked Turn records its terminal outcome before creating a model intent.

Message feedback uses Session submission admission to compare and append one
operator rating without loading a cold Agent or starting a model turn. A
version conflict returns the current rating to the caller.

A started Agent Tool may address a registered Agent command on the root of
its own tree. The Kernel takes the root and the caller from the issued claim
and the request identity from the started effect. Its command envelope binds
the caller Session ID and the supplied input. The root callback selects its
own domain and validates the operation. The command may replace state only.
It cannot submit input, launch a Turn or grant continuation authority.

The callback runs against captured root domain state. Admission checks the
proposed domain predecessors and the live caller before publication. Other
root activity may advance the control sequence without changing these domains.
The Kernel binds the receipt to the actual predecessor at publication. A retry of the same
effect, contribution and input can recover the original receipt after the
root advances. Client-supplied command requests still include their explicit
predecessor in retry identity.

Host controllers can select one current domain by name. The Kernel reads its
canonical snapshot and control sequence from one Store observation under the
same bounded admission as a full domain read. An absent domain yields no value.

A reserve callback can opt into recovery of its already accepted mailbox input.
After loss of its live owner, the inbox waits for a newly armed Host lease.
Claim requires the selected generation to declare that same recoverable
command and verify the original reservation receipt and exact input. If the
domain has advanced, its reserve callback must confirm the same input is still
unsettled in the current state. An explicitly revoked live owner blocks claim.
Ordinary waking input can still supersede the pending message. Recovery claims
the existing message and spends no new round.

`open_fork_history` and `open_checkpoint_fork_history` return operation-owned
readers over authenticated inherited intervals. Their source Headers are ordered
oldest first and own each interval's terminal cut; bounded pages return progress
within that cut. Readers retain immutable proof pins and weak Kernel authority.
An idle reader does not extend the Kernel or Store lifetime. Once the Kernel
owner is released, later reads fail with ShuttingDown. An admitted read retains its owner until I/O
finishes. Scope readers to one reconstruction. Checkpoint admission checks the
claimed Turn's durable terminal and absence of speculative state before and after
each page, including the last page; a stale admission declines that page.

`prepare_composition` is admitted only between settled request series. An unchanged
selection returns no candidate without reading Domain payloads. A candidate retains
a validated mutation lease and current-state cut until dropped or committed.
Session submission admission is released during build and Context replay.
The executor first opens its Context with the candidate builder and reconstructs
framework history; only then may it consume `commit`. Dropping or rejecting a
candidate leaves the old generation selected. Commit survives caller detachment
and publishes the selected code only after its exact durable receipt is proved.
`generation_status` exposes the resident selection and latest bounded candidate
rejection. Rejections are transient diagnostics, not Session history or a second
durable selection. Their clearing and retry rules belong to the
[generation contract](../docs/subsystems/composition-generations.md).

`request_step` opens or reuses the claim's charged Step at a safe, flushed
boundary. Pending Tool context is claimed before the Fact cut of either request
capture, including the complete callback snapshot. It can read one current domain by name at that Fact cut. Omitting
the name needs no domain read. This operation supplies no history reader.
Preset callbacks use `contribution_context` for the complete snapshot.

`wait_idle` observes this Session's driver quiescence: no accepted nonterminal
Turn, active activation or unpaused waking input. Paused and nonwaking input do
not keep it busy. The check does not reserve future idleness or wait for unrelated
descendants. It follows replacement work until one idle cut is observed, uses
Session change notification, and ends on Kernel shutdown or caller cancellation.

`CancelTarget::Session { keep_inbox }` stops the Session's inbox and every
accepted nonterminal Turn captured under submission admission. One atomic append
pauses the inbox, requests Turn cancellation and, unless `keep_inbox`, discards
pending messages. If either Session's inbox
is stopped when an ordinary subagent settles as cancelled, the parent records
the completion and its cancellation together. The receipt remains in history.
It cannot queue another model Turn. Later waking inputs resume
normally. The result acknowledges the stop request, not executor convergence.
An already paused, unchanged Session returns `accepted = false`; a Session is
never a terminal cancellation target. Turn and Message targets retain exact-id
idempotence. A Session stop is a new capture on each explicit call and must not
be automatically retried after an unknown transport outcome.

`CancelTarget::Inbox` clears all pending input captured by that same admission,
without cancelling any accepted Turn or changing inbox suspension. An empty
inbox is a no-op. Like a Session stop, it captures a new cut and is not replayed
automatically after an unknown outcome.

An authority for a started Tool exposes its durable effect and exact
retained-result identity together. This lets an external executor correlate
a read-only outcome lookup with the admitted call.

Plugin record segment reads resolve the requested producer and starting offset in
the selected Session. A draft supplies its frozen domain baseline and retains its
CAS references during the read. Published reads use the durable Session lease.

`prepare_fork` captures an independent unpublished draft at the supplied
`ForkPoint`, before an accepted source Turn or through a terminal source Turn.
Before excludes the selected Turn without waiting for it; neither point copies
an open execution into the child. The caller authorizes the source Header and execution
location; Kernel rechecks its immutable identity, resolves the exact Fact/control
cut, pins the target preset and transforms its baseline. The payload retains the
same Store validation proof used to read the source Header. The caller retains Session lifecycle ownership through
publication or release to block source retirement. No Agent execution owner is inherited.

The started Tool caller seals its producing Conversation intent position
for a `BeforeStep` subagent fork. Nested calls inherit the coordinator's cut.
Independent draft creation rejects this point before opening the source
Session, even when the caller knows both coordinates.

An exact started Tool caller can request a bounded, read-only durable Fact prefix. The owner revalidates its live claim and effect across the watermark read. The prefix remains clamped to that captured horizon; it grants neither Store access nor Step preparation while effects are active.

Tool caller authority shares the producing Step's optional
[Tool selection](../session-protocol/README.md#step-tool-selection) along
with its model selection. A Program dispatcher may narrow that set further;
later Steps cannot widen an already issued caller's authority.

An optional execution observer admits a capture interval before effects. Errors,
cancellation and admission deadlines prevent effect entry. The trusted review
owner can record a changed Turn in an existing Session after comparison.

`open_model_attempt` opens the exact claim's Session stream synchronously before
dispatch. The Kernel owns its clock. Dropping the lease allows that Session to
open its next stream. One executor owns the mutable elapsed clock. Publication
moves the immutable prefix into the snapshot shared by all observers, including
when an observer holds an older revision.
`observe_models` is a separate coalescing stream. A revision belongs to
one effect within one Turn in one Session. Opening a publisher records the
accepted Fact head as `after_seq`. A conversation attempt follows every
previous conversation settlement and precedes its own. The receiving
connection gets this value on the first page of each attempt, including
on late subscription. Later pages and revisions inherit it. A received
conversation settlement beyond that head supersedes the prefix, even if the
two streams arrive out of order. Neither value advances a durable cursor. Each delivered snapshot retains observation byte credits;
slow readers receive the latest complete prefix. Snapshot pages carry incremental
typed UTF-8 JSON `ModelLiveRecord` entries directly inside `ModelLivePage` (no
binary attachment), are at most 256 KiB including identity and framing, and anchor
each delta revision to the previous prefix's exact `event_count()`.
The connection retains one attempt identity (Session, Turn, effect and purpose)
across revisions. A zero-event commit clears the decoder's active prefix.
The encoder can still identify the number of original events sent for that
committed attempt, without retaining its content. The settlement receipt
names the same original event sequence, including its terminal event.
On a change of identity the first page starts at offset zero.
Revisions increase strictly for consecutive snapshots of the same effect in
a Session, even if a peer changes the Turn or purpose. A terminal status is
final for the attempt. An empty terminal page resets the prefix at offset zero.
The decoder reserves from the observer's pool before accumulating the first
page. It keeps the last delivered observation as its cursor and holds its
credits through the next decode. Dropping the decoder releases its own
references and any partial reservation. A revision
may span multiple pages for one [oversized record](../session-protocol/README.md).
It becomes observable only after the final complete event. A committed status includes the exact
settlement Fact sequence only after the Kernel verifies its durable identity.
Publication returns a sealed, process-local `PublishedFacts` receipt containing
the exact claim and the accepted shared Fact batch. It proves acceptance, not
durability. `PublishedFacts::claim` exposes the immutable issuing claim for
settlement validation. `ModelAttemptLease::committed` first matches it to the
lease, then synchronously validates the receipt's current claim, the exact
effect/purpose and resident durable watermark,
without rereading Store bodies. A flush-required result carries no receipt;
dropping an unsettled lease publishes abandoned, never committed.

Consumers admit a live prefix only after observing its exact durable
`ModelStarted`. Ordered Facts advance that admission through settlement and the
next attempt; unrelated or stale snapshots cannot reset the delivered event
cursor. This bounds deduplication to one attempt even when the two observation
streams arrive in different orders. A missed live prefix is filled from the
settlement, without replaying already delivered events.

Finite Session resource reads carry the current caller's optional execution lease
through generation selection to the reader. This lease is not recovered from a
prior Turn or from durable coordinates. Remote reads require it; Local-only
embeddings can omit it. Contribution capture instead carries the exact live claim's
lease, so it cannot silently select a new provider during a Step.

Continuation leases retain the execution lease supplied by the explicit arm
operation. New rounds recheck that same delegation and provider; settlement-only
leases need no live target. A pending continuation input receives the retained
execution lease only after durable acceptance. Neither restart nor a later caller
reconstructs or replaces an armed controller's target authority.

The issuer binds a reservation to its exact live lease and message source
before publication. For a resumed command, confirming the durable reservation
updates revision, guarded source and scheduling demand together. The private
first message installs its source before submission can expose the message.
Its scheduling demand clears only on acceptance. Neither operation can rearm
a revoked lease.

A new queue successor carries the editing caller's execution lease. Withdrawal
and exact receipt lookup need no target connection; a committed retry never
rebinds the successor. Invalid edits do not publish authority. Acceptance reserves
pending-lease capacity before commit and retains operation admission until its
acknowledgement, including when the reply waiter is dropped.

Submission and message-claim requests carry an optional process-local
`ExecutionLease`, separate from their durable Header and prepared composition.
Native-only embeddings may omit a Local lease. SSH requests require one whose
location matches the Header. The Kernel preserves the exact lease through pending
input and the resulting Turn claim; Agent caller authority inherits it. Neither
Store recovery nor coordinates can manufacture a missing lease. Each new effect
rechecks its live delegation. Lease equality means the same in-process owner,
never equal serialized coordinates. Admission preserves Capacity as pre-effect
contention and ExecutionOutcomeUnknown as a non-replayable failure; neither is
reported as missing execution authority.

`ExecutionObserver` is an optional, explicitly composed effect-interval observer.
It receives the exact claim execution lease separately from durable coordinates.
At binding the Kernel can identify the initial single-message activation from
the same live cut. This proof concerns only baseline coverage. It does not
authorize execution or substitute for the original input when building context.
The observer may use that revocable lease for bounded source capture; it cannot
substitute a new provider or gain claim mutation authority. It synchronously admits an interval bound to the exact claim before Executor
enters any effect owner, then spawns `begin` under the initial 30-second
deadline concurrently with Job preparation, model/image calls and no-tool Turn
finalization. After the first durable Tool start or rejection, the claim driver
awaits `begin` and offers its interval one `first_tool` notification before
dispatch. A recovered outstanding Tool also awaits `begin` and supplies this
notification before settlement; if a claim finishes with no Tool work while
`begin` is still running, Executor cancels and awaits `begin` before `end`. The callback
has a cancellation token and a 30-second deadline; it has no authority to admit
or fail a Tool. A claim with only model work never sends the notification.
`end` receives both the baseline completion result and the separate
controlled-work status after the claim driver and retained Tools settle. Initial
history inspection, admission and begin share one 30-second deadline. Admission
failure prevents effects; incomplete history or baseline evidence remains partial.
Settlement wait and end share a separate 30-second deadline after drive completion.
Final observation runs outside the execution lane. The Executor reserves one of
256 observation slots before taking a lane and retains it through end completion;
capacity backpressures new claims without accumulating waiting observation tasks.
A timeout cancels its
stage token; Executor retirement also cancels stage waits without upgrading
Running work to Settled. Providers retain dispatched resources until actual completion.
Observer futures must yield cooperatively and never perform blocking I/O while
polled; deadlines cannot preempt blocking safe-Rust plugin code.
Observation never changes durable Turn outcome or gives an observer claim mutation
authority. An uncompleted baseline or unconfirmed cleanup is explicitly partial.
The contract owns ordering only; Git, summaries, storage and UI belong to callers.

`SessionProjections::resident_activity` is an instantaneous, read-only lexical
page of at most 64 resident identities and their nonterminal-work flags. It does
not read Store, resolve generations, pin sessions or acquire execution authority.
`has_more` explicitly reports an incomplete roster. A durable open Turn without
a current resident is not evidence of running work.
For an already selected set of identities, `running_sessions` returns exactly
the members with resident nonterminal work in one observation, including
identities beyond the first roster page. Callers own visibility selection.
The Host stop summary uses `running_count` to count all resident Sessions
with open Turns in one read, without copying identities or reading history.

`TurnService::controlled_work` reads process-local Executor settlement evidence
for an exact Session/Turn. `Running` includes the claim drive and retained Tool
cleanup; `Settled` requires successful finalization and settlement of every
tracked Tool. `Unsettled` records loss of that proof (deadline, cancellation of
cleanup, or provider loss). None means no retained observation, including cold
history; neither None nor a durable terminal implies settlement. Observations
carry no execution authority. Kernel authenticates publication against the
current claim and retains at most 1024 observations, evicting only non-running
entries. Existing observers retain their exact generation across eviction or
replacement. Consumers impose their own wait deadline and must not interpret
an unknown or unsettled result as safe completion of controlled work.

`SessionProjections::resident_composition` only peeks at the current resident
generation. It does not read a cold Store, await a load or invoke composition
resolution. `NotResident` and `Loading` are explicit observations. This operation
is distinct from derived domain snapshot capture, which may resolve a cold pin.

`TurnJobs::watch_output` binds a foreground Tool effect in its current
Turn to the original job and output notifications. It waits on the
claim's roster when the Tool start precedes process publication.
The caller uses that claim generation and job ID for subsequent peeks.
Retirement or a promoted process cannot be rebound under that request.

`TurnJobs::peek_job` samples process-local output through the original executor's
weak Jobs source. It borrows the request and cancellation token, samples
synchronously and returns only the preview. The Session owner binds a finite
reply to the original request. Streams reuse their request without copying its
identifiers per sample. Kernel revalidates the live source after sampling. Each stream is at most 32 KiB; their combined raw budget is
40 KiB so base64 plus bounded identity metadata fits a 60 KiB page and a 64 KiB
Session API reply, including its target envelope.
The Kernel admits the producer's raw byte vectors with their stream offsets.
Local readers use those bytes directly. Only the JSON boundary uses padded
canonical base64. The Session API client checks the returned binding, lengths,
offsets and omission flags before presentation. The field bounds imply the
encoded ceiling. The largest admissible page is exercised with both typed
SpillLocator references and maximum-length identities.
Missing retained output is `None`, never scope reacquisition or execution.

The Kernel supplies a Session background owner to started model Tools
and nested Tools of a started coordinator. The background
owner routes a settlement to the Session and immutable Header that started it.

Current-Turn Jobs observation is process-local. The Executor publishes a weak
read-only source under its authenticated claim, retaining the strong source only
for that claim. The source contains the exact originally acquired Jobs authority;
it exposes bounded reads. Cursor and preview reads bind Session/Header/Turn, check the
live claim both before and after sampling, and never acquire a Jobs scope.
Finalization's authority revocation, claim release and executor withdrawal make
the source unavailable. No durable replay or historical Jobs lookup is provided.
Pages follow the shared [current-Turn Jobs contract](../../rsi/session-protocol/README.md).
Cancellation is checked before and after sampling.

For a Session activity query, the Jobs port samples the resident claim once.
It returns only the IDs and labels of running or stopping Jobs. A Session with
no live Jobs source contributes no items. This query performs no Store read,
opens no scope and does not report a Job or retain a page.

`SessionContinuations` is a separate Local service for trusted Host controllers.
Local lookup is not a sandbox against linked plugin code; the application-owned
contribution allowlist and its trusted implementations determine dependencies.
A bounded live
lease binds one Session Header, exact composition generation, domain and owner
identity. One retained owner per `(Session, domain)` is allowed, with 64 owners
per domain and 128 total; owners sharing a Session must share its exact generation.
Dropping the final lease or revoking it disarms further allocation and
message admission. Internal settlement may finish with the retained revoked
lease; it cannot reserve or admit input. Each submitted input binds a canonical
internal reservation receipt or the exact frozen first-publication baseline,
plus the current domain revision. Ordinary command and message routes cannot
claim this provenance. The ready scheduler and claim admission both check the
lease and reservation. On restart, a pending input without recoverable
reservation evidence is discarded.
Pending-only discard never falls through to cancellation of a claimed Turn.
An explicit pause/cancel after restart may retain an already revoked settlement
lease. It never grants scheduling authority. Draft arm freezes an uncharged
baseline. Initial reserve evaluates the domain's pure command on a private
candidate and publishes its first allocation only with the accepted input;
Kernel does not interpret that domain's opaque JSON. Dispatch consumes the same
exclusive idle admission and advances the lease at the domain commit without
an inbox record. Settlement spends no new round. Durable reserve binds the complete
input in canonical continuation command provenance and commits its acceptance in
the same idle transaction. Busy is a retryable deferral that preserves authority
and budget; the idle wait is advisory and final admission rechecks activity.

`SessionCommands` is an independent Local service published by the same Kernel.
An application preparing a durable edit can publish its pinned fresh baseline
through this service. It commits any held inputs with their existing delivery
semantics. It starts no Turn. Repeating preparation for the same Header and
initial commit digest returns the current durable control watermark. The digest
covers the generation, domain states and staged command inputs.
Listing and execution consume Kernel-issued resume authority, retaining the
resident or validated cold generation. Query reads the canonical request receipt
without executing a callback. Execution joins an identical in-flight request,
checks a committed receipt before callback dispatch, captures the exact control
revision and complete typed states, then runs the callback outside framework
locks. Preparation and callback execution share a 30-second deadline, with at
most 64 concurrent distinct requests per Kernel. A changed invocation using the same request ID is
a conflict; callbacks are never automatically retried after revision conflicts.
After validation, the Kernel reconciles the atomic publication of domain
changes and any command inputs even if the caller disconnects. Injected inputs
wait for a model step. Steering inputs can wake the idle Session or join its
active Turn. The command callback itself performs no external work.

`SessionProjections` independently captures disposable extension views. It selects
the resident composition pin or a current cold read generation, waits for an
already admitted resident load, and rechecks concurrent publication. It never
hydrates a Session or issues execution authority. Cold projection does not require
unrelated domain codecs; a unit's semantic decode failure affects that unit only.
The Store supplies a simultaneous Fact/control cut and complete current domain
states. At most 16 captures run per Kernel, with a 30-second deadline covering
admission, generation selection, Store capture and projection. Shutdown cancels
captures; dropping a read drops its callback and resource leases.

`SubmitMessage.delivery` is immutable ingress intent: fixed next Turn, fixed
next Step, or Human steering. The Kernel resolves steering atomically while
holding Session submission admission. A receipt means durable acceptance; it
does not claim that an active model request has already consumed the message.

Process-local application and executor contracts for Agent execution. Product
callers admit durable mailbox messages, read their indexed pending/claimed/
discarded state, observe independent Agent-control and Fact streams, cancel an
unclaimed message or claimed Turn, and submit direct Image turns. Mailbox claim
creates the Language Turn and first Step atomically; callers never speculate a
Turn identity at message acceptance. Fresh submissions consume a
prepared session carrying the exact Agent-composition generation selected by a
process-local draft. Resume first obtains a move-only prepared token from the
same Turn service; that token carries the authoritative Header and its exact
resident or current-cold generation pin, never a caller preset override.
Applications acquire it before durable Workspace registration, and submission
consumes it. A token dropped after later application validation fails releases
its pin without loading resident state. Agent wait durations are exact
millisecond inputs within `1ms..=1h`; sub-millisecond direct API values are
rejected instead of being rounded into a zero durable deadline.
Mailbox submission carries no caller-declared tree root. The Kernel derives the
root from the prepared Header and persists only that authoritative lineage.
Executors register and claim work, obtain the claim's immutable composition
pin, publish ordered Facts, and wait for explicit durable watermarks before
external I/O. Delayed Tool work must retain that exact pin rather than consult
a process-global mutable catalog. Every executor implementation must explicitly
provide fork replay, next-Step admission, workspace refresh, Step closure, and
activation settlement behavior; these durable lifecycle hooks never default to
silent no-ops. Dropping an observation is detach.

Fork replay supplies a bounded immutable Header chain: `All` includes ancestor
selections, while `Last(n)` and `None` stop the chain. Page reads select one Header
from that authorized chain and preserve its original parent Fact coordinates.

Source mutation requests carry the Tool execution cancellation token separately
from model JSON. Final source admission and retained commit ownership follow the
[Kernel contract](../kernel/README.md). `settlement_health` reads bounded runtime
settlement diagnostics without Store I/O.

`commit_domains` accepts exact-generation typed proposals and optional Fact
bodies without a caller-selected source or charging category. Kernel assigns
the claimed Turn, validates the mixed candidate and retains commit ownership.
It returns the canonical receipt together with the exact ordered Facts in
that receipt's span. An exact retry returns the original sequence numbers
and timestamps. A domain-only request returns an empty Fact list. Read-only
receipt queries after a lost acknowledgement remain independent of Fact reads. Opaque state/history reads do not require execution
codecs. An indeterminate commit whose receipt also cannot be read closes Session
execution until durable recovery establishes its state.

`finish_turn` owns the durable ending transaction for direct and mailbox Turns,
including any open-Step closure and tree settlement.
The receipt carries all committed ending Facts in sequence, either the
terminal alone or the Step ending followed by the terminal. The executor
supplies the resolved outcome and waits for this atomic receipt. Ordinary
`close_current_step` remains charged business publication.

Trusted applications may establish an unseeded plugin child against an already
authorized, durable parent Header. Creation freezes the parent's protection,
sandbox, approval and delegation policy. It allocates the child in the same
tree without waking the parent. The application supplies its first prompt
through normal mailbox admission after plugin setup.

The [Agent Tools](../tools/README.md) share this seam with mailbox admission
and reconnectable observation. A child may start fresh or inherit a sealed
Step prefix. The path-ordered roster reports the live descendant count from
its own tree snapshot and the current shared delegation limit. A roster read
grants no authority or capacity reservation. Sending to another member of
the same tree resolves steering or waking atomically under the recipient's
submission admission. Interrupt requires an exact live strict ancestor and
addresses only the selected target's current Turn.

An Agent wait subscribes to its own inbox before reading pending next-Step
identities. It returns on a previously unreported identity or timeout.
Input is neither claimed nor consumed. The Kernel keeps the latest reported
set only for the live root Tool call, including all its program subcalls.
A durable park releases execution capacity while the caller awaits input.
Cancellation closes that wait without reacquiring execution capacity and
permits only settlement of admitted effects and the terminal outcome.
An unforgeable `AgentCallerAuthority` is derived from a live
claim for internal domain and supervision operations. Trusted Tools receive
`tool_caller` authority bound to the effect ID and ToolIntent Fact sequence
within that claim. Settlement domain reads use that same pair from the
caller or the executor's published intent. A caller shares the authenticated
source model and Tool selection. Child creation requires that binding. The generic
typed extension slot carries this private authority, so model arguments cannot
invent tree authority. The legacy direct
Language-turn method remains a lower-level test and recovery seam; the standard
Session product enters Language work through mailbox claim. A next-Step
completion still pending when its parent's activation Turn ends is durably
promoted to a waking next Turn rather than being stranded. Ordinary
fixed-horizon next-Step messages remain held. Dual-stream
Session observation returns durable records after exact independent cursors, while the
older Turn observation seam retains live-first delivery for an already-known
direct Turn.
Each message receipt also carries the durable Fact tail observed with that
receipt. Together with the acceptance control cursor, it is a reconnectable
starting point that lets a caller subscribe for the later claim without
replaying old Facts or polling message status. A claimed receipt proves its
model-visible input Fact is at or before that observed tail.

Message receipts/states, observation cursors and cancellation values have closed
Serde representations for domain adapters. Decoders still validate cross-field
receipt and stream invariants at their owning boundary; these values do not
change the durable Session or Store format.

One issuance shares its private Kernel seal, executor, Session, Turn,
acceptance coordinates, live horizon and resident Header with its clones.
A second issuance has a distinct identity even when every coordinate
matches. Step workspace and execution changes stay local to the claim
being updated. Live operations require the current issuance and exact
resident Header. Sharing its Header or opaque identity alone cannot
execute work or confer a lease. The typed Header is validated at
construction or durable decoding and issuance does not serialize it again.
Post-terminal checkpoint maintenance checks the issuer seal on the
retained claim after terminal commit has retired the live owner.

Nonterminal Facts are live-first and carry the durable watermark that existed
at publication. The sole terminal Fact and `outcome` become visible only after
the terminal Fact's complete prefix is durable. A permanent flush failure ends
an attached observation with `TurnError::Flush`; observation cannot wait
forever for a terminal that the Store can no longer commit.
Publication, claim pages, and Store append suffixes share immutable
`Arc<SessionFact>` allocations. Observations use concrete `ObservedFact` and
`ObservedControl` handles, exposing borrowed records without an escaping bare
Arc. Clones share both payload and retained-byte reservation; only the last
clone releases that item's reservation, even after its stream has been dropped.
A reader that must withhold a terminal diagnostic relinquishes its original
handle before admitting the replacement. Other readers' clones keep the
original charged until they too release it.
An adapter's `ObservationRetention` pool admits each complete page atomically
and returns `Capacity` immediately when it cannot retain the page. More than
the protocol's 512 records is `Invalid`, because releasing capacity cannot make
that page valid. Failed admission advances no delivered cursor. Consumers reconnect from their last
actually delivered cursor after releasing earlier items. Encoded canonical
payload bytes are charged conservatively per observation; this is independent
of Store-read materialization and does not claim a total heap or RSS limit.
The standard pool is 64 MiB and can only be tightened while admitting one
maximum Fact. Transport decoding and renderer queues preserve these handles.
Publication consumes owned Fact bodies. `Published` returns shared Facts only
after live commit; `FlushRequired` returns the canonical unpublished bodies for
an explicit durability flush and retry. Terminal canonicalization may therefore
be visible to that retry even though nothing entered the live interval.
`TurnError::Flush` is reserved for a
real durable flush or shutdown failure, never ordinary pending-capacity
backpressure or Store reads. A Store failure outside a requested durability
barrier is reported separately as `TurnError::Store`.

The executor-facing seam carries optional opaque Context checkpoints.
Maintenance selects an eligible durable tail only for an issued, terminal
claim without a speculative suffix or a newer active claim. A later turn
that is still queued can be folded. Selection reads no Fact bodies. The
returned target borrows the issuing service and Session ID. Only that service
can use it for unfiltered pages, and only while the tail remains unchanged.
This lets Context reuse an exact execution prefix or include queued turns
during canonical replay. Each claim carries its own acceptance
sequence; restore accepts only a checkpoint ending before that sequence, so a
maintenance cache that already folded the claimed or later turns falls back to
claim-filtered canonical replay.
They are installed only behind the Kernel's terminal/durable-tail checks; cache
misses and rejected writes are explicitly non-fatal. Restore checks the cursor
in the opaque checkpoint against the position admitted by the Store.

The Kernel-owned finalization registry accepts an exact-generation
`RegistrationContext` and installs undo before publication. Loading registrations
join setup rollback; Active registrations own dynamic effects. At most 64 hooks
may be registered. The Kernel factory binds the registry to its Runtime; a
standalone Kernel binds on its first successful registration. This identity
persists until Kernel shutdown and never combines different Runtimes.

The registry reuses an immutable membership/order snapshot while both are
unchanged. Child declaration positions determine precedence; rebuilding at the
same position preserves precedence, and reorder changes no Fiber generation.
Retirement removes a hook from new snapshots; an already captured invocation
keeps its complete snapshot. Hooks run without registry or lifecycle locks.
The registry starts that complete snapshot concurrently. A hook
receives the exact turn identities and its opaque Jobs scope authority. Each
hook returns an optional completion blocker; panics and errors are isolated,
and the registry selects the first cleanup error or blocker by declaration
order only after every hook settles. The executor applies one deadline to the
complete snapshot. Timeout outranks cleanup error, which outranks a completion
blocker, which outranks the original outcome. Cleanup failure replaces every
non-success outcome; a blocker replaces only `Completed` or `PartialFailed`.
Blocker messages use the durable diagnostic byte and NUL/DEL safety contract.
Finalizer-owned reaping must outlive a dropped executor wait.

`park_human_wait` consumes an explicit generic Tool lane-parking authority and
returns one single-use `HumanWait`. The Kernel owns the complete park/resume
sequence, including its tree permit, the caller's opaque executor permit, and
their lifetime. Dropping a resume waiter does not cancel the admitted cleanup
operation. No executor implementation or semaphore crosses this interface.
A human wait is owned by a Kernel task from admission through cleanup. Dropping
its handle only closes a channel and is safe outside a Tokio runtime. Claim
release, executor withdrawal, and Kernel shutdown also request cleanup. The
retained mutation lease authorizes only completion of the admitted wait after
live claim authority is withdrawn; shutdown drains that completion before its
final flush. A terminal Turn cannot start a human wait.

`ready_health` reports cumulative ready-scheduler failures and the latest bounded
diagnostic without Store I/O. The diagnostic remains available after recovery;
transient enumeration and per-root failures retry without withdrawing executors.
`activity_observer_health` reports cumulative post-commit `SessionActivityEvent`
listener panics and hostile panic-payload destructor panics without Store I/O.
The Turn-start hint identifies commits that include a Session's first Fact.
It carries no Session identity or grant. A directory consumer can refresh its
own authorized rows when a blank becomes a conversation.

`SessionProjections::watch_projection_changes` subscribes to coalesced Session
commit hints before capture, including an unpublished identity. Hints contain no
Facts, domain values or execution authority. They share the Kernel observer
count bound, terminate on shutdown, and release their registry entry on final
drop. Consumers requery a complete snapshot and compare both durable cursors;
duplicate hints never establish progress by themselves. A positioned refresh
may supply its observed Fact and control positions to `projection_snapshot`
as a lower bound. The returned snapshot always describes the complete cut
actually read. Initial reads, explicit requests and unpositioned wakes
request a fresh lower bound by passing `None`.

The edited-domain watch also invalidates its selection when a generation
removes the named domain. A hint requires a fresh authorized read, including
after an uncertain write. A different domain's changes do not wake this watch.

SessionProjections may expose an optional process-local durable activity revision
without Store I/O, observer slots or generation retention. It changes after each
Kernel commit. A provider can name the Sessions responsible for a contiguous
suffix of published revisions. Each entry names the only Session changed from
its exclusive start through the next start, or through the current revision.
Consumers capture the revision before reading durable metadata. A reader whose
previous revision is covered can reuse cuts outside the changed set. A gap
expires all cuts. An unavailable or exhausted revision disables caching.
Neither revisions nor Session identities convey authorization.

Fresh continuation creation is uncharged. `reserve_initial` evaluates the pinned
pure reserve command against a private baseline and atomically publishes its
Header, allocated state and exact message. An ordinary draft publication never
publishes a speculative automatic allocation. Command retries reconcile through `execute` or read-only `query`; accepted input
is observed through `message_status`. No separate input-submission phase exists.
Current lease revisions never move backwards.
Eligible owners alternate by their last accepted control position; Busy leaves
the demand pending without consuming an allocation. Idle waits subscribe to
current descendants and tree membership before rechecking state.

`ProgramToolCalls` is an executor-injected Local extension for one live coordinator
Tool. Its dispatcher shares one immutable slice of Callable definitions from
the claim's pin with the program runtime. Each lookup returns the same slice.
The program may inspect the catalog before admitting a Job.
`ToolStartAuthorities` also supplies the resident Session's transient `ProgramScope`
to the started coordinator. The scope transfers one opaque, validated
[bindings object](../program/README.md#execution) between successful calls
under the same confinement and workspace. It cannot authorize work.
The executor assigns call ordinals and identities, bounds outstanding
requests to 10 and owns settlement even if a request waiter disappears.
The coordinator receives the same shared result as the accepted nested
Tool Fact. A refused request gets a local error reply. The scope grants
neither Agent control nor detached authority and never enters portable Tool input.

Tool policy reads the open Step at a fresh durable horizon for each call. A
model-origin call names its completed model request and may observe parallel-safe
siblings from that request still running. A foreground program call names its
started coordinator, which must be the sole active effect. Ordinary contribution
capture requires the Turn to have no active effects. Nested
PostTool callbacks run in settled source order after coordinator settlement, so
no context input or callback domain write enters during the active coordinator.

Continuation commands retain their lease after Session busy, precommit capacity
rejection, or command revision conflict, including settlement commands. Callers
may retry these typed contention outcomes with fresh state and bounded pacing.
Other failures revoke the lease; Store and unknown commit outcomes do not authorize
replay.

Initial Turn input classification follows the exact acceptance message identities
through paged claim Facts until those inputs enter or the first model intent
begins. Later steering cannot change this classification. Root-only callers enforce
lineage separately; automatic-work adapters select allowed continuation domains.

## Queue mutation

An idle Session can lend its driver to a trusted application callback. The
reservation lasts until its owner drops it. Incoming mailbox messages stay
pending and can be withdrawn normally. A Session stop signals the callback;
the driver becomes available when the callback settles. Waiting for idle
includes the callback and any waking input left at release.

`mutate_queue` changes one message only while it remains Pending. The
request names a stable QueueSlotId and uses `expected_message_id` as its sole
compare-and-set predecessor. Replace supplies complete bounded content and a new
MessageId, retaining delivery, options and Header. Convert supplies a new
MessageId and the exact displayed TurnId; it requires default options and binds
Steer to that Turn without an idle fallback. Withdraw discards only the pending
message. A claim that wins admission makes these operations reject; withdrawal
never becomes Turn cancellation. Replacement and conversion require Human
provenance. Withdrawal also accepts command context, Agent messages, completion
notices and continuations: removing pending input does not impersonate its
producer.

`CancelTarget::Message` retains its stronger request-cancellation contract for
ACP and message-driving clients. pending input is discarded and claimed
input can cancel its Turn. A superseded MessageId is terminal and never redirects
cancellation to its successor. GUI/TUI Stop remains exact-Turn cancellation.

Every mutation carries a caller-frozen operation identity. The Kernel accepts
the [frozen edit](../session-protocol/README.md) and uses its fingerprint for
both retry comparison and the committed receipt. `queue_mutation_status`
returns its compact durable receipt after restart. Same identity and fingerprint
returns the original receipt; a different fingerprint conflicts. Unknown outcomes
require query or an identical resend, never a new operation identity. Validation,
authorization and capacity failures before admission have no receipt. Once
admitted, both success and domain rejection commit a receipt atomically with any
mailbox change. The [Store contract](../store-protocol/README.md) owns receipt
retention and canonical index validation.

`resume_queue` admits a frozen operation identity and the displayed durable
control sequence under the same Session gate. The prior receipt wins before
checking the current cursor. A current request commits a single resume
receipt that also clears suspension. A stale request commits rejection.
Scheduling is signaled only after a successful durable change. An identical
retry therefore cannot override a later Stop, including after restart.

A converted message whose bound Turn ends before claim follows normal terminal
or recovery promotion to NextTurn, retaining its original queue ordering. The
mutation does not change the immutable intent of its predecessor. Replace is not
fresh submission: it does not supersede automatic continuations again. Withdraw
and Convert remove their actual blockers and notify existing waiters to reevaluate;
neither revives superseded work nor promises immediate execution. Ordinary
non-Continuation NextTurn acceptance keeps its existing automatic-work priority.

Successful and rejected admitted operations retain compact durable receipts until
Session deletion. There is no lifetime operation quota: a long-lived Session must
remain editable. Identical retries recover the original result; clients stop on a
known rejection instead of issuing new identities for the same stale intent.
Receipt lookup is indexed and does not load all earlier operations. Admission,
individual payloads and append batches remain bounded.

An already-promoted Steer remains a waking NextTurn input when replaced. The new
acceptance retains Steer intent without rebinding to a later Turn; the old
acceptance retains its original Turn binding for audit. Queue mutation shares
the per-Session submission admission gate with both NextTurn and NextStep claims.

A finalizer may return `OutcomeUnknown` when admitted effects cannot be confirmed.
All hooks still settle; uncertainty takes precedence over other hook failures
and completion blockers. Executor proposes an interrupted Turn; the Kernel's
[terminal policy](../docs/subsystems/turns-and-agent-trees.md) still classifies
a durably cancelled Turn as `Cancelled`. This category carries no provider diagnostic.

A directory observer may subscribe before reading a baseline. Kernel publication and confirmed Session retirement coalesce into a signal carrying no Session data. Subscription ends when the Kernel retires.

A selected domain read returns its state and the durable control sequence from the same read. A controller proposing work from that state uses this sequence as its command precondition.

A first claim carries its Session's optional Workspace registration identity.
The Session owner admits additional canonical directories through that claim's
execution lease. They remain scoped to the Turn, including subsequent Steps.

An execution interval can observe admitted Tool intents after durable start
and before execution. A changed interval submits one validated Workspace
Review proposal through the owner. A review never controls Turn outcome.

## Child model selection

An explicit model replaces the role choice. Without an override, use the
resolved role, then the fixed default, then the actual producing model and
effort. Selecting a fixed route clears inherited effort. This order holds
even with explicit selection disabled. Existing spawn receipts are stable.

| Selection | Parent option | Fixed default | Explicit routes |
|---|---|---|---|
| Off | Any | Any | None |
| On | Omitted | Any | Exact nonempty manual list |
| On | False | None | Manual plus parent |
| On | True | None | Manual plus parent |
| On | False | Set | Manual plus default |
| On | True | Set | Manual plus default and parent |
| Protected Session | Any | Any | Intersect the applicable row with its primary deployment |

The manual list holds up to 64 distinct routes. Overlap with an automatically
included route yields one entry. Disabling selection retains saved choices.
The protection boundary also applies to role and implicit routes.

If Auto is disabled, executable resume of a cold Auto Session fails with
`AUTO_PRESET_UNAVAILABLE`. Configuration preparation remains available for
the owner to select another mode. A configuration pin alone cannot load an
executable Session. Turn admission checks the live selection again.
