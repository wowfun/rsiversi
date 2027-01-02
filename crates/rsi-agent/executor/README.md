# rsi-agent-executor

An embedding Host can defer the first Turn claim until its initial service
configuration is ready. The executor still publishes its dependencies during
activation. Shutdown or loss of the startup signal before readiness releases
the executor lease without claiming a Turn. A standalone executor starts
immediately. Subsequent claims do not consult the startup signal.

Recovery scans ignore [imported exchanges](../session-protocol/README.md).
Context projects their visible text. These Facts cannot supply a Turn's
policy, pending effect or conclusion.

A trusted plugin's regional summary uses the running executor's original Turn
claim and selected builder. An independent summary does not replace the chat's
live assistant stream or consume its pending tool results. Recovery continues
to classify the foreground attempt from its own lifecycle. Cancelling the caller
cancels the summary. Before committing a concluding tool result or releasing
the Turn, the driver cancels and joins any unfinished region so it can record
the provider result under the claim.

For an application-supplied checkpoint, the executor checks the observed
conversation and commits the supplied content under the open Turn's claim.
This operation requires no model configuration and starts no provider call.

At each new Conversation request series, the executor asks Kernel for a prepared
generation update. It reconstructs Context from framework history with the new
builder before committing selection. An unchanged source adds no history or Domain
read. Candidate reconstruction failure preserves the old Context and pin. Retries
and every Tool call from one model response retain the same captured generation.
After the response batch and stopping callbacks settle, the executor releases its
request catalog before capturing the next one. A source can therefore drain old
views to replace plugins without waiting on the request that is acquiring its
replacement.

Generation refresh preserves cancellation and shutdown outcomes. Store availability
and capacity failures interrupt the Turn; invalid durable state remains fatal.
Only candidate content or Context reconstruction errors reject the candidate while
continuing with the previous pin.

