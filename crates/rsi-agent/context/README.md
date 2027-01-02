# rsi-agent-context

For each [imported exchange](../session-protocol/README.md), Context takes
the nonempty user text and completed answer in order. Reasoning and excluded
replies stay in history. An exchange with no model-visible message advances
the Fact cursor without retaining an empty group. Each visible group is closed
and binds exactly its source Session and one Fact for compaction and accounting.
It creates no pending work. Checkpoint restore requires a source binding for
every retained group. A missing binding leaves the cache unusable and the
original Facts available for replay.

Context restores a settled attempt through the Language assembler. It borrows
whole runs of matching deltas and retains the same complete, partial and
failed-output semantics as the original event stream.

Manual compaction keeps the last complete interaction unit, active project
instructions and incomplete tool batches. Earlier complete units, including
the original user input, are eligible even in a short conversation.
Manual plans record policy version 3. Replay evaluates each recorded plan
under its own policy so existing version 2 checkpoints keep their source ranges.
When all remaining input is protected, the planner returns no work.
The plan records adjacent selected messages in the same Turn as one range.
Replay compares the selected positions. A protected gap or a different source
Session or Turn always starts a new range.

An explicitly selected region belongs to an open Turn. A trusted plugin can
supply the replacement without a model route. Replay and checkpoint restoration
preserve the supplied user role and text blocks. The inclusive positions are
in retained conversation order, after the system prompt. Provider-only
synthetic results do not occupy positions. A pending tool call can follow the
selected range. Both ends must coincide with complete interaction boundaries.
The selected messages alone supply the
checkpoint input. Installation replaces that region in place and preserves
the earlier and later messages. A plugin's selection observes the retained
messages and the identity of the installed checkpoint. Replacing a node with
identical text still invalidates an earlier selection. A fork whose seed
omits the bound view keeps its own raw messages.

The cursor exposes the last retained, entered `RuntimeContext` snapshot for native
request preparation. Each Turn retains its message position; text is borrowed
from the existing message. Replay and checkpoints preserve this position, while
Turn removal forgets it. Claims and omitted/rejected preparation never advance it.

Accepted direct text and claimed input remain outside model messages until
`StepInputsPrepared`. The fold retains their original Facts by Turn and source
Session, resolves the final decision from that exact set, and drops consumed
claims even when the decision enters nothing or rejects. A pending capture borrows
that retained set. Resolve the Turn once for the decision. Original and
rewritten messages use the same projection. Join nonempty developer text in
block order with one newline. User blocks keep their boundaries. Skip empty
rewritten text without renumbering recorded reference coordinates. Apply the shared
count and byte limits before updating the Turn or its derived metadata. Checkpoints retain
unprepared claims separately from entered model history. A turn with no pending
claims or tool batches omits the corresponding fields. An older private
checkpoint is rebuilt from canonical Facts. Builder
2.22.0 measures the image id text alongside each image before fitting. It binds explicit prompt ownership, retained runtime-context positions,
latched pressure-gated Tool-result pruning and framed checkpoints.

Each retained Turn records the last entered PluginContext Fact timestamp per
producer, excluding Tool-result context. BeforeStep borrows the latest such
timestamp from retained Turns in reverse order. Claimed, omitted or emptied
inputs do not advance it. This derived metadata contains no message text,
requires no historical read or separate durable domain, and shares the Turn's
accounting, checkpoint and selected fork lifetime. Partial compaction preserves
it; removing the entire Turn releases it and permits a fresh contribution.

Verbatim file blocks remain typed in the fold and checkpoints. The receiving
Session's execution location determines whether a block permits local path
projection. The AI provider resolves that location when assembling its request;
the fold never stores host paths or reads file contents.
Pending claim bytes are accounted incrementally on admission and released on
preparation or terminal cleanup. Checkpoint restoration rebuilds that derived
weight once from the retained Facts.

The builder-independent cursor retains a bounded pending tool context queue
from Tool results, model-call rejections and input Facts. It folds both local and inherited
Facts, includes pending messages in its checkpoint envelope and retains their
original effect order across compaction. Only a committed matching input
consumes a message. Fork windows inherit the tool outcomes in their selected
source interval. A preparation can read the captured IDs, source metadata and
text blocks before its own additions. Retained tool messages enter model
history with user role and keep their plugin attribution.
The cursor expands a multi-message entry into separate user messages in the
same order as individually entered inputs.

The executor supplies the request's captured definitions to Context as the
ordinary model request options. Retries retain those definitions and their
encoded-byte budget through the request series.