After intersecting the BeforeStep filters, Executor runs the
[Tool instruction contributors](../composition-protocol/README.md#staged-beforestep-contributions)
under the same deadline and instruction limits. They see the same selection
as native prompt assembly, which precedes final input preparation. It includes Header/persona once,
merges native and opted-in external `NamedPromptSection` entries, records
`StepPrompt::Assembled` together with per-contributor SHA-256 `attributed_digests`
(at most 64 entries), and contributes runtime context to the same complete
batch used to compute positional input references. The atomic publication retains
the existing domain/rejection receipt contract. An earlier rejection skips assembly.
Standalone assembly uses the [same literal selection](../composition-protocol/README.md#native-prompt-preparation)
and records the same attribution as the native path.
Legacy application captures without `merge_into_prompt_assembler` retain
`AppendToHeader` and their original callback ordering. The request owns the
[Tool ordering rule](../composition-protocol/README.md#native-prompt-preparation).
Validate the permutation once before publication and use its inverse
to order visible model declarations. Canonical ordering compares the ASCII
declaration names directly. Without prompt assembly, retain registration
order. Presentation never changes the pinned generation or execution authority.
`turn-stopping` runs under the bounded stage
deadline before `TurnCompleted`, claiming any newly steered messages into the same
Turn and reconciling lost IPC replies via read-only outcome lookup without replay.

BeforeStep contributors edit captured input in registration order. The retained
application prepares their result together with newly contributed context.
Without an application preparer, Executor preserves the preset order and
appends the contributed claims to a nonempty list. A rejection ends input
editing and blocks the Turn. An initially empty entered list completes without
a provider request. Empty bodies inside a nonempty list still enter.
The final `StepInputsPrepared`, instructions, context claims and staged domain
updates publish together before the Conversation model intent. Retries reuse
this decision. An observer that loses confirmation reconciles against the
commit. A lost preparation response fails the request without replaying the callback.

Before a BeforeStep callback runs, Kernel claims pending context from settled
tools under the open Step. Its captured Fact history includes those claims with
their original message order and attribution. Both pre-Step callback kinds
borrow the fold's unprepared Facts at that horizon. A model retry shares
the already committed inputs. A process interruption leaves the ToolResult
and any consumption Facts available to the next claim.

Conversation preparation captures an explicitly published `RequestToolSource`
once per provider retry series. Its immutable catalog is used for the model
request and every resulting tool call. Unavailable tools-only application sources leave the preset tools available and
record the reason on `StepPrepared`. A participating input source completes
startup before the stage timer starts. Cancellation interrupts this wait. A
failed readiness or capture ends the Turn before provider dispatch.
The captured application's system guidance precedes preset contribution sections
in that same `StepPrepared` publication. Provider retries reuse it; the next
capture replaces it. No application guidance is retained from an unavailable
capture. The shared Step instruction capacity includes all producers.
BeforeStep callbacks share one request identity allocated before invocation.
A stage without such callbacks allocates an identity only if it commits a
domain proposal. [Session protocol](../session-protocol/README.md) defines
how a request identifies a staged effect.

Application capture shares the BeforeStep stage's deadline, including model
selection and subsequent callbacks. It has no shorter discovery-only timeout
that can discard a valid asynchronous prompt assembly.
Application calls use the Turn's approval requirement and ordinary Tool policy
contributors. Their policy/review reports `DangerFullAccess` because the trusted
application process runs with local operator authority, independently of native
process confinement. Application origin alone does not require approval; the
application's own pipeline may additionally ask or refuse before its body.
A registration requiring full access compares against the actual Turn mode,
independently of that process's execution evidence. Other modes require native
per-call approval before any Tool body starts; this combines with ordinary
policy requirements into one review and never grants a persistent permission.

The [Session policy](../permission/README.md) can deny an approval
requirement, match an exact remembered scope or request a human decision.
The [Host model policy](../turn-protocol/README.md) receives the first
admitted human input for asynchronous titling. A missing title is harmless.

Seal live model proposals with the [settlement owner](../session-protocol/README.md).
Classifiers borrow their unmodified input. Preparation consumes the selected
proposal and carries its exact admitted arguments through intent or rejection.
Superseding a response before preparation needs no argument decoding.

After steering has settled, an Auto response prepares every proposed Tool
before any sibling can start. The [response gate](../auto-review/README.md)
binds the verdict to that preparation. The scheduler consumes the prepared
calls and their scheduling decisions directly in response order. A batch
denial rejects every proposal in source order. Approval requirements, policy
denials and execution ceilings still apply. Cancellation or withdrawal before
a start revokes that decision.
A reviewed coordinator retains the native checks for its nested operations.

A policy denial or declined approval settles only that Tool call. Executor
stages its exact `ToolRejected` Fact without Tool intent, start or body, then
publishes rejections and executed results in source order for the batch.
Context supplies the rejected call's error reply to the next model request.
Recovery takes pending call IDs from a settled ToolCalls response. Intent,
rejection or supersession retires those IDs. No partial stream can leave an
executable call behind.
A completed middleware refusal may also supply ordered Tool messages. Executor
commits them with the rejected model call, including when the user declined
a shared approval. A lost application answer still leaves the user's refusal
conclusive. Program callers receive an error result for
the same durable rejection, so the coordinator can handle it. PostTool callbacks
receive each settled result with its published intent, or its rejection alone.
Model calls follow response order. Nested calls follow program admission order. A refusal never fabricates body
execution, enforcement stamps or a `ToolResult` Fact. User cancellation, shutdown,
invalid admission and unknown effect outcomes retain their separate stop paths.

Conversation requests select their explicit output cap from the immutable
Header's exact-model output budget table before Context build and Prepare.
Before request-scoped Tool capture, Executor resolves the actual model and effort
from the same captured contribution horizon or explicit Turn choice used for
provider dispatch. The source receives that selection directly. Capture and
preparation callbacks run once per retry series; provider retries retain both
the selected route and the captured registration view.
Builders must preserve that cap, including absence; compaction instead preserves
its admitted summary-plan cap. MaxTokens Conversation results authorize no Tools.
After checking the builder, the executor may fit the ordinary cap to the
available room under the [Language contract](../../rsi-ai/protocol/README.md)
before evidence capture. A MaxTokens response at a lowered cap with no Tool
start can enter one compaction and one final resubmission after the replacement
installs. Without a selectable span the original incomplete outcome stands.
An interrupted Tool call, configured limit or second truncation ends the Step.
Summary truncation fails with context.compaction_failed. Cold process recovery
interrupts unfinished work.

Every Conversation and compaction request preserves the selected reasoning
effort. Executor rejects a builder that changes it before evidence capture or
provider preparation. A matching durable Tool supersession closes the completed
source in claim scanning, permitting the next request from the entered input;
it never authorizes replay of that source's Tools. Kernel startup recovery still
interrupts unfinished Turns after process loss.

`observe_execution` defaults to false. Disabled observation creates no interval
payload or preparation token. When enabled, the exact injected
`ExecutionObserver` is a required dependency. Executor admits the observation
interval before Job preparation or other effects, launches interval begin
concurrently so model requests proceed without waiting on baseline capture, and
awaits baseline completion before the first Tool effect (cancelling an unneeded
in-flight baseline if the Turn finishes with no Tool activity). After releasing
its drive guard it transfers
interval end to a bounded owned task, so observation no longer retains an execution
lane. Admission failure
fails the claim before effects; baseline/end failure does not rewrite the Turn
outcome. The [observation contract](../turn-protocol/README.md) owns stage deadlines.
Executor retirement cancels observation waits within its existing shutdown
budget. It samples unfinished controlled work as Running, never Settled, and
offers the end hook a cancellation-aware final poll. Observation slots cover
preparation, drive and end; they are reserved before execution-lane admission.
Shutdown joins all observation tasks after claim lanes, alongside retained-Tool cleanup.
A bare acceptance or the Kernel's [initial single-message activation](../turn-protocol/README.md)
starts with a fresh baseline. For all other claims recovery classification
follows Fact page cursors to the claim's captured horizon;
a byte-limited short page does not imply a fresh claim. Cancellation, read failure
or a nonadvancing cursor conservatively classify the claim as recovered.

Each running Turn owns its Tool pins in the same registry entry as its
claim. The driver registers one batch of started Tools under a single
registry acquisition. It moves finished or retiring entries out before
confirming settlement or releasing the pin. The shared lifetime of the
Turn and its guards determines when the reporter closes. No tracker
lock or independent guard count is needed.

Parity builds observe actual Executor lock, permit and evidence operations
through the [shared observers](../../rsi-counters/README.md). Observation
does not affect the execution policy or durable evidence.

The Executor publishes a claim-bound controlled-work observation before effects.
Its main drive and each tracked Tool hold separate settlement guards. Returning
from the drive closes only its guard; background retained-result cleanup keeps
the observation Running. All guards must confirm settlement, and the existing
finalizer snapshot must succeed, before Settled is visible. Dropped cleanup,
finalizer failure and timeout yield Unsettled. This is process-local evidence,
independent of terminal durability and optional checkpoint maintenance; it does
not certify arbitrary work outside the registered effect owners.

After Prepare succeeds, capture pairs the same immutable LanguageRequest and
planning profile with the actual returned snapshot. Prepare rejection or
cancellation before an intent preserves the Step inputs and publishes no model
request evidence. Capture collects system input and the content manifest in one
pass and encodes the borrowed controls and Tool catalog. Capture enforces
the [per-request evidence capacity](../session-protocol/README.md) before
hashing any section, recording Unavailable when the package cannot fit.
Deduplication retains at most 64
entries across sessions. Sections of at most 64 KiB retain their exact text
to skip recomputing the digest on an exact match. A reference reuses the
same allocation. Larger sections retain only metadata, so capture hashes
them before acquiring the shared cache lock. One acquisition covers all
three sections. Eviction leaves unmatched sections inline. Later published
evidence repopulates their metadata. Claim replay uses its existing history
pages, avoiding a second history scan. A checkpoint may skip older
evidence metadata, in which case the next request retains those sections inline.
Capture derives digests from its owned text and builds a sorted manifest
from validated LanguageRequest values. The request-content count bound is
checked against the manifest limit at compile time.
Fact construction validates the package and Kernel validates exact references.
Only an explicit capacity refusal returns an unpublished batch. The Executor
flushes the preceding prefix and retries that batch unchanged once. Publication
errors propagate without replacing evidence or repeating Prepare.

The executor and manual compaction move normalized language events into the
[attempt builder](../session-protocol/README.md). Invalid stream transitions settle
as protocol failures. Only refusal at the evidence capacity boundary sets
`model_output.capacity`. Retry and cancellation use the accepted terminal.
One Language attempt owns its provider cancellation token through Start and
stream consumption. Turn cancellation and Host stop take priority over ready
provider input. Releasing the attempt cancels provider work and drops the
stream before durable settlement or retry backoff.

Live observers receive a complete accepted prefix on a non-delta, on reaching
32 KiB of pending delta text or when 50 ms have elapsed since the preceding
publication. The change in admitted bytes since that publication measures
pending text. One deadline covers the batch even when input stalls.
This coalesces notifications only. The settlement retains all accepted events
and their timing. The executor reads the finish reason and projects only
requested Tool calls from the settlement. Both compaction paths rely on the [context cursor](../context/README.md)
to validate and install the exact summary before confirming it.

Normal, parallel and retained Tool results share one settlement path. A recovered
accepted conclusion is latched for the remainder of that Turn. The driver
selects [settlement callbacks](../composition-protocol/README.md) from the
durable Tool name and final result before requesting current domains. It
skips the read when no selected callback needs it. Typed proposals and the
result enter one Kernel DomainMutation. The retained Tool identity is retired only after durable
publication. Domain capture is a snapshot, not a revision lock: if another
writer changes a proposed domain before settlement admission, the complete
mixed mutation fails with a revision conflict. No result-only publication or
callback retry can bypass this atomic boundary; retained Tool identity remains
available for diagnosis and cleanup. A lost acknowledgement uses the same
canonical request receipt, never another Tool invocation or callback execution.
Publication callbacks and the incremental Context fold use the exact
[Facts returned by the commit](../turn-protocol/README.md). A gap before the
batch still requires synchronization through the claim-visible cursor.
PostTool contributions run after durable batch settlement. The executor
retains each intent through that batch and supplies it alongside the result.
Advisory observers see only direct calls. The claim driver drops their state
at a new Human input, successful generation replacement or drive exit.
If no contributor needs a snapshot or emits advice, this stage performs
no Step capture, historical read or write.
The domain-capture wait has a 30-second ceiling within the complete claim drive.
After canonical publication, settlement observers receive the exact result Fact
and domain control record before Tool runtime retirement. The whole notification
stage has a five-second deadline. Failure preserves the durable result and stops
the drive; it cannot replay a callback or publish a second result. Explicit
precommit rejection notifies rollback. All other exits leave observers
unconfirmed, including cancellation while a notification is pending.
Executor shutdown or Turn cancellation cancels that outer drive and drops a
pending capture without waiting for its local ceiling. This does not assert that
already-admitted Store work or a synchronous callback can be forcibly interrupted.

A post-Tool domain revision conflict discards that entire stale contribution
batch; the already retained Tool result remains evidence and execution continues.
Callbacks are not replayed. Other mutation failures, including unknown outcomes,
retain their failure semantics. Context-stage conflicts remain failures.

Each claimed Turn retains a read-only Jobs status source containing a clone of
its original `JobScopeAuthority`. Publishing that source through the claim does
not reacquire authority or report any job. The source is weakly held by Kernel
and disappears when the claim driver exits; finalization revokes the underlying
authority before terminal publication. Status sampling calls only `Jobs::list`.
The returned view follows the [shared Jobs contract](../../rsi/session-protocol/README.md).

Execution contributions use the claim's frozen composition. Before a new
provider retry series, one stage captures durable Fact/control watermarks and
domain states, invokes callbacks in catalog order, validates the complete
output, and publishes it before provider preparation. Pure Fact output joins the
Kernel's live suffix; the next effect-start or terminal barrier makes that complete
prefix durable. Provider preparation performs no provider I/O and needs no separate
preparation-only flush. Domain mutations still commit atomically before their
publication observers run. An admitted provider retry reuses those entered inputs
and the original request. A post-tool stage receives one
source-ordered settled batch after every successful result publication is
durable. If a successful result waives the model follow-up, Executor first
settles all sibling calls and the post-tool stage. Pending Tool context or
steering still runs in this Turn. At an otherwise idle language stopping
boundary (answer, output limit, or waived Tool follow-up), the producing
request's application may publish more input before the Executor settles the
Turn. The Executor awaits that callback, checks the mailbox again, and captures
another request only if input is pending. An output limit remains the final
outcome if the continued Turn otherwise completes. Cold recovery does not
replay process callbacks. Structured output still requires the frozen
contract's own result.
The Executor admits a [Tool invocation](../../rsi-tools/protocol/README.md)
once. It checks the prepared invocation ID, call ID and digest against that
admission before presenting a review. A policy that supplies a digest after
review must match the admitted request before intent publication.
The executor selects [Tool policies](../composition-protocol/README.md#execution-contributions)
by prepared name before starting a policy stage. Matching callbacks inspect
the exact prepared identity before approval. Independent checks of the
origin, permission, response review and Tool start still apply to every call.
Abstain preserves constraints, RequireApproval adds one, and Deny wins before
any Tool intent/start and persists a charged ToolRejected.
An approved response supplied by native policy takes precedence over an
application-supplied result. Only the selected source owns the short-circuit
identity and any cold receipt. Execution, retention and settlement use the
effect ID and request identity on the published intent.

Each stage has one 30-second deadline, including snapshot capture and all its
callbacks. Cancellation, timeout, panic or invalid output fails the stage with
producer/stage diagnostics and leaves its proposed business mutations unapplied.
Captured readers expire when the stage ends. Callbacks run without framework
locks, and the framework never reruns them to reconcile an uncertain commit.

Ordinary executor plugin over exact Turn execution/finalization, Language,
Image, Media, Approval, Sandbox, and Jobs Local contracts. Tool authority is
not a standing executor dependency: each exact claim supplies its resident
Agent-composition pin, immutable Tool catalog and unique ModelContextBuilder. Definitions, prepare,
retained-result recovery, and commit all use that one catalog. Any admitted
Tool retained past the main driver future carries a clone of the generation
pin, so teardown cannot destroy the catalog or its hidden Scope while delayed
work is settling. Every provider or Tool attempt is prepared, then its ordered
intent and start are published together and the complete prefix is flushed before
invocation. Immediately before Tool start, the executor must obtain the Kernel's
authority for that exact started effect; rejection prevents external execution.
Image outputs enter Media and each ref is durably flushed before the
stream advances; later failure preserves those refs in `partial_failed`.

The claim's selected builder opens the execution cursor. Checkpoint requests
retain that exact pin before terminal settlement and release it after queued or
in-flight maintenance completes. Maintenance can encode an exact, matching
execution cursor at the selected durable tail. Otherwise it opens the admitted
builder against canonical pages. Execution uses claim-visible pages and their
scan horizons. Both preserve fork seed boundaries. The Context module owns cache identity,
payload validation and encoding; Executor also compares the resulting position
with independent Store metadata and enforces the claim's acceptance fence.
An incompatible cache is optional and triggers replay. There is no default
builder fallback or independent latest-generation lookup in the executor.
Checkpoint maintenance reports a failed rebuild or write to the Host log with
the Session ID, phase and error category. A stale claim, a declined write or
a skipped cache is an ordinary outcome. Successful checkpoints and graceful
shutdown are silent. Warning output is best-effort and excludes prompts, Fact
bodies and provider error text. A capacity refusal during foreground recovery
propagates to the caller without starting a raw-history fallback.

For external effects, the executor follows the
[complete-prefix ordering contract](../docs/subsystems/turns-and-agent-trees.md),
including one ordered intent/start publication and durability wait per group
admitted into a parallel-safe run. The executor starts with the Host's
`maximum_parallel_tool_calls` (default 10, range 1–256). When Settings is
composed, the Host owner can save a positive integer in
`rsi.agent-loop.max_parallel_tool_calls`. Only a batch with multiple calls
needs the live parallel limit. It reads that limit once before dispatch and
keeps it across exclusive tools in the batch. A save affects subsequent
batches across Sessions. Clearing the override restores the active executor's
configured value. Ordinary reads use the in-memory snapshot synchronously.
After an uncertain save, the next multi-call batch reads back the stored
choice before starting tools. A single call can always run alone, even while
the parallel limit is unavailable.
A lone call uses direct execution with its declared scheduling authority,
including a parallel-safe call at the end of a response. A parallel run pulls
consecutive ready preparations up to the available slots while results awaiting
ordered publication fit the batch's count and byte budgets. Out-of-order
calls retain only the [shared result](../../rsi-tools/protocol/README.md).
The executor pauses further starts when the queued encoded results fill
4 MiB and resumes after earlier publications release that pressure. If preparation
waits for a policy or human decision, preceding ready calls form their own
durable wave. Publication and the one in-flight preparation share a task
and both keep making progress while either
waits for Session admission. No later proposal enters preparation before that
decision. Result publication stays per call because budget rejection and
retained-result commit are independently owned by each identity.
Every exact-prefix durability wait has a validated executor-local deadline, so
a persistently unhealthy Store cannot occupy that executor indefinitely.
A language claim observes one Turn cancellation token through retries,
Steering and generation refresh. Each Tool preparation owns a child of the
caller's cancellation token. The
owning task forwards Host stop and polls the preparation through settlement.
Leaving that scope also cancels any outstanding preparation work without
cancelling the Turn, a sibling or a subsequent Tool body.
Only calls whose resolved policy requires approval construct an approval review;
the reviewed identity and arguments belong to the same prepared Tool request
that execution subsequently consumes.
One executor registration owns a bounded pool of claim lanes. The reusable
configuration defaults to one active turn and accepts `1..=256`; standard
composition explicitly selects four. Kernel claim authority remains the sole
scheduler: different Sessions may occupy separate lanes, while the Kernel
keeps at most one active turn per Session and preserves its durable terminal
gate. The pool dispatches one task per claimed Turn behind a shared admission;
an idle Kernel claim wait does not reserve execution admission, and at most the
coordinator's next claim can wait for a lane. If shutdown wins that wait, the
coordinator releases the claim back to the Kernel. A lane explicitly reclaims
its permit and closes its parking authority when the Turn driver ends, even
when a retained Tool still holds the typed execution extensions.
`wait_agent` releases that admission while its durable wait is parked and
reacquires it before returning a result, so waiting descendants do not consume
the fixed execution capacity. Reacquisition is bounded by the Tool execution's
cancellation; cancellation exits without publishing a result when admission is
unavailable.

The response queue borrows call names, IDs and argument runs from the
settled attempt through scheduling, including overlap decisions. Function
arguments decode directly from that view. Only freeform arguments need
owned text at preparation. A failed review lends the exact prepared
arguments to [prompt admission](../turn-protocol/README.md) before parking.

Tools that can park declare `exclusive_final`
scheduling. The executor rejects such a call before publishing any Tool effect
unless it is last in provider source order, and injects the lane-parking
authority only into that scheduling class. `Exclusive` and `ParallelSafe`
calls cannot observe or release it, so a parallel batch never shares one
lane-parking authority. A program may call a parking Tool only when the
owner separately declares it Callable. Internal calls have no provider
source order. They drain earlier siblings and exclude later calls while
the lane is parked. A single activation-level
coordinator owns lane failure, shutdown, retained-Tool cleanup, and the one
absolute shutdown deadline; an individual lane never performs global cleanup.
The host deadline is five seconds. A stopped drive gets at most four seconds
to settle its accepted model prefix, leaving the remaining host interval for
lane cleanup and checkpoint shutdown. A stuck drive cannot consume a longer,
unreachable grace period; incomplete cleanup remains an explicit shutdown failure.
When publication reports `FlushRequired`, the executor flushes the current
live prefix and retries with the exact returned owned bodies. The normal
publish path does not clone bodies in anticipation of this uncommon branch.
Kernel shutdown during publication stops the driver without synthesizing an
`executor.internal` terminal outcome that the closing Kernel cannot accept.
The complete pre-terminal finalizer snapshot has a separate validated deadline;
expiry becomes `turn.finalization_timeout` and the sole durable turn failure.
Finalization resolves the outcome before any budget marker is published, so a
finalizer failure cannot conflict with an already-published terminal class.
If an executor reclaims a durable exhaustion marker after a terminal flush
failure, it publishes that marker's exact terminal class without invoking the
pre-marker finalizer snapshot a second time.

The executor delegates all prompt reconstruction and compaction to
`rsi-agent-context`; it never reads a Workspace implicitly. Effect-owned
pre-terminal finalizers run before the sole terminal Fact.
The executor matches a terminal Language failure against the frozen failure
kinds or the selected deployment's [exact codes](../../rsi-ai/provider/README.md).
Either match still requires an available attempt, an admissible dispatch
and an in-range delay. Cancellation prevents scheduling.
On an eligible provider failure the executor records the chosen delay and next
effect identity with the failed attempt and flushes before starting its timer.
Each Effect ID encodes a process-wide random seed and a unique sequence as
`e{seed:016x}-{seq}`. Local backoff draws its jitter sample from those same
coordinates. A provider-specified retry delay is used exactly.
A failed flush ends the attempt path. Cancellation interrupts the wait. A new
intent and start are required to establish that the scheduled attempt ran.

Each fresh provider retry series freezes its model profile and validated Tool
options once. Retries borrow the same schema allocation and Context credit;
the next fresh series releases it before admitting replacement options.
The first ordinary attempt asks the cursor to prepare either its request or a
summary from one call-local projection. A returned summary enters the existing
compaction loop; retries and post-summary emission rebuild against their current
Fact prefix. Optional planning capacity refusal retains the ordinary emission path.
For prompt assembly the executor narrows the offered names in place. The
[Step selection](../session-protocol/README.md#step-tool-selection) backs
the prepared Fact, model catalog and dispatch. The executor filters the pinned
catalog before collecting shared [Tool definitions](../../rsi-tools/protocol/README.md). The temporary selection
contains at most the admitted catalog's handles. It retains only the validated
options for this Step, reserving their exact encoded weight before handing
them to planning. Omitted schemas consume no request credit. Recovery options
keep their credit while a built request independently charges its own weight
through provider preparation and settlement.
If an executor reclaims history containing a completed Model event but no turn
terminal, it records interruption rather than repeating the completed external
effect.

An unconstructible forced compaction plan reports `context.limit`; malformed
planning state remains `context.compaction_failed`. An optional planner that
returns no plan leaves the ordinary provider attempt eligible. If initial
optional planning runs out of Context credit, the executor still tries the
ordinary build unless raw pressure requires compaction. Required replanning
propagates the capacity failure.
Semantic compaction uses the same serial ModelIntent/Started/Event barriers as
ordinary calls. Before a new Conversation attempt, the selected pure cursor
receives the current described profile and may freeze a compaction plan. Summary
calls use the current model with no Tools and a capped output reserve. A valid
Finished is flushed before another external call; resumption also requires
successful installation under the [Context contract](../context/README.md).
The executor publishes the installation confirmation before it resumes
preparation. It shares the next ordinary durability barrier.
A naturally finished, bounded summary can still fail to shrink the view; this
fails the Turn without replacing the prior view. There are at most two summary
attempts per pressure event, with a smaller complete source batch only after
explicit ContextLimit rejection. One ordinary ContextLimit permits one summary
recovery and one ordinary resubmission. Unknown dispatch and transport errors
gain no new retry. An interrupted original Turn remains interrupted even when
its valid durable summary can be used by a later explicit resume.

Cancellation signals an admitted Tool immediately, then waits at most
`retained_tool_wait_ms` for its actual settlement before publishing the cancelled
Turn's terminal Fact. A returned result, including an error result supplied by
the Tool, is published and retired through the normal exact-identity path before
that terminal; cancellation does not discard already-confirmed external effects.
This applies to new starts and retained-result recovery. Parallel started calls
settle concurrently. Cancellation does not authorize another Tool or model call.
Executor shutdown interrupts this wait.
If the Tool does not settle within the window, the cancelled Turn can end without
a result and its existing bounded background retirement retains the generation;
neither the terminal nor a later retirement is proof of a recorded Tool result.
The cancellation command acknowledges the durable request independently of this
settlement window.

The Executor tracks each admitted Tool identity and its generation outside the
drive future. Recovery registers a durable `ToolStarted` identity in the same
tracker before awaiting its retained result. If publication fails, the Executor
still attempts later settled siblings in source order before propagating the
first failure. After terminal durability, bounded background tasks retire
remaining tracked results. Settlement commits the retained result. Executor
shutdown or `retained_tool_wait_ms` expiry releases the task's generation pin
without certifying that arbitrary Tool code stopped. Observing a durable
terminal does not guarantee retirement has finished.

After a terminal prefix becomes durable, the turn driver submits a bounded
checkpoint request. A single owned background
writer coalesces the latest request per Session while preserving FIFO across
eligible Sessions. Ordinary optional checkpoints become eligible after 200 ms
without a newer terminal request for that Session. Waits overlap time spent
in the queue. The first eligible request proceeds, so restarting one wait
cannot delay or reorder other Sessions. A new
claim withdraws its Session's queued optional rebuild during this wait.
The next terminal submits any outstanding work. Immediate requests remain
eligible and the Kernel checks the tail for work already in flight. Closing
admission drains immediately. No Fact or control write waits for this timer.
The scheduler also owns the single reusable execution prefix.
The driver feeds the complete contiguous ending receipt to that cursor,
including a Step closed in the terminal transaction. The next claim
can take that state directly when it precedes acceptance. If the exact
prefix through this terminal is below both thresholds since open, restore
or its last confirmed checkpoint, the driver retains it without queuing
maintenance. Hidden Facts
or a missing terminal prefix always use the writer. After restoring a
valid cache or seeding inherited history, the writer selects the durable tail
only when the combined new history reaches `ExecutorConfig::checkpoint_min_facts`
(default `1,024`) or `ExecutorConfig::checkpoint_min_bytes` (default `512 KiB`).
A matching retained prefix at this position supplies the checkpoint without
another Fact read. The writer takes it only while encoding, outside the queue
lock, then returns it if the slot is still empty. Concurrent claims proceed
without waiting. Missing, incomplete or different prefixes use unfiltered
canonical pages through the selected tail, including queued turns. A changed
tail during replay declines the optional write. Short
histories below both thresholds skip writing an external `.ckpt.zst` file and
recover directly from the canonical `.log.zst` stream; callers configuring
`checkpoint_min_facts = 1` or issuing explicit `write_context_checkpoint` calls
persist immediately. A request that restores a cache already at the
durable end finishes without encoding or writing it again. The Kernel
defers optional replay while another claim is driving the Session. An
unsettled model intent also prevents the default builder from encoding.
This ordinary overlap produces no failure diagnostic.
Claim restore requires a positive local checkpoint sequence strictly before
the claimed Turn's acceptance. A Turn accepted at sequence one skips the
checkpoint read and still loads inherited history. Missing, invalid or later
checkpoints fall back to canonical replay. Capacity refusal while reading or
restoring a candidate propagates before dispatch. The scheduler admits up to
256 distinct Session keys. A running checkpoint and its pending replacement
occupy one slot. Updating an existing key remains admissible at capacity.
A new key at capacity declines without evicting another Session. Checkpoints remain an
optional cache and never replace Fact durability. Executor shutdown first
settles every claim lane, then closes checkpoint admission and drains already
accepted requests within the executor's existing absolute shutdown deadline.

Before a new Step request, Executor captures the complete model/effort selection
from explicit Turn override, current selection domain or Header baseline, in that
order. Retries retain this capture and do not admit newly queued Step input.
BeforeStep callbacks share one complete context and model selection. Without
preset callbacks the Kernel opens the same charged Step and flushes its Fact cut.
An explicit model needs no domain read. Otherwise only the model-selection domain
is read, with the Header supplying the default. Application tools and their input
preparer still run against this Step. Capture uses the same 30-second deadline
and is cancelled by either Turn cancellation or Host stop.
After that attempt finishes, pending Step input enters normally and the next
request captures the newest selection. Only `NotStarted`/`NotDispatched` errors
allowed by the frozen retry policy can retry; a dispatched HTTP rejection is not
made retryable by changing Session settings.

A claim releases its scheduling lease only after withdrawing its local controlled-work
tracker and dropping any unconfirmed Tool observation guards. These drops mark the
old interval unsettled; they neither commit nor replay a retained Tool result. A
transient controlled-work publication rejection releases the unstarted claim with
bounded retry pacing and cannot publish a terminal context failure.

Resume scanning accepts Tool supersession only for the latest Conversation model
source with a ToolCalls finish and unconsumed, completed calls. A Stop, empty
response, already consumed batch or repeated marker cannot reopen model work.

Foreground program dispatch uses the claim's exact sealed Tool catalog. Only
Local Callable definitions are eligible. In PTC the model sees their SDK names
and argument schemas on the [pinned coordinator](../composition-protocol/README.md).
The catalog belongs to the pin. The Step still owns selection, model options
and the charge for the actual request. Calling a binding directly returns
`UNKNOWN_TOOL`. One effective Step catalog drives model projection and
dispatch, including retries. When delegation or a Step filter removes
`run_code`, remaining Callable Tools are direct under the same Tool policy
and sandbox. An application reservation cannot grant direct access to a
binding. Absent runtime registration rejects the preset. A missing binary
fails at first use without changing the mode. Recursive coordinators, human
interaction and Portable tools are unavailable inside programs. A coordinator's explicit one-shot sandbox increase is prepared
under the requested mode and requires approval of that exact plan. Only
`bash`, `pwsh`, `write`, `edit` and `apply_patch` can use this approved
ceiling in the same claim, coordinator effect and execution location.
A nested request above the ceiling is refused. Independent policy and
approval requirements remain in force. Other calls use the Turn policy. Each internal call runs
through the existing policy, approval, durable start, retained result and domain
settlement path with explicit Program provenance. The process-local
dispatcher grants at most ten permits. Each internal request owns its
permit while queued, deferred and executing, even after a caller drops
its reply waiter. Only the dispatcher can enqueue a request. Delivery
requires no separate capacity check. Model arguments cannot construct
this extension. Validate nested Tool arguments at preparation after dispatch.
Failure ends the Turn even if the coordinator catches the reply. An
inadmissible call cannot publish a Tool start.

A foreground Program coordinator borrows the current Turn Context cursor for
nested Tool preparation and settlement. Source-ordered admission and result
publication each have exclusive use of that cursor. Up to ten parallel-safe
Tool executions can overlap between these boundaries. An exclusive call
waits for earlier executions and blocks later admission until it settles.

When a foreground coordinator completes with an internal call already started,
the executor settles that call under its original timeout and cancellation before
publishing the coordinator result. Coordinator completion alone does not cancel
the nested effect or the Turn. Queued calls that have not started receive a closed
dispatcher. Each nested call has a child of the coordinator's cancellation
token and observes its request's cancellation independently. The coordinator
and the enclosing Turn continue to observe Host stop while draining children.

An uncertain Tool effect produces `Interrupted` with Tool effect kind and no
Tool result Fact. Retained recovery preserves this classification and never
invokes the Tool again. Pre-terminal finalizers can report the same uncertainty
for background work; it takes precedence over ordinary completion blockers
and cleanup errors once all admitted cleanup has settled. Kernel's
[Turn terminal policy](../docs/subsystems/turns-and-agent-trees.md) remains authoritative: a durable
cancellation request canonicalizes the terminal outcome to `Cancelled`.

Each model or image attempt admits the original claim's execution delegation
before provider preparation and retains that finite operation through settlement.
Image preparation observes Host stop and durable Turn cancellation, with stop
then cancellation taking precedence over a simultaneously ready preparation.
Cancellation before preparation completes publishes no Image intent or start.
An image attempt uses one child token from provider start through stream
completion. The executor forwards Host shutdown while the attempt settles
and cancels the child on scope exit.
Revocation prevents the next attempt without preventing publication of an already
accepted result. Unavailable delegation interrupts the Turn; the executor never
substitutes a current provider or retries a request under different authority.

## Execution lifetime

A Turn has no cumulative execution allowance. A failed transient DeepSeek language attempt
may be regenerated according to its frozen retry policy, independently of the
truthful dispatch status. No incomplete attempt authorizes Tool calls.

`optional_tool_evidence_bytes` independently limits optional evidence for each Tool call (default 32 KiB, configurable from 0 through 1 MiB). Zero omits optional evidence; mandatory result identity and lifecycle facts remain required.

On each registered Turn the Executor asks the Session owner for its directory
grants before callbacks, observation and Tools. Model context and Tool
preparation use that same snapshot. A source reader receives no extra writes.

A live observer receives admitted Tool intent facts before the Tool can run.
The first call still settles the shared baseline. Later calls can capture
individual previously untouched targets without repeating baseline work.

During a Tool follow-up the Executor keeps the [live provider replay](../../rsi-ai/protocol/README.md)
of the current model sequence in memory. It detaches live-only Tool state from
the terminal event before journaling or broadcasting it. A new user input, provider switch,
terminal reply or finished Turn releases that state. Cold recovery never starts
a new model call to reconstruct it.

Tool start and settlement use the published intent Fact directly. Its sequence
and effect ID identify one invocation within the claim, including retained
results and nested Program calls. A later invocation can reuse the ID.

Each model attempt captures only the image descriptors of its final request. Its Tool batch shares those descriptors through PreparedStepMedia at authenticated start, including nested Program calls. Retries replace the snapshot. Retained results never need to reopen media.