For model-origin calls, `ToolRejected` closes the named call with an error reply
containing its policy or approval reason. This uses the same outcome fold for
live requests, full replay and checkpoints; rejection does not imply Tool body
execution. Program-origin rejections are returned to their coordinator and do
not enter model history independently of its curated result.

Inherited and local Turns are indexed by their complete `(SessionId, TurnId)`
coordinate. Turn IDs are only Session-local; projection, pruning, accounting,
checkpoint restore and compaction selection must preserve both coordinates.
Durable compaction selections use policy v2 and carry the source Session explicitly.

Step preparation prompts are current system guidance, not historical chat messages.
`StepPrepared.prompt` replaces the tagged assembly when present; omission retains it.
Context consumes `Assembled` directly and prefixes Header/persona only for
`AppendToHeader`. Empty values have the ownership-specific meaning defined by the
[Session protocol](../session-protocol/README.md). The synchronized Context cursor
exposes that same tagged value for Executor equality; new Steps and terminal Turns
reset it. Context never calls native prompt providers or repeats interpolation.
Ordinary contributed inputs retain their existing history semantics.
The bounded guidance participates in context accounting, compaction requests and
checkpoints, so recovery cannot retain an exited Plan's old instructions.

The fold retains each pending model intent's binding until settlement. It
matches the owning Turn and purpose once. The fold skips assembly for
ineligible summaries and provider failures whose partial output will be
discarded. It assembles other complete attempts within their settlement Fact.
Final failed, cancelled and max-token attempts contribute their safe text and
reasoning with an explicit interruption marker; incomplete calls never enter
Tool authority or replay state. Intermediate retry failures remain diagnostic.
Raw retained history triggers compaction at 16 MiB or 2,048 messages toward
8 MiB or 1,024 messages, independently of the pruned provider view. Complete
interaction units within an active Turn are eligible. Preflight occurs before
the next admitted unit can exceed 32 MiB or 4,096 messages; an irreducible unit
that cannot fit fails explicitly with `context.limit`.
While still above the target, another summary requires at least a 1% reduction
in a dimension that was above its target before the summary, with neither
message count nor byte weight increasing. Tiny reductions cannot prolong a
billable recovery series; insufficient progress reports `context.limit`.

Input pressure reserves the greater of the declared default output reserve and
the explicit request cap. Full replay and checkpoints preserve the same safe
interrupted-output projection.

Each request shares unchanged [message blocks](../../rsi-ai/protocol/README.md)
with the fold. The fold measures each retained message at admission or restore.
Later projections reuse that exact size while still charging each occurrence.
Target-specific Tool image fallback rebuilds only affected Tool
results. Complete-request validation still bounds the projection. Checkpoint
decoding validates each message before the fold checks Turn relationships and
retained bytes. User, Tool and generated images use the
[Media reference's descriptor](../../rsi-media/protocol/README.md) directly. The allocation test covers request preparation, the checkpoint
envelope, restored projection and peak bytes for a 24-turn history.

The single deep module for prompt projection, incremental model context, and
deterministic compaction. It consumes validated session Facts and emits bounded
provider-neutral Language messages. It never reads a Workspace implicitly and
never stores a second transcript.

Semantic compaction is a pure planning and replay operation over model-purpose
Facts. The selected builder's complete identity, Header, source Turn/Fact spans
and digests, prior summary coverage, Usage horizon and canonical view digest
bind a frozen plan. The executor supplies provider events; only natural Stop
with nonempty visible text, no Tool calls, at most 32 KiB of text and a strictly
smaller canonical view installs the summary. Reasoning is not summary content.
Invalid or mismatched summaries are inert, including summaries whose transitive
source is outside the exact fork selection. Raw Facts remain authoritative.
Replay matches each selected range by its Session and Turn. Source list order
does not affect eligibility. Every listed source must match its visible Fact
interval and digest, including sources shared by several selections.

Pressure uses the most recent finished Conversation's reported input tokens
for the same ModelRef, at eighty percent of the input window remaining after
the effective output reserve. Summary Usage and Usage covered by an installed summary
are ineligible. Installing an eligible summary consumes the preceding Usage,
including inherited parent Usage. With no eligible Usage, a conservative
estimate uses four bytes per token over retained messages and request options.
When that estimate reaches the threshold, the already measured pruned view
must also reach it. Discarded Tool bytes cannot force a paid summary. Neither estimate nor Usage forces a
summary when no whole unit is selectable. An automatic threshold that leaves
less room after the output margin than the route's summary allowance (up to
8,192 tokens) is disabled with one warning per route in that cursor. This
does not disable hard retention limits or explicit provider ContextLimit.
The replacement encloses the model text in `<compacted-summary>`. Where
room allows, `<recent-messages>` quotes up to two recent pieces of dialogue
from the selected span as historical text. Only complete, short human or
assistant messages qualify. Runtime inputs, reasoning and raw tool data stay out.
The intact tail, including unread Tool results, follows the checkpoint.
The fold stores this one validated message and borrows it on future requests.
It retains no second copy of the summary text.
Automatic compaction preserves active instructions, the current original task input, latest
human steering and whole recent interaction units. The optional recent tail
uses at most 64 KiB and half the lesser of the configured and AI message
allowances; the last unit is always retained intact. A terminal Turn's incomplete
Tool batch and a durably superseded live batch remain protected; unrelated
complete units remain eligible. Original unit coordinates never include derived
results. Other unfinished live batches and orphan results are invalid.
The protected incomplete units still count toward the 4,096-message / 32 MiB
materialization ceiling. Repeated interrupted or superseded batches can exhaust
that irreducible history; compaction then returns `TooLarge` rather than deleting
unknown-outcome evidence. Summarizing such units requires a separate change to
the raw-coordinate selection and replay contract.
Call identifiers are unique within a retained Turn. Outcome admission rejects duplicate,
unknown, already superseded or mismatched calls before changing their state.
The AI protocol separately requires call identifiers to be unique across the
complete emitted request. A provider reusing an identifier across retained Turns
is rejected at request construction; the fold does not rename durable call IDs.
Checkpoint restore also rejects orphan results, missing settled results, and
result order inconsistent with the call batch. Settlement rejects a result that
would follow a later call's result or leave its batch nonadjacent. A successful
parallel sibling may still settle when an earlier sibling has no outcome; after
termination its missing predecessor receives the ordinary unknown-outcome view.
Message capacity rejection cannot register a batch or settle a call without its
message. An error after Fact workspace admission invalidates the cursor for
further use: mutable projection, semantic state and pending intents are dropped,
temporary credit is released, and only the immutable Header remains charged.
The sequence retains the last successfully applied position for diagnostics.
During replay the child Session and its Turn compaction source consume the
same canonical Fact encoding. An inherited Fact advances its source alone.
Further ingestion, projection, planning and checkpoint creation reject that
cursor. An installed-summary query returns false because the summary has been
released. Discard the cursor and rebuild from authoritative Facts. Sequence/Fact-validation
rejections and workspace admission refusals do not mutate the cursor. A failed
Fact body cannot yield a cache claiming to represent the preceding prefix.

Provider requests retain actual results and add deterministic error explanations
for missing results: superseded before execution, terminal before ToolStarted,
or started with no durable outcome. These are views, never ToolResult Facts or
permission to replay a Tool. Ordinary requests, pressure, view digests and
summary shrink checks share that view.
Raw Facts remain unchanged.

Retention and emission are distinct. Each attempt supplies its target `ModelRef`
and described `LanguageProfile` along with frozen Language request options to
both `prepare` and `build`. Builder 2.20.0 emits
nested ToolResult images only when that profile positively declares image Tool
results. No or Unknown uses deterministic descriptor text in the same block
position, without reading Media or changing call IDs and error status. Ordinary
user images retain the AI provider's validation contract. The rich fold and
checkpoints retain image descriptors, so a later vision request can consume them.
This final request projection does not change compaction sources, selection or
digests. Ordinary requests carry the measured message view from context
selection through [Language admission](../../rsi-ai/protocol/README.md).
Replacing nested images produces a new view with its own measurement.
The final view must fit both the context limits and the complete request.

Each attempt freezes validated Language request options before planning.
The configured message count is bounded at cursor admission by the Context
maximum, which fits the AI message ceiling. The effective byte limit is the
smaller of the admitted retention limit and the exact allowance in those
options. System, summary and interruption explanations count.
Dynamic options trigger pressure but do not change replayable selection rules.
Before summary I/O, the irreducible protected view plus a minimal summary must
fit. This is a feasibility lower bound, not a guarantee that one bounded summary
will make an ordinary request fit. Source-count, quoted-byte and retry bounds can
require multiple successful plans; each installed plan must strictly shrink the
canonical view and remains replayable independently of current emission pressure.
The context cursor owns summary validation. A positive `summary_installed`
result attests to a valid natural stop, bounded nonempty summary text and
installation against the exact selected view and effect. It collects visible
text up to the plan limit in one pass. Only installation frames the summary
as a developer message for the shrink check.

A capacity retry
halves selected canonical message bytes, choosing whole units oldest-first and
skipping any unit that cannot fit the remaining allowance.
An instruction replacement supersedes earlier instructions from that same
source, including tombstones; a complete skill catalog supersedes its preceding
catalog. Those historical versions become ordinary summary candidates. Additive
instructions stay protected until an explicit replacement of their source;
instructions from other sources retain their protection.

Builder 2.20.0 separates ordinary request emission (`PruneMode::Expanded` vs.
`PruneMode::CanonicalPruned`) from canonical compaction projection. The fold and its
checkpoint retain the original projected messages. Below pressure, ordinary
emission uses `PruneMode::Expanded`: historical Tool-result text stays intact
(while typed `SpillRef` retrieval notices are still appended) so consecutive
requests preserve a byte-identical prefix for Prompt KV-Cache reuse. Once
latched, ordinary emission switches to `PruneMode::CanonicalPruned`: above 8,192
Unicode code points, historical completed units keep the first 4,096 and last
1,024 code points, separated by `\n\n[... tool result middle pruned ...]\n\n`.
Text budgets span all text blocks of one result; non-text blocks retain their
order. The JSON fallback used when a Tool has no content is also text and may
cease to be complete JSON after pruning. The latest complete interaction unit
and every incomplete unit remain intact in both modes. An ordered partial prefix
is readable; orphan or misordered results are invalid. Summary planning still
rejects an unfinished live interaction.

The `70%` pruning latch and `80%` compaction trigger share one usage-eligibility
predicate over the most recent finished Conversation for the same `ModelRef` not
covered by an installed summary. When eligible Conversation Usage is present,
`pruning_latch = Some(model)` arms iff the model's observed `peak_input_tokens`
since the last summary or route switch reaches at least `ceil(0.70 * W)` of the
remaining input window `W` (without applying any raw-byte heuristic, so
large-window models retain `Expanded` fidelity within `70%` tokens and
`emission_limits`). Only when eligible Conversation Usage is absent does the
fold apply a conservative missing-usage fallback, arming `pruning_latch` when
`retained_message_bytes >= retention_limits.max_bytes / 2` (trading early prefix
fidelity when a provider omits usage or on the first call after a route switch).
If `Expanded` exceeds `retention_limits.max_bytes`, the fold arms
`pruning_latch = Some(model)`; if `Expanded` fits `retention_limits` yet exceeds
per-request `emission_limits(retention_limits, &options)`, that request falls
back to `CanonicalPruned` in at most one additional serialization pass without
mutating durable semantic state from transient request options. Both missing-usage
and retention-ceiling `pruning_latch` transitions are also reconstructed at
durable `ModelIntent` and `ModelAttemptSettled` (`Conversation`) boundaries.
The expanded view includes installed summaries, derived Tool outcomes and spill notices
when evaluating that byte ceiling. Retained messages, the unchanged system
prompt and the encoded summary metadata provide a conservative size bound.
When this proves the expanded view fits, a durable boundary does not re-encode
the transcript. Derived Tool outcomes, spills and cases near the ceiling still
use the exact expanded size. A latch already set for the active model is reused.
`pruning_latch` plus `peak_input_tokens` persist in `SemanticState`,
resetting only on summary/checkpoint
installation or `ModelRef` change so live execution, checkpoint restoration, and
cold Fact replay remain byte-for-byte identical without threshold oscillation
(`71k -> 63k -> 73k` remains latched).

Summary input and selection budgets, view digests, replay eligibility,
`ensure_protected_fit`, and post-install shrink checks always use
`PruneMode::CanonicalPruned`. Ordinary requests reuse a single pass when
`Expanded` fits or when already latched to `CanonicalPruned`, and at most one
extra pass on an `Expanded -> CanonicalPruned` emission-limit transition.
The summary route receives the selected transcript as quoted data followed by
a final checkpoint instruction. The same request envelope is included in selection
byte accounting.
Automatic preparation and standalone planning use the same trigger order.
An active region defers automatic compaction. Raw retention, source count and
projected message count take precedence over byte and usage pressure. When
these counts or a forced trigger settle the decision, the canonical view
needs no separate byte-trigger pass. An expanded view over the message
limit still checks the retention ceiling for the pruning latch when retained
weights cannot prove it fits. No-pressure attempts do not hash the view.
Live outcome validation traverses without materializing messages. Remainder preflight and installation use the same
post-selection `CanonicalPruned` assembly.
Remainder measurement borrows turns with no removed messages; turns changed by
selection own their retained subset. Selection limits count encoded coordinates
and source bindings directly. Summary requests serialize borrowed selected
messages, rebuilding only messages whose provider-private blocks must be removed.
The pruning view borrows unchanged Turns. It checks pairing across the
conversation and retains only units with Tool results for the pruning pass.
A changed Turn copies the gaps between replacements and the final suffix.
It never clones the original contents of a replaced result. UTF-8 byte bounds
settle short and very long outputs without counting every code point.
Only the head and tail boundaries need character offsets in long outputs. The latest complete unit keeps its full result. Compaction
measures candidate units in conversation order and charges the source binding
once per selected Turn, including when protected messages separate its ranges. The
frozen plan owns its selected coordinates. When the largest possible coordinate
and source pairs all fit, selection skips measuring individual pairs. An unchanged
projection needs no quoting pass if twice the retained message bytes plus
separators fit alongside the prior summary and request envelope. Pruned or
expanded Turns and larger histories use exact quoted sizes. An unchanged
message that survives provider filtering can rule out its whole unit if it
already exceeds the remaining input before quoting. Replay applies the
same rules to both permitted selections on one projection. The smaller
retry uses at most half the unquoted bytes of the admitted units, skipping
a whole unit when it exceeds the remaining allowance.
Planning and replay stream the borrowed semantic view through the shared
compact JSON writer. It measures the exact encoded bytes while a 1 KiB buffer
coalesces small writes to SHA-256. Neither path copies unchanged messages or
retains a second encoded view.
Provider-private reasoning is removed under the same projection rules as ordinary
requests; the view bytes and durable digests remain identical.
Message and source coordinates remain stable. Equal identity,
prefix and position produce equal views; a child with additional input need not
match its parent's former view. It does not relax raw materialization
bounds. Older builder summaries and caches are ineligible under the new identity;
fallback to raw Facts can reach those bounds.

The builder renders frozen reference previews as user data with exact recorded
read coordinates. It performs no CAS reads. It also binds newly selected source spans plus the exact previously
installed summary. That prior is an inductive proof: it is usable only after
its own sources and prior were validated in this same replay/fork selection.
A source binding describes the frozen Fact prefix at summary intent, not the
latest source head at installation. Eligibility validates that complete prefix
before the intent is recorded. Starting the model advances the source head
without changing the canonical view. Settlement reuses the verified view when
only such bookkeeping followed the intent. Any intervening Fact that can change
the view requires a fresh comparison before replacement. Installation always
checks shrink, and replay performs the same intent-time validation. Comparing the frozen
binding to the latest head would reject valid summaries of an active Turn.
Transitive raw bindings are not copied into every descendant plan. Fully
summarized completed Turns and their source metadata are released. The cold
materialization bounds count projected messages (4,096 / 32 MiB), not Facts.
The fold checks these limits when adding a message, restoring a checkpoint
or staging a summary replacement. Only affected Turns contribute to the
replacement delta. An oversized replacement leaves the original messages
intact until the caller handles the failure. Retained Turns use their current
positions in conversation order. Removing completed Turns updates those
positions. Whole Turns are never discarded merely to fit a request.
Raw source metadata shares the 4,096 cold retention ceiling. At 1,024 retained
sources, every subsequent planning opportunity requests compaction. Each plan
selects at most 1,024 source Turns, oldest first. Selection stops before the
encoded sources and selections exceed 240 KiB, reserving 16 KiB within the
protocol's 256 KiB plan bound for bounded identity, horizon and summary metadata.
This preserves whole interaction units even with maximum-length identifiers;
the same rule governs replay eligibility and the smaller retry.
Selection also counts the JSON-quoted source bytes, prior summary and complete
no-Tool request envelope against the AI protocol's request-byte bound. Units
that cannot fit the remaining request allowance are skipped intact. A single
unsplittable unit above that allowance stays raw; forced pressure can still fail.
Skipping that first opportunity
does not invalidate later replay within the cold bounds; raw history is never
silently evicted to make room.

Entered plugin context is durable text with developer role. A pre-start Tool
rejection becomes an error response for its exact model call, without inventing
Tool execution or consulting a current plugin during replay.

`ModelContextBuilder` is a synchronous, process-local Local capability. It opens
one mutable `ModelContextCursor` from a validated immutable Header, retention
limits, and an optional bounded provider checkpoint payload. Cursors consume
framework-supplied canonical pages, claim-visible pages with their scan horizon,
fork seed pages, and explicit seed completion as distinct inputs. They build
provider-neutral requests from the Tool definitions supplied by the same Agent
composition pin. Builders and cursors perform no external I/O or implicit clock
sampling. The ordinary `DefaultContextBuilderFactory` provides semantic
compaction over an internal ContextFold and accepts only null configuration;
selecting it is an explicit Agent Profile choice. Direct whole-Turn omission is
not a supported projection policy. A usable fold always has semantic state;
poisoning releases that state along with its other retained allocations.

The fold charges a Turn's source for its full sequence range on creation.
Claims add their admitted Fact lengths. Closing a Turn releases pending
claims and needs no further credit. A text reply updates message and usage
charges independently of Turn metadata. Entering inputs, changing a Tool
batch or replacing earlier instructions updates the affected Turns.
Summary installation and checkpoint restore measure the whole retained view.

Cursor preparation returns either a request or a compaction plan. The default
builder projects once per unchanged preparation, sharing the view and credit
between optional planning and request emission. Preparation owns no persistent
cache. Summary installation and new Facts require a new projection. Request-only
retries and forced/manual compaction retain their distinct operations.
Validated SessionHeader values are trusted at these in-process handoffs; durable
Header decoding and checkpoint/builder admission retain their own validation.

`ModelContextState` stores one optional checkpoint per Session. Its envelope
frames the builder identity, Header fingerprint, limits, cursor position, pending
tool context and provider payload. The envelope owns a single admitted output
buffer. Cursors append their payload directly to it and may delegate after
writing their own private prefix. Pending tool inputs are serialized in place.
A failed write discards the whole frame. Restore checks the metadata against the
current Session and the caller's expected position before decoding pending tool
context or opening the provider. This envelope owns the Header and limits
binding for the default projection. The provider cursor must report the same
position before it replaces the current cursor. Replacement retains the
existing builder and immutable Header. Opening an empty state requires no
digest. Checkpoints borrow the selected builder identity and the shared
Header fingerprint for writing, and decode both values before accepting a
restore.
Providers own their payload schema. Private encoding revisions preserve the
semantic identity recorded in compaction Facts. A rejected cache leaves the
current cursor intact and permits rebuilding from canonical Facts.

The cursor and checkpoint envelope expose the highest scanned child Fact sequence
as `through_seq`. Inherited parent Facts leave this position unchanged.
A cursor reports whether the scanned prefix is exact. A claim-visible
page without holes has the same projection as its canonical page, including
after request preparation. Only exact cursors are candidates for reuse
across claims or for direct checkpoint encoding. Session Header, builder
identity and retention limits must all match.
The in-memory cursor counts Facts and their already known encoded sizes
during normal tool-context ingestion, including inherited pages. These
increments start at zero on open, successful restore or confirmation that the
exact retained prefix was durably checkpointed. A refused write leaves the
counters intact. These counts stay in memory and can exclude a small exact
prefix from optional maintenance.
The Store still decides eligibility relative to its current durable cache.
The default provider encodes an exact Fact prefix as a versioned JSON projection.
It measures the envelope with empty turn message arrays and adds the retained
message lengths and array separators. It reserves the exact size before writing
the projection, encoding the retained messages once into that allocation.
A claim-filtered sequence hole is invalid for a checkpoint. An otherwise
eligible prefix with an unsettled model intent
reports `CheckpointPendingModel` so optional writers can defer it until
settlement. The projection retains entered nonterminal
turns and their lifecycle state. The default provider checks its private schema,
cursor and semantic positions, then reconstructs message accounting. The Store separately
records the session binding and Fact cursor used by the executor. A well-formed edit to
cached message text can affect the restored projection. Replay from canonical
Facts regenerates it.

Turn admission releases completed idle claims and installs a single source
identity. A turn may begin with an image prompt or receive its first message
later. Both paths account each retained message once, after checking the target
and remaining aggregate capacity. A rejected message leaves the turn and
aggregate totals unchanged.

An accepted mailbox turn becomes checkpointable only after its first
model-visible input has entered; Context never writes an empty turn that its
restore boundary would reject.

Provider replay evidence is durable transcript evidence, not a portable prompt
token. Context therefore builds a provider-neutral request without consulting a
generic capability profile: the current AI seam exposes endpoint, configuration
generation, and credential source only after preparation. Until those exact
route facts can be preflighted together, Context never uses replay evidence to
elide canonical history. It uses the [AI message projection](../../rsi-ai/protocol/README.md)
to remove provider-private reasoning when assembling the conversation view. Ordinary
requests and compaction preparation consume that view directly. Visible text,
tool calls, tool results, and the complete retained turn prefix remain. This is
the fail-closed boundary that prevents one deployment's response identity from
crossing into another deployment that accepts the same extension format.

A fork fold owns the inherited history selected by the child Header. `All`
recursively includes the parent's already selected history, then its completed
local interval. `Last(n)` selects completed local parent Turns and starts a new
history window; it does not broaden that window with earlier ancestor messages.
The history owner supplies immutable source Headers oldest first, followed by
the child Header. Every adjacent Header fingerprint must match its successor's
parent binding, and only `All` can continue an inherited chain. The fold retains
one bounded source Header at a time and keeps the original source Session on
model replay and compaction references.
Seed pages must begin immediately after `resolved_after_seq`, remain contiguous
across page boundaries, and finish exactly at `resolved_fact_seq` before
the next source or child Facts may be projected. At `BeforeStep`, the fold
checks the invoking Turn for unanswered Tool calls or pending foreground models
before closing its projection as history. A concurrent region summary belongs
to the parent. Until it settles, the selected original text remains in the
child's inherited context. There is no fabricated terminal Fact.
All other inherited Turns must already be closed. The parent interval does
not advance the child's Fact cursor.

Checkpoint encoding writes through a private capped writer directly into its
final envelope buffer. The complete envelope counts against the existing byte
bound. The generic builder releases the copied opaque payload before allocating
the final shared envelope. These allocation rules preserve the serialized format,
binding checks and optional-cache failure behavior.

Both fold modes reject orphan Tool results during ingestion; request construction
and compaction also reject misordered results. Unit shape discovery performs no JSON byte accounting. Compaction
measures the pruned messages only after shape validation.

Compaction constructs one coordinate remap per affected turn from its ordered,
disjoint selections. Messages, Tool batches and protected coordinates share that
map. Installation checks the current digest, stages replacements, verifies strict
shrink, and completes fallible accounting before mutation. Metadata remaps then
update only affected coordinates in place;
unaffected message vectors, batches and accounting retain their existing ownership.
Replay checks source positions and the digest of the selected model view.

Program-origin Tool intent/start/result records retain bounded provenance in the
fold and checkpoint but create no provider ToolCall or ToolResult messages. Only
the enclosing model-origin coordinator result enters ordinary Context. Replays
validate exact nesting, unique active ordinals and full Tool identity (owner,
invocation, call and request digest) for both model and Program calls; compaction preserves that
state while its parent call remains retained and drops it with the parent batch.

Parity builds count pool acquisitions, checkpoint threshold updates, compaction
limit checks, measurements and digests through the [shared observers](../../rsi-counters/README.md). The ordinary
build has no observer state.

The service supplies one `ContextBudgetContract`, inherited by every Agent Scope
and retained by overlapping executor generations and checkpoint maintenance.
Its default accounted limit is 512 MiB; pressure fails immediately with
`ContextError::Capacity`. Parking execution releases a lane but keeps its cursor
charged. No cursor eviction or replay policy is implied. The ordinary Host
Profile patch can replace `rsi-context-budget` configuration with a positive
`maximum_bytes`; replacement requires service restart so it cannot create a
second simultaneous pool.

Admission precedes retained-state growth and deep projection copies. Semantic
state, immutable headers, pending model bindings, schemas and request options
use canonical encoded weight. Each cursor takes the exact Header length
from the validated Session value. Fact workspace admission covers temporary
model assembly during settlement. Buffer credit follows retained allocation capacity through clone, slice,
prepared-call and Store worker ownership. `LanguageRequest` exposes its messages by
immutable borrow. Each independent projection retains its full credit even
when it shares unchanged message blocks. Callers retaining a separate copy
admit that copy independently.
This accounts defined resources rather than RSS or allocator overhead; provider
private media/wire allocations and SQLite pages have their own limits.

The shared pool charges the byte difference when a credit grows or shrinks.
An empty credit and a resize to the current weight leave the pool untouched.
The limit accounts retained state and temporary work together. Fact admission
covers the old state, staged replacement and escaping overhead; projections cover
copied messages and normalization, and restore covers encoded input plus decoded
state. Conservative admission policy can refuse work before retained content alone reaches
the configured limit. Each request materialization uses one caller-owned
projection credit. Checkpoint reads reserve only the validated body length at the
Store allocation boundary; queueing and absent checkpoints reserve no bytes.
Restore refusal surfaces as `context.capacity` instead of triggering full-history
replay. Required requests and forced compaction fail on pressure; optional
maintenance and compaction decline with diagnostics. Custom builders receive the
same mandatory budget and keep admission with their allocations.

The Host-selected `maximum_bytes` is any positive host `usize`; no value disables
checked admission. There is no additional fixed ceiling because hosts must size
this shared pool for their chosen concurrency. API and durable-format byte limits
remain independent. A very large configured pool weakens operational protection;
the operator owns that choice, and this accounted-weight policy is not an RSS limit.

The current peak admission formulas use accounted retained fold weight `S`,
encoded Fact weight `F`, options weight `O`, Header weight `H`, and checkpoint
length `C`. Each cursor owns admission for the immutable Header shared with
`ModelContextState`. A composing builder can delegate this to its inner
cursor. Opening the default cursor reserves `2H` for the Header and system
message, then adjusts to `S`. Opening therefore needs `max(2H, S)`. An event
that only advances an existing source cursor stays at `S`. Both sequence
positions are already charged at their widest encoding. This includes Step
boundaries when the prompt already has its Header default. Applying a Fact
that changes retained content temporarily raises the fold's credit to
`3S + 8F`. A projection or request adds
`4S + O` while retaining the fold,
so it needs at least `5S + O` in an otherwise empty shared pool. Both expanded
and pruned requests apply the target's image policy before retaining the
exact final request weight. Restore reserves
`3C` for decoding in addition to the still-owned read buffer, existing cursor
and newly opened fold. Each simultaneous cursor retains its own credit.
At the 64 MiB checkpoint bound, the read buffer and
decode workspace alone need 256 MiB; simultaneous old/new cursor and Header
credits reduce concurrency further. Capacity refusal leaves the prior cursor
intact. A planned summary request holds credit for both its request and plan.
Callers must retain the request while holding that plan, until the plan is admitted
as a ModelIntent; moving or copying the plan alone does not carry Context credit.
Other cursors,
requests and diagnostics consume their own simultaneous credit. These are
operation headroom policies, not proven allocator bounds or fixed fractions of usable model context: the
32 MiB materialization limit and configured shared capacity are separate limits.
Idle folds retain `S`, not `3S`; only the current operation raises its own credit.
Pre-admission refusal leaves that fold usable, and release of another retained
owner immediately makes its credit available for retry. A growing buffer can
ask for spare capacity in the same reservation as its required growth. The pool
grants up to the preferred growth and leaves both the pool and the credit
unchanged if the minimum cannot fit. Executor claim failure
drops its local cursor rather than holding it indefinitely. The pool has no
automatic eviction, per-Session quota or fairness guarantee. Passing an individual
Fact/checkpoint size validator does not guarantee admission alongside other
owners. Two maximum-sized restores alone can consume the default 512 MiB pool
before Header/cursor credit; one maximum-sized Fact requests 288 MiB plus `3S`.
Deployments needing that concurrency must size the shared pool for simultaneous
operations. A smaller per-Session quota would reject additional legal workloads;
it cannot establish an allocation bound for the current encoded-weight policy.

Accounting reuses the immutable Fact's construction-proven encoded length and
caches immutable Header, pending model bindings and per-Turn metadata.
Restoring a semantic checkpoint validates its builder binding and recomputes all
retained message and Turn accounting; it skips the per-Fact ingestion admissions. A newly enabled semantic state
is accounted before the cursor is returned.
Each Turn holds its metadata charge alongside its retained messages. Ordinary
ingestion replaces that charge in the fold total. Each Tool batch holds its
encoded entry size. A change removes that size from the Turn's batch total and
queues the entry once for measurement. New batches join the queue without
rescanning earlier batches. Restore and compaction rebuild these charges from
their replacement records. Only the records enter a checkpoint.
Instruction replacement refreshes only the current Turn and earlier Turns whose
protected instruction coordinates changed; it does not reserialize unrelated
Tool batches. Installed summaries rebuild bounded metadata. Five encoded Turn
identity weights cover the Turn itself, its position and the source,
instruction and last-human indexes. A qualified key's weight
is the two validated ASCII identifier lengths plus its fixed JSON framing.
Semantic fragments and batches use measured canonical weights.

Step prompts, pending model bindings and image output change the fold's other
charges without remeasuring Turn metadata. Conversation settlement updates only
its Turn and the variable-length usage projection. Identity and
installed-summary weights remain cached separately; full recount remains the
restore/summary path and the deterministic accounting oracle.

Tool batch metadata retains typed spill references beside each settled call.
Notices are absent from the retained raw messages and their pruning budgets.
Projection renders their retrieval notice, and pruning redraws that notice from
the typed references after selecting text. It does not infer protected cache
identities from arbitrary Tool text. The checkpoint carries this metadata; older
checkpoints rebuild from canonical Facts. Semantic compaction preserves the
original Fact coordinates for source retrieval.

Auto review consumes source-attributed blocks before ordinary message merging.
It uses a separate [instruction summary](../auto-review/README.md). Neither
a conversation summary nor a model-visible Reference can authorize an action.
