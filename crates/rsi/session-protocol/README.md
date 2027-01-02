# rsi-session-protocol

Conversation history shows an [imported exchange](../../rsi-agent/session-protocol/README.md)
as a user row and its historical answer or omission notice. Both share
the source Fact. They have no model effect, rating target or usage. A
missing reply leaves only the user row. The optional `imported` value
is `question`, `answer`, `unfinished`, `template` or `empty`. Inherited
previews use the same provenance and the usual display window.

Chat import takes one normalized conversation and the chosen workspace ID.
The Host assigns a fresh Session ID for every successful request. The reply
identifies the durable Session and whether it joined the requested workspace.
A missing membership leaves it available through global navigation.
The service advertises per-archive selection, maximum title bytes, exchange count
and encoded request bytes only to the Host owner. The [Store](../../rsi-agent/store-protocol/README.md)
owns the atomic creation and chronology rules.

The preset view reports the active Agent preset and its editable predecessor.

The attached Session also exposes `plugin_records`, `read_plugin_record_segment`,
and `append_plugin_records` for the built-in `rsi.plugin-records` CAS domain.
Idle appends publish an unpublished draft on first write, verify `fact_anchor`
monotonicity against the durable Fact watermark, store segment bytes in Agent CAS,
and return the canonical `PluginRecordsAppendReceipt` (with idempotent
`DomainRequestId` deduplication).
A draft selection can rebind a blank Header. After publication, an owner may
select a generation under the observed control revision until the first Turn
begins. Published selections preserve the original Header and pending messages.

The Session panel observes the roster of background commands belonging to its
authenticated Session and immutable Header. Its initial snapshot includes
promoted and explicit background jobs, including retained terminal rows.
Attached foreground calls remain in the Turn status and preview surface. Hosts without Jobs omit this observation.
Later snapshots follow roster changes. Expanding a background row or a
running command opens a non-consuming output observation. A background
target identifies its exact job and origin. A foreground target identifies
the Turn and admitted Tool effect. The Host binds the current claim and
watches only that job. It delivers up to 8 KiB of the current retained
bytes per stream, wakes when output changes and drains the terminal sample.
Each observation starts with the complete tails. Later updates keep a
suffix of each previous tail and append only the new bytes. A zero keep
count replaces that tail, including after an overrun. The appended byte
ranges are absolute. The start of the displayed range is the appended
start minus the keep count. A positive displayed start means earlier
output was omitted. Each new subscription starts independently, including
when the same command becomes visible again. These cursors live only in
the observation. They never advance the model's reporting position. Collapsing the row releases
the observation. A quiet native command produces no output reads over the transport.
Stopping a published Session's work requires Host owner access. This applies to
exact Message and Turn cancellation, inbox and Session cancellation, stopping a
background command, and cancelling a Goal round. Pausing a Goal
prevents future rounds and lets admitted work settle. An unpublished draft can still clear its held inputs. Closing the panel or
losing the observation has no effect on the command.

`SessionInput::File` carries an immutable `FileRef`, never a caller-supplied host
path. The native Session adapter verifies that object through its configured
file reader before mailbox admission. Queuing, replay, forks and input
preparation retain the typed reference; uploading remains independently durable.

`SessionHandle::wait_idle` observes the Session's own whole driver quiescence,
including replacement waking work and activation cleanup. It ignores held draft,
paused and nonwaking input; completion is an idle observation, not an admission
lease or a particular message receipt.

`SessionDraftView` captures the Header, draft revision and ordered held command
inputs under the same draft lock. Inputs retain their assigned message IDs and
Command provenance and target the first Step without waking execution. Reading
this view neither publishes a Session nor consumes input. The complete batch
obeys the Agent command count and encoded-byte bounds. Publication keeps those
identities; preset replacement clears held inputs along with the prior baseline.

Authenticated ingress can enumerate the calling device's ready, unpublished
draft locations in the current Host generation. Preparing, expired, private,
published and other devices' drafts are absent. This view has the per-device
draft admission bound and does not enter the durable recent Session catalog.
Each draft carries the exact Workspace registration selected at creation.
Deleting and registering the same directory again does not transfer that draft.
Each row includes the count of completed turns retained by its immutable
inherited-history selection. A nonempty inherited conversation is distinct from
an empty unpublished draft; enumeration reads that count from the Header rather
than opening the source transcript. A `None` history selection has count zero.

A child can read its captured conversation prefix before or after publication.
Inherited pages use an ancestor interval and an exclusive source cursor. They
expose entered user content, readable conversation answers and tool results.
Each page visits up to 32 source Facts and groups human inputs by preparation.
Each text and reasoning preview retains up to 64 KiB, with an explicit
truncation flag. Exports preserve full selected messages. Ancestor coordinates
are read-only and never advance local observation cursors.

A claimed human entry retains its verbatim file references in content order,
including repeated names and IDs. It omits the file list when empty. The
visible text still labels each attachment inline. Plain prompt text excludes
those labels. Bracketed text is never an attachment reference. The display
projection does not grant access to the underlying files.

Every visible row carries its Turn and Fact sequence. A local model
reply also carries its Turn-scoped effect. An imported exchange's two
rows share one Fact and have distinct roles. Clients derive display keys
from these fields. Conversation history includes the sequence of the last conversation settlement in the scanned
window, even for an empty reply. Only the initial tail initializes live
reconciliation. Loading earlier pages never changes that watermark.

Conversation entries and the last terminal Turn retain typed identifiers
from the Session Facts. Their JSON forms are unchanged strings.

Tool results take their name, intent sequence, Program origin and historical
surface only from the matching Turn and effect in that Session. Entries
share the [completed result](../../rsi-tools/protocol/README.md) with their
source Fact and serialize it by value. An intent without a result can span
a page boundary. Its metadata expires at the
terminal Fact for that Turn. The projection takes the declarative title
and element list from the owned mount intent. The sandbox summary carries
the trimmed title or the surface ID. Neither summary exposes executable
source, props or action bindings.

For `ask_user` the intent's display metadata carries the one to three
question prompts in order. Each label uses at most 512 UTF-8 bytes,
ending with an ellipsis if shortened. Omit the list if a prompt is
missing or blank. Question choices, request identifiers and answers
are not copied into this metadata. Ordered text answers remain in the
Tool result. This projection adds no stored record.

Every Session handle reads the conversation projection from its owner.
A raw Fact page cannot supply the queue or a filtered scan cursor.
The latest page reports an open Turn from the same Store snapshot even
when no acceptance or visible entry fits. Earlier pages only describe
the scanned history and cannot replace the current activity state.
The latest conversation page carries pending Human queue slots and the pause
flag from its Store window. A slot retains its original order across edits.
Each slot includes its delivery `target` and optional `bound_turn_id`. A
`MessagePromoted` observation moves a steering slot to the next Turn and
clears the binding. Snapshots and live projections share the same routing.
These are pending inputs until the model-visible claim. A metadata-only page
does not expose a copy of any queued message body. The projected page's
optional `next_before_seq` is the earliest scanned Fact sequence when earlier
local Facts remain. Filtering every row still advances that cursor.
`earlier_turns` counts complete outline entries preceding the scanned range.
A one-based local Turn lookup returns its starting Fact sequence, a short
Human prompt and the final text-bearing answer after settlement. The prompt
prefix allows 256 characters so the client can recognize credentials across
the visible 50-character boundary. Answers allow 120 characters. Imported
exchanges occupy one position each. The preview excludes reasoning, Tool
results and injected context. Clients apply their normal prompt masking
before display. Missing text leaves the mark reachable by number.

A System row names a specific fact in that same window. Prepared system
sections, authored input context and non-human deliveries expose a disclosure,
with content read only on demand. A context notice names its input source
kind or the authored step inputs. Schedule commands and reservations, Goal
continuations, application metadata (schedule, Tool job, team, plugin, webhook
or GitHub webhook), and successful, failed or cancelled child activations
have distinct display kinds. Only recorded metadata contributes to this
classification. Unknown applications and continuations stay generic. Display
labels never confer authority. A notice carries neither a second copy of the
message nor paths, checksums or sender identities. An installed automatic compaction names
the settlement containing its summary. Plugin checkpoints and explicit
compaction settlements name their own fact. A manual command is independent
of a Turn. A token-limit marker belongs to the exact Step. A scheduled retry
carries its recorded number and delay on the visible attempt or on a
standalone row when the attempt produced no text. A retry conveys no final
Turn outcome. No prompt, summary or raw model stream is duplicated in the
conversation projection.

A single live Fact and the corresponding slice of a conversation page use
the same language attempt projection. Each conversation page retains one
`model_requests` summary per prepared
language effect in the scanned range, including silent Tool calls, retries
and paid context compactions. A page beginning at start or settlement
returns the observed part. Adjacent parts join by Turn and effect, with
no Turn for manual compaction. The earliest loaded stage supplies the
sequence and timestamp. Intent, start and settlement sequences stay
distinct. A request without an intent in view cannot fetch its envelope.
The settlement supplies the actual elapsed time, first nonempty output
offset, provider Usage, finish or safe failure, and scheduled retry if
present. No missing value is estimated. Request bodies stay in their
original Facts and are read through attached Session evidence, on demand.
An available evidence page includes `next_offset` only when another
page follows. It is the exclusive UTF-8 byte offset after the returned
text, so a client can continue without encoding displayed text again.

Conversation Tool entries and pending intents carry optional `tool_meta`
display fields selected from their intent. These include the task name,
message target, command or program description, skill name, or a file,
document input, search or Web target. They confer no access to that target. The projection leaves
program bodies, commands, task instructions and file contents in the
original intent. A pending intent carries `started` after its Tool
start in the scanned window. It is never a success receipt.

One finite `SessionHandle::recorded_tool` read pairs the exact Tool argument and result
source coordinates in one attached Session. Turn, effect and retained identity
must agree. Read-only consumers use the same coordinate check before
fetching the pair and the same typed identity comparison when joining it.
A matching pair conveys no permission to access the underlying workspace
or retrieve a URL. The initial generation covers its own append. Later generation
publications govern subsequent intents, carrying unchanged declarations
forward. A successful value is interpreted only against its declaration at
the intent. Opaque results, unavailable declarations, mismatches and Tool
errors keep their raw JSON. The read uses no current catalog, plugin execution
or new persistent state.

Each projected local entry includes its Fact timestamp. A Tool row uses the
result Fact, independent of the page containing its intent. This is a
settlement time. A Tool can overlap another operation.

For local Turn evidence the page carries the acceptance timestamp and the
terminal outcome when their Facts fall in the window. A normal completion
includes its recorded end time. Failure and partial failure include the
recorded category code. An owner may also receive a nonempty `diagnostic`
when the public error policy permits it. The Host supplies the reader class
at projection. Other readers' pages omit diagnostics from construction.
Authentication errors and credential-bearing messages never supply details.
Other outcomes carry just the classification. Retry notices carry the
terminal model error category. Readers can join adjacent pages without
replaying attempts or consulting wall time.

A surface can follow durable records, model prefixes, interactions, projections,
live Goal state, background jobs and Agent terminal openings through one
caller-scoped Session attachment. Each item
identifies its source. Durable replay resumes at the last delivered Fact and
control cursors. Model prefixes and replacement snapshots start from a fresh
baseline on reconnect. An unavailable optional source reports its own failure
while the other sources continue. Closing the attachment releases its observers.

An observation opened at cursor zero on a ready draft waits for publication.
It then delivers committed controls and Facts from the start. Discard or
expiry ends the observation and browsing the draft catalog preserves its
original idle deadline.

`SessionHandle::observe_draft` emits the current draft revision and coalesced
revision changes. A final `None` indicates publication; an already published
Session emits only `None`. Expiry, retirement and revoked access end with an
error. Observation does not retain draft activity or extend its idle deadline.
Subscribers register before reading the current state, so a concurrent command
or publication cannot be lost. This notification carries no Header, held-input
copy or domain projection; consumers capture their own view after a change.

`SessionHandle::retain_draft` gives an in-process Agent an opaque draft owner.
It prevents idle expiration without holding command activity, running a timer or
granting execution authority. Multiple owners share the same exact draft
generation. Releasing the last owner starts the ordinary idle grace period.
Explicit discard and service shutdown override owners; publication ends their
effect. A stale owner cannot retain or release a replacement draft with the same
Session ID. `DraftOwner::is_active` is an advisory lifetime check, not authority.
This Local-only capability is not serialized by Session API, like native terminal
attachment ownership. Ordinary observation remains non-owning.

The trusted ingress binds the authenticated `CallOrigin` to the Session
service with `SessionIngress::scoped`. Creation and reconciliation use
`SessionService::create` on that same caller-bound service. Origin stays
outside the creation request and its receipt.

`CreateSession.fork` optionally selects an authorized durable source and an exact
`ForkPoint` using the [branch cut rules](../../rsi-agent/session-protocol/README.md#branch-cuts).
A before point excludes the selected Turn without waiting for or interrupting it. Full, Last(n), and None produce an independent unpublished
draft in the same execution workspace. Retries bind the complete creation request;
first input publishes the captured Header and transformed baseline atomically.
The Session service refuses protected Session sources: read visibility alone
does not grant authority to create another executable owner of private state.

Session lifecycle admission distinguishes cancellable reads from hard source and
mutation owners. Closing checks for hard owners across the entire selection,
closes all admitted gates, then releases every gate lock before cancelling
readers. A woken reader can release its own or a sibling's activity immediately.
Read-to-source promotion uses the same gate lock, so either promotion wins
and maintenance reports Busy, or closing wins and promotion fails. Closing waits
for actual read guards to drain. Register before checking for remaining readers.
Only the last reader of a closed gate wakes drain waiters. A failed
pre-retirement attempt reopens a new epoch. Old handles never regain admission.
Durable retirement cannot reopen.
An open epoch may share a weak reference to its immutable published Header.
Closing discards the association before reopening can bind a new generation.
This reference grants no authority. The Session service still admits the
caller and its execution location on every attachment.
Recording acknowledged durable retirement is an infallible, idempotent transition
on the unique closing owner. Callers drain reads before Store admission; once the
Store commits, this transition cannot abandon another selected gate halfway through.
`SessionReadLease::is_retiring` checks the Session generation, service lifetime
and any protected View directly. Resource publication checks the same signals
that a pending read waits on. A read requires no background notification task.
An idle resource retains only `SessionReadFence`, the revocation and retirement
signals. It retains neither draft activity nor a lifecycle read count. Actual I/O
retains its fresh finite read lease until provider completion, even if its waiter
disappears.

`SubmitInput.content` is an immutable `ValidatedSessionInput`. Construction and
external decoding apply the same complete-input bounds before any provider,
Media or Store work. Direct text uses the Agent Turn text grammar. The sum
of image descriptors in one submission cannot exceed 64 MiB of image data. In-process consumers borrow the validated slice or consume
its blocks without repeating content validation. Its wire representation remains
the ordered input array. Media existence, captured-reference binding, execution
authority and durable admission are independently validated by their owners.

Direct input uses `NextTurn`, `Steer` or non-waking `NextStep` delivery with the
same content and attribution contract. `NextStep` accepts durable context without
starting a Turn or resuming a paused inbox. It carries no new-Turn model, effort
or sandbox overrides. The first accepted message publishes the Session, including
non-waking input; an empty draft stays unpublished. Publication also fixes its
Header and composition, so draft-only preset replacement ends at this boundary.
A held message survives Host
restart and is consumed at the next Step once separate waking work is admitted.
Its native message identity owns retry and withdrawal, independently of any
reusable presentation ID. Command-generated draft inputs retain their separate
atomic command publication contract.

Recent listing returns descending visible Session summaries and an optional opaque
`next` cursor. Each summary carries its Header, `last_activity_ms`,
`durable_fact_seq` and `durable_control_seq` from the same Store read snapshot.
The shared Store row is exposed as `SessionSummary`; its `cursor()` returns the
visible ordering position, not an authorized continuation. Visibility scanning
may combine several Store pages, so a response does not promise one global cut.
`has_more` means more scanning work exists, including hidden rows; clients
continue with `next` even when a page is empty. Cursors never expose skipped
identities. They belong to the actual principal and service generation, expire
after five minutes, and retain at most 128 cuts globally and eight per principal.
A continuation replaces its predecessor; exhaustion releases it. Capacity never
evicts another principal's cuts. Expired or foreign cursors require an explicit
refresh. Protection infrastructure errors propagate as unavailable; only known
authorization refusals hide rows.
`RecentSessionPage::validate` checks a decoded page against its requested cursor
and limit: strict descending visible order, exact continuation presence and
visible position, a fresh successor token, and activity no earlier than Header
creation. Empty scan pages may continue.

`SessionHandle::export` returns a finite read-only export stream. Its options,
bounded UTF-8 chunks and completion validation are shared by every application;
the [export contract](../session-export/README.md) owns artifact semantics.
Filename suggestions are single components: empty names, `.` and `..`, path
separators and line/NUL controls are rejected by the stream verifier.

`SessionService::activity` reads only the current generation's first 64 resident
identities and its 64 most recently opened/created identities, deduplicated. It
never discovers historical sessions, prepares a generation or retains a Session
handle. Routing identities retain their originating broker's grammar. An
[approval](../../rsi-approval/protocol/README.md) ID is opaque and may contain up
to 4 KiB, including a combined Turn and effect ID. A
[question](../../rsi-user-questions/protocol/README.md) ID is limited to 256
bytes without controls. Results carry the exact pending identities, a local
`u64` durable Fact watermark and current-owner running evidence. Each visible
root counts only running subagents from the same authorized cut. A hidden,
unknown or idle child contributes nothing. The attention
wire projection owns decimal encoding of its separate reading position. A durable open Turn without that
evidence is `Unknown`; a closed durable cut is `Idle`, not proof that all external
effects settled. Missing unpublished drafts are omitted. Truncation is explicit.
At most two collections run concurrently. Callers wait in arrival order within
the same 30-second deadline that covers collection. Each nonempty authorized selection reads only the brokers' live routing tuples.
It selects up to 32 per Session, approvals first, and reports any overflow.
No question body, review or interaction snapshot reservation is needed.
Publication rechecks caller access and the live protection leases.
The [Session implementation](../session/README.md) owns the batched Store reads.
`visible_activity_sessions` filters up to 64 distinct reminder identities
in ascending Session ID order. It preserves that order, checks current access
without opening Sessions and accepts an empty selection.

`SessionDraftControl` is a Local-only lifetime capability. It explicitly expires
one completed, inactive, unpublished draft and releases its generation pin.
Missing or published drafts return NotDraft; construction or active operations
return Busy. It neither deletes durable history nor cancels execution, and is
not exported as a remote Session operation.

Reference capture freezes a durable source Session's bounded conversation text
for this target's actual Header before send. SessionInput::Reference carries the
returned Agent-owned FrozenReference unchanged. Submit verifies the complete CAS
envelope and original-target binding; an exact retry never recaptures the source.

`SessionHandle::peek_job` is a required read-only current-claim operation. A
Session API client generation admits at most two in-flight peeks and four starts
per second. The server independently bounds concurrent peeks to two; it does not
enforce a per-connection polling interval. Replies are bounded to 64 KiB.
Reads are cancelled with their Session lease. Consumers
retain at most one focused job and 256 KiB of preview data, cancel on close or
session switch, and use durable results when the process-local source is gone.

`SessionError::SetupRequired` identifies missing configuration when creating a
new Session. It is distinct from invalid settings, Store failures and API errors.
Its diagnostic names the configuration field; each application supplies its own
setup entry points rather than embedding terminal commands in the shared error.
Attaching durable Sessions keeps their frozen settings and needs no global default.


The optional current-Turn Jobs status read binds a caller-selected active Turn
to this handle's Session. It returns at most 32 summaries / 64 KiB
encoded per page and retains that page's bytes through its final clone. One
adapter or decoder uses a separate 64 MiB pool; local capture reserves 8 MiB
before sampling the bounded Jobs list, and wire decode reserves 64 KiB before
materializing a page. The view cannot acquire scopes or read/report/kill jobs.
The exclusive job-id cursor is lexicographic and scoped to that live Turn.
Independent pages may observe different status instants and tombstone eviction;
callers discard pages after the active Turn changes. Unavailable claims are not
read from durable history.

The optional Goal capability exposes explicit `control_goal`, current
`goal_status`, and coalesced `observe_goal` on the attached Session. Controls bind
an immutable command request identity and expected revision. Explicit completion
uses the controller so that the same operation stops future rounds. A device
may submit an owner completion only with the Host owner credential. Ordinary
Session handles reject claimed plugin attribution from both local UI and remote
operators. The trusted Host application uses the process-local
`control_application_goal` entry point for its external plugin caller. A plugin's
explicit block uses the same entry point and carries its own code and message.
Before the first
durable edit to a fresh session an owner application may call
`prepare_application_commands` to publish the existing draft baseline and
obtain its canonical command revision. Ordinary discovery is read-only.
Live state is a
bounded process-local observation, separate from the pure durable Goal projection.
History, status, projection and receipt reads never arm a Goal. An absent Host
controller is reported as unavailable instead of inferring execution from state.

This library owns the standard product's transport-independent Session
contracts and bounded retained observation values. `SessionService` creates, attaches, and lists sessions;
`SessionHandle` hides Agent draft tokens, Kernel admission, Store cursors,
routing checks and approval-control
plumbing behind durable message submission, history, observation,
cancellation, direct image generation, and approval operations.

Session handles expose command discovery, invocation and receipt lookup through
the Agent-owned bounded command DTOs. Fresh handles use the actual draft payload;
durable handles obtain Kernel-issued command authority only for that operation.
The Host owner executes catalogued slash commands and manual compaction in
drafts and published Sessions. Paired devices can discover the command catalog
and read existing receipts. Model selection has a separate typed request that
uses the model contribution's canonical command receipt. A picker read pairs
the selection with its predecessor from the same draft or durable snapshot.
It describes the route's current availability independently of usage history.
Goal controls and
other dedicated operations retain their own authority.

A trusted application acting for the Host owner can request a summary of a
specific retained interval in an open Turn. The Session handle chooses the
current model and delegates the observed interval to the active executor.

Draft commands and first publication share mutation admission. Concurrent exact
draft requests join one service-owned callback, with a 30-second deadline and
64 distinct in-flight mutations, shared with preset preparation, per Session
service. Retirement cancels draft
callbacks, and a published or expired draft cannot accept their late results.
`discard_draft_inputs` withdraws up to 64 selected command MessageIds from an
unpublished draft and returns its atomic snapshot. It never publishes the draft.
The snapshot holds only next-Step messages, in their original order and with
unchanged [command identities](../../rsi-agent/session-protocol/README.md).
Retries are idempotent by message identity, so no new operation ledger or revision
precondition is needed. A concurrent first publication wins the same state lock;
the draft-only operation then returns NotFound and the caller must recapture the
published inbox before using ordinary queue withdrawal.
Durable commands retain the Kernel's canonical receipt semantics. Unknown
outcomes preserve the typed request identity for explicit query; no adapter
automatically repeats a callback.

Opening a conversation in a registered Workspace selects its most recently active
visible, unarchived ordinary member that has yet to start a Turn. An explicit
preset selects a matching member. When using the Host default, only the owner
can change a candidate's preset. A paired creator can always choose the initial
preset of a fresh conversation. If no member qualifies, the Host saves the new
Header and enrolls it in the Workspace before returning. Unsent text and images
retain their browser ownership. Exact-ID draft creation and history forks keep
their own admission semantics.

Draft snapshots atomically expose the current Header and mutation revision. Preset
selection prepares a complete replacement outside mutation admission, then applies
it only to the same still-unpublished draft at the expected revision. Preparation
has a 30-second deadline and stops with the service. Success resets domain defaults
and advances the revision; failure preserves the existing Header, pin and values.
Publication and expiry reject late selection results. A transport failure leaves
the caller to reattach and inspect the current draft; selection is not replayed
automatically. Creation input remains the original lease identity after a switch.

`observe_projections` returns a complete initial extension snapshot, then
coalesced replacements derived at one draft revision or durable Fact/control
cut. Each snapshot binds its Session, Header fingerprint and captured generation.
The subscription retains that Header binding: a preset change ends it, requiring
reattach and a new subscription. Same-preset draft revisions and publication may
continue. Neither durable watermark may regress. A rebuild, rejection or
its clearance is observable even when both watermarks hold steady. Such a
change leaves the command revision intact. Individual producer failures
remain entries and do not affect core history.

Projection snapshots use a separate 64 MiB canonical-byte retention pool per
Session service or client decoder. Native capture reserves 7 MiB before copying
the bounded Header/domain inputs and computing at most 5 MiB of output; completed
snapshots retain only their exact encoded charge until their last clone drops.
This bounds canonical payload ownership, not allocator RSS or arbitrary native
plugin allocation. Decoders reserve before decoding and transfer that lease
before releasing transport bytes. Capture is cancelled on drop or service
retirement and bounded by 30 seconds. Idle subscriptions hold no draft activity
lease or composition pin, so observing cannot prevent expiry. Changes subscribe
before capture; no periodic polling or Fact replay is needed.

Creation, input, receipt and page values have closed Serde representations.
They describe domain API values, not a new durable Session or Store format.

All three observation streams use `SessionError` for opening and item failures.
A stale native handle or a stopped native service rejects model, goal and
projection observations with `ShuttingDown` before subscribing. When
retirement interrupts an open stream, the next poll reports `ShuttingDown`
once, followed by EOF.
The Fact/control stream retains the Agent's typed payload without adopting its
service error type. API-backed capabilities retain common transport failures in `SessionError::Api`.
Authentication, capacity and uncertain outcomes are not converted into domain
rejections. A message's caller-owned identity remains the reconciliation key.

Model enumeration belongs to AI's independent `LanguageModelsContract`.
`SessionHandle::read_message` reads the
immutable acceptance body at a positive `accepted_control_seq` and requires
that exact control record to be `MessageAccepted` for the requested message.
It uses the existing Store control log, without a second body index or replay
subscription. A stale or mismatched identity is not a neighboring record;
claiming or withdrawing the message does not change its acceptance body.

Attachment is a durable-data operation: it reads the Store Header and builds a
handle without resolving the current preset generation, Language/Image route,
filesystem state, or Workspace registry. Those execution dependencies are
prepared only by the selected operation. Draft creation takes a registered `WorkspaceId`. Its owned preparation resolves
that exact registration into the canonical-cwd Header, rejects an identity already present in the
durable Store and pins its preset. It neither probes the filesystem nor registers
a Workspace or requires the default Language route. Clients register or select a
Workspace through its independent capability before creating a Session.

`AgentSettingsSource` reads a fallible current Settings snapshot for each new
draft. The returned Header freezes that value. Later Settings changes affect
only new drafts. A stale or unavailable Settings registration fails creation.
Attached Headers never read current defaults.

Before a draft is needed, `current_policy` returns the sandbox and approval
policy of that same Settings snapshot. It has the same setup and registration
requirements as `current`. This lets a Workspace schedule freeze its ceiling,
the terminal picker list shells and ingress check its limit without preparing
prompt or model data. Creation still reads the complete current defaults and
ingress checks the resulting Header before submission.

The caller allocates the Session identity before creation and retains
the complete request for retries. During one live draft lease, identical
input shares one creation and composition pin; changing that input
for the same identity returns `DraftConflict`. Published identities still
require attach rather than create.

Trusted ingress can reserve a shared blank for a caller that owns its new
identity. This exclusive claim rejects an existing or in-progress draft,
including an identical request. Workbench callers that explicitly request an
existing blank can still join its preparation. If no lifecycle slot is
available, creation returns `Capacity` without registering a shared blank.

The Session service owns at most 1,024 Creating/Ready drafts across every
adapter. Creation reserves its slot before Workspace lookup, Settings or preset preparation.
The same owner limits each authenticated device to 64 Creating/Ready drafts.
`SessionIngressContract` accepts the trusted call origin at the server boundary;
application clients receive only `SessionContract`. `SessionTurnIngressContract`
exposes the narrowest Session-owned seam for operator-admitted external ingress routes
(`CallOrigin::Ingress`), enforcing registered local workspace containment, optional
preset binding, and non-`DangerFullAccess` effective sandbox policy directly at the
Session owner without tunneling through general API dispatch. Origin is not creation input
and cannot be supplied through JSON. The first creator owns the device or ingress charge;
an identical retry from any client shares that lease before checking new-draft
capacity. Publication, failed preparation and expiry release the charge together
with the draft. Local callers share the global bound without a device charge.
At capacity, expired slots are reclaimed first. An unused shared blank can
then give up its preparation slot. Its
catalog Header stays available for the next attachment. A live handle, retained
owner, in-flight operation, changed draft revision or pending reference keeps
the preparation. A full device can reclaim only its own slots.
The directory also signals revisions and first publication of a shared blank to
callers who can see it. Observing these changes does not retain the preparation.
If the observer falls behind, it rechecks the shared blanks it is observing.
An identical live retry does not repeat those reads, even if the registration
is subsequently removed; a new draft with that unknown WorkspaceId fails.
Dropping a create waiter does not cancel its service-owned preparation. Creating
drafts have a one-hour absolute preparation deadline; timeout drops preparation,
fails its waiters and releases capacity. Idle Ready drafts expire after one hour.
An active operation prevents idle expiry until it finishes. Completing ordinary
work or dropping the last retained owner starts a fresh idle hour. Catalog
inspection and observation never renew it. Targeted lookup expires only that
identity. A one-minute service sweep reclaims all idle expired pins.
Expired local handle clones cannot retain a pin or revive a draft. A successful
durable publication releases the slot. If the Store instead proves that the
identity belongs to a different Header, the old draft expires and cannot
silently resume that other Session. Retirement cancels preparation, stops
admission and releases unpublished pins. Restart and expiry do not recover a
previous generation pin from the idempotency identity.

Message submission validates its effective Language route, verifies each already
uploaded canonical `MediaRef` through Media, and registers the canonical
Workspace after resume preparation. Upload is an independent durable Media
operation. A later Message rejection, cancellation or uncertain outcome does
not delete an uploaded object: another Session may already reference it. Clients
retain the exact references with their retryable Message body. Cross-service
reference tracking and garbage collection are outside this contract. It durably returns a Message receipt, not a speculative
Turn identity: claim creates the Turn and Step later. Direct Image generation
is a separate operation and validates only its Image route. A fresh handle
serializes its first durable publication so exactly one generation pin wins;
once attached, independent submissions release the handle state lock before
resume preparation and backend I/O.

Native execution, filesystem access and draft preparation belong to the
[Session implementation](../session/README.md). Wire adapters consume these
contracts directly; protocol consumers do not link the native implementation.

A successful submit is a durable receipt containing the exact message identity,
its acceptance control cursor, and the durable Fact tail observed when the
receipt was produced. The caller supplies `MessageId`; retrying
the same canonical Header and request is idempotent, while reusing the identity
for different input is a typed message conflict. The indexed message-status
operation and the reconnectable control stream both expose the later claim,
including its created Turn identity and model-visible Fact cursor. Session
observation takes independent control and Fact cursors and never infers one
stream's position from the other.

History is bounded. A missing backward cursor selects one page ending at the
durable tail, and returned Facts are always ascending. The page carries the
control watermark from that same read for clients resuming observation. The Session
interface exposes the Store page directly. Durable Facts and
Agent-control records are the historical authority; subscriptions are
reconnectable. Approval listing, observation, holds and answers use the
durable subtree rooted at the attached Session. A parent can handle its
children's requests. Attaching to a child excludes its ancestors and siblings.

Human ingress carries immutable `NextTurn` or `Steer` intent; the Kernel alone
resolves its current route. Applications set `SubmitInput.origin` to
`application` for unattended work. Interactive submissions default to `user`.
`SubmitInput.attribution` optionally preserves the
application's original message ID and source under the
[Agent attribution contract](../../rsi-agent/session-protocol/README.md).
The caller still supplies an independent native `MessageId` for idempotency.
Attribution survives first draft publication, queue acceptance and consumption;
it does not select scheduling or grant execution authority.
For membership and activity, `agent_subtree` captures the root status and
ordered descendants in one Store snapshot. It has the same membership,
lineage and activity guarantees as the tree in `inspect`. Both reads require
a durable Session. An unpublished draft has no durable tree.

Read-only inspection captures Header, durable Fact
and control cursors, bounded mailbox state, and the Agent tree in one Store
snapshot. An attaching client inspects, reads history at the captured Fact
boundary, then observes with both captured cursors across subsequent Turns.
Live approvals and questions use the [waiting envelope](../../rsi-user-questions/protocol/README.md).
The envelope contributes to the retained byte count. A hold follows the same
routing and mutation admission as an answer. Questions require exact root
ownership.

Only the Host owner can request an answer with a saved decision. Address
the Session that owns the prepared Tool, even when reviewing it from an
ancestor. Bind the request to the live approval ID and prepared digest.
Admit the owning Session before accepting the answer and retain its
activity through the rule command. A retiring Session or an expired draft
cannot settle a live review.
An absent, expired, previously answered or replaced request cannot save
a rule. The review must offer `can_remember`.

The first accepted answer settles independently. The Session submits the
[exact rule](../../rsi-agent/permission/README.md#decisions-for-prepared-calls)
using the accepted review, the caller's command identity and the supplied
durable predecessor. The waiter can resume after this attempt. A competing
commit still defeats the save. The reply distinguishes an unavailable answer
from an accepted one with a saved, stale, failed or uncertain rule. After
an uncertain write or lost reply, consult that Session's original command
receipt. Never replay a save against a newer revision or infer from a missing
receipt that the answer failed.

`observe_interactions` produces one complete initial snapshot of subtree approvals
and this root's questions, followed by coalesced scoped changes. Each reconnect
gets a fresh baseline. The observer orders the bounded tree once in
`ApprovalSessions` and shares those identities with its watch and reads until
membership changes. A refresh releases the old subscription before arming the
new one and reading its baseline, so it needs no spare subscription slot.
This selection never authorizes a hold or answer. An empty baseline is a shared value with no retained
payload charge. After the baseline, the stream emits an empty snapshot only
when it clears previously pending interactions. It follows tree membership even
while empty. Each nonempty snapshot retains its share of one 64 MiB application
budget until the last clone drops. Concurrent local readers
take turns collecting from the brokers. Each reserves room for at most 16 MiB
of approvals, 256 questions of at most 64 KiB, one owner-only response prompt of at most 64 KiB, and JSON framing before collection.
Standalone and combined approval lists enforce the same count, byte and
(Session, request) uniqueness checks. After collection the snapshot's exact
charge combines [immutable approval lengths](../../rsi-approval/protocol/README.md),
[immutable question lengths](../../rsi-user-questions/protocol/README.md),
the [admitted response size](../../rsi-agent/turn-protocol/README.md)
and compact array and object framing. It counts each included request even
when another snapshot shares its contents. If retained
snapshots leave insufficient room for admission, the caller receives typed
Capacity. Snapshot counts are bounded independently at 1,024 approvals and
256 questions.
The stream
subscribes to root/tree membership before validation, then broker changes before
collection. It holds identities and live services, never a Fresh composition pin;
a draft yields an empty baseline and follows its durable publication. No periodic
Header validation or per-Session polling is needed. Approval answers carry an
explicit owning Session identity. The adapter checks its membership in the
current durable subtree once and dispatches the exact (Session, approval id) tuple.
Durable Headers and parent links are immutable, and tree membership only grows;
there is no removal or reparenting between validation and answer dispatch.
Identical ids in sibling Sessions remain independent. Question answers return live receipt acceptance, not a durable Tool
result acknowledgment.
Both question operations preserve broker shutdown and capacity as typed Session
errors; malformed or conflicting answers remain invalid operations.

Completed text and command-output reads belong to Spill's `SpillReaderContract`.
Clients inject that read-only capability independently of Session. An output
identity and raw byte cursor suffice; attaching a Session is not a prerequisite
for a read. The cache remains independent of durable Session history.

`SessionReadContract` is a trusted server-side Local capability for finite
workspace reads. Wire adapters and bound UI sources supply the Session ID
and receive its current Header in a non-cloneable `SessionReadLease`. Handles, draft views and finite
leases share their captured immutable Header. A draft preset change installs
a new Header for subsequent reads. Admission receives the actual
trusted ingress `CallOrigin` and checks its current execution-location access;
the lease keeps an unpublished
draft active only for the admitted read and exposes the Session service's
retirement signal. Consumers retain it until their finite operation completes;
they never put it in idle file tokens or UI subscriptions. Every new read
reacquires it, so expired drafts and revoked location access are rejected before
filesystem work. The lease establishes
current Session correlation and lifetime, not API authentication, model Tool
policy or permission to promote file content into instructions.

For work that needs the current policy, `SessionReads::acquire_with_permission`
returns the authorized Header lease with the same Session's draft selection
or committed permission. An absent selection uses the Header defaults.
Providers without this capability must decline the read.

For operator file changes, `SessionReads::acquire_for_workspace_write`
returns a lease only when the current Session policy permits workspace writes.
A read-only provider returns no lease. Draft selections and the latest
committed permission override the frozen default within delegated limits.
Admission applies to one operation. Revocation and retirement still govern
the lifetime of that operation. Plain reads never require a policy lookup.

`tree_metrics(refresh)` explicitly reads the current Session and up to 255 descendants
without execution. It returns membership completeness, the root membership control
cursor, each member's optional captured Fact watermark and reduced cursor, and
checked totals. Cuts are per member, not simultaneous. `refresh` starts a new
cycle only after completion; an active cycle keeps its frozen roster and cuts.
While `complete` is false, call `tree_metrics(false)` again to advance the same
cycle. `complete: true` covers only the included roster: if `membership_complete`
is false, totals remain partial even after reading finishes. Repeated calls do
not page in omitted descendants, and refresh does not increase the roster limit.
The API operation is version 1 with a 256 KiB reply bound.

`metrics` reads a bounded forward reduction at a fixed Fact watermark. Each
reply reports its cursor and whether that watermark is complete. Repeated reads
continue the current cut before advancing to a newer one. Session totals exclude
child and inherited attempts. The optional `last_context.composition`
records `system`, `tools` and `messages` as byte lengths, without request
text. This operation neither observes live executions nor changes Session
state. [Conversation](../conversation/README.md) owns the reducer.
Session owns acquisition and bounded cache policy.

## Live Session terminals

Before choosing a Session, an authorized caller can preview the manual
shells available for a registered Workspace. The list contains the same
shell identifiers and labels as a fresh Session on that target, default
first. Discovery uses the current terminal sandbox policy and returns no
executable paths, arguments, directories or live bindings. It creates no
draft, attachment or process. A preview grants no launch authority.
An explicit launch uses the selected Session's actual location and
policy and resolves the requested identifier again.

A trusted local Agent holds an exclusive controller lease from the
[Session service](../session/README.md). Clients can take control and
explicitly return it through `HandBack`. The `agent` role is reserved.
Manual operations cannot select it as their own attachment. The process
stays alive when the lease is dropped.

A create carries a caller-generated key of 1–128 ASCII letters, digits,
hyphens or underscores. Its scope is the service generation, Session and
caller identity. Repeating an open key with the same initial dimensions
returns its original attachment receipt. Different dimensions conflict.
A caller can close by creation key before it receives a terminal ID.
Close retires the key immediately, including before creation. A shell allocated
after close is cleaned up before close returns. The original and duplicate
creates cannot claim that shell and receive `TerminalKeyRetired`. Later creates
reject the key without waiting for the pending allocation.
Repeated closes succeed, and failed cleanup can be retried by the same key.
Creating with a closed or exited key returns `TerminalKeyRetired`. The service retains
up to 8192 creation keys per generation, including closed keys.
The terminal catalog reports the Session's execution location, actual terminal
OS sandbox policy, discovered target shell options (default shell first,
deduplicated case-insensitively without `.exe`), selected default shell, and
live bindings for the requesting caller. Each binding joins its original
creation key, selected shell ID, and optional trimmed user title (1–120
non-control characters) to the current terminal status, including size and
controller epoch. This lets a reconnected application rediscover shells without
allocating one. A displayed Session can request opening notices for the
caller's live Agent shells over the same surface. The initial nonempty set
and subsequent openings carry the creation key, shell ID, title and terminal
ID only. The client attaches by terminal ID for current status and output.
Notices can repeat after reconnect or coalesce around simultaneous opens.
They confer no controller rights.
An in-process consumer can borrow an attachment for the lifetime of its
request. Dropping that capability releases only its issued attachment, even
after revocation. The process survives until an explicit terminal close or
generation retirement.
A retained view can wait for a creation binding to disappear without
acquiring a writer or an output follower. Native close and generation
retirement wake waiters.

The first manual `Request::Create` on a fresh Session publishes its baseline
before shell launch. This does not start a Turn. Merely viewing the catalog or
requesting an unavailable shell leaves the draft unpublished.
The Session creates local Windows terminals (PowerShell, `pwsh`, `cmd`,
or Git Bash when installed) with current-user permissions, separately from Agent
sandbox settings. Actual terminal permissions are returned in status and catalog
metadata. Local Linux/Unix terminals (Bash default plus installed `zsh`, `fish`,
or `sh`) and SSH Bash terminals require the frozen ReadOnly or WorkspaceWrite
Bubblewrap policy and canonical workspace. Unsupported
platforms/backends and unrestricted Bash return TerminalUnavailable.
The product discovers and authorizes the finite shell catalog and terminal
policy; `Request::Create` may select an optional verified `shell` ID or exact
discovered program path from that catalog and an optional initial `title`, while
rejecting arbitrary unverified executables, environments, or policies.
Validation borrows the trimmed title. The Session owner stores that title
only with the live terminal binding.
`Request::Rename` updates a live binding's title (1–120 trimmed characters) for
the owning caller. A service generation
retains at most 256 Session scopes, each with the bounds and controller/receipt
protocol owned by [PTY](../../rsi-pty/README.md). Pane detach and Kernel eviction
leave these scopes alive; explicit close, service retirement and Host stop reap
them. Live IDs do not survive restart.

Requests address the Session by ID. Output uses
finite 16 KiB UTF-8 pages on a separate API data operation, independent of
transcript acknowledgement. Terminal control has its own bounded operation.
Input is at most 64 KiB of exact bytes: accepted-prefix receipts permit safe
continuation even if a native write splits a UTF-8 character. Unknown input
receipts require querying the original epoch/sequence; they never permit replay.

Queue editing delegates `mutate_queue` and `queue_mutation_status` through the
Session handle and its authenticated API. The [Turn contract](../../rsi-agent/turn-protocol/README.md#queue-mutation)
owns pending-only eligibility, exact predecessor/Turn binding and durable retry
semantics. Session adapters retain the immutable Header and validate reference
content at their normal owning boundary before dispatch. ACP retains request
cancellation and does not expose queue editing. The `:steer` command continues to
submit new input with its existing idle fallback.

A trusted owner application can acquire the [idle driver reservation](../../rsi-agent/turn-protocol/README.md#queue-mutation)
for an attached Session, including a blank draft. The same reservation governs
input from attached Web, terminal and application clients.

`SessionService::read_summary` reads one durable Session's Header, activity time
and Fact/control watermarks from one Store metadata snapshot, without attaching,
creating a handle, touching activity or loading transcript. It returns the same
`SessionSummary` used by recent listings. Unpublished drafts and retired Sessions
are absent. The authenticated `session/read-summary` v1 operation validates the
echoed identity and activity timestamp; narrowed Session contribution clients
do not gain this deployment-wide operation. Each call reads a fresh snapshot
under the caller's current protection and execution-location authority.

Every Session transport implements queue mutation and receipt lookup explicitly.
`SessionHandle::mutate_queue` takes the [frozen edit](../../rsi-agent/session-protocol/README.md)
through local admission and binds success to the full request.
The Kernel creates this receipt and the remote adapter verifies the wire
reply. The transport validates a lookup result against the operation ID
and the receipt's shape. Its caller compares that receipt against the
frozen edit before accepting it.

`SessionSourceContract` is a server-only capability bound to one actual Session
UI target and authenticated origin. Each acquisition returns its current Header,
finite read lifetime and exact live execution lease. It checks the Header location
against the lease and cannot be reconstructed from browser coordinates. Source
workers retain the acquired lifetime through actual completion; retirement cancels
subsequent work. Ordinary wire Session clients do not implement this capability.

The Team task read takes 1–16 pairs of nonzero 32-bit task IDs and revisions
from the [Team projection](../../rsi-agent/team/README.md). It returns a
nonempty ordered prefix of descriptions from one snapshot. A draft, child,
absent or disabled board, missing task or changed revision returns null in
each affected position. Continue with the unreturned suffix if the next
description would exceed the reply limit.
This finite read ends on retirement. It carries no Tool or mutation authority.

Recent cursor positions require a nonzero creation timestamp and a canonical
Session ID before any client dispatch.

Recent continuations expire before further reads. Retiring a completed final
page removes its admitted cut without rechecking TTL; a cleanup step cannot
discard an otherwise authorized result merely because the scan crossed expiry.

Session maintenance takes an exact sorted selection with Header fingerprints and
Fact/control watermarks. Preview is advisory; purge rechecks ordinary mutation
location authority, refuses product-owned Sessions and retains live-owner locks
before cancelling soft readers. One shared 30-second deadline bounds draining the
entire selected group. The host drains actual read work before recording
durable retirement. Unknown cleanup, ownership or commit outcomes never authorize
reopening an old generation. Retrying uses the original operation identity and
selection; status authorizes against the original execution-location bindings even after purge.
Protected Headers are refused before those bindings are admitted. `Busy` names only
a selected Session observed to own live work; un-attributable admission contention
returns `Capacity`. Kernel reservations are retained across the whole selection.
Known pre-admission Store refusals release closing ownership and permit a new
attachment epoch; Capacity must not permanently retire a Session without a tombstone.
After an uncertain admission returns, an authoritative binding read may prove
absence and release the closing owners for a fresh epoch. Failed reconciliation
retains those owners until status or a subsequent purge can establish the result.
One call advances at most one Store batch; no recursive child expansion or CAS
collection is implicit. Incoming source IDs are disclosed only after Header protection and execution-location
admission succeed for the current caller.

Agent-CAS maintenance is a separate local-Host administrative operation: bounded
preview, collection of one exact hash/length/publication generation, and pure receipt
query. Device-scoped callers are rejected; Session purge never implies CAS collection.
An uncertain maintenance mutation returns `MaintenanceOutcomeUnknown` with its
operation kind and original identity; clients reconcile through that kind's status
endpoint and retain the same request for any retry. Local I/O failures after mutation
dispatch cannot establish that no commit occurred. Navigation and Spill
status independently observe absence; only explicit purge retries perform cleanup.
The receipt carries `store`, `navigation` and `spill`; cleanup failures do not
reclassify a completed canonical deletion.

Goal snapshots hold cancellable read ownership. Arm/retain-for-settlement
and initial-round reservation hold hard ownership because they create live
continuation authority or commit work.

A caller-bound directory subscription precedes its first catalog read. It invalidates that read on Kernel publication or admitted Session retirement, draft membership changes, or a change in visibility. Each new read uses current authority. Standard providers expose process-local visibility generations. A change to any grant can wake the shared observer. A provider without a generation requires periodic reconciliation.

An image submission may retain publisher presentation metadata alongside its verified Media reference. The optional display name and original dimensions travel with the message through draft promotion and subsequent replay.
The Host automation catalog pages through Sessions with edited Schedule state,
including closed Sessions. It reads canonical reminder data without attaching
the Session or creating an execution lease. Each published group is bound to a
currently visible execution location and an authorized Header. Its public cursor
is scoped to the catalog and caller. Background observation consumes no public
continuation slots and does not depend on their expiry.
Where no visible task exists, a delivery hold alone cannot affect this
catalog. Observation still follows Schedule edits and visibility changes.
Active, paused and consumed reminders are
included. Each group reports whether its target Session is archived under the
current navigation owner. Without that owner, the target is eligible for delivery.
Deleted tasks disappear from the catalog. An unsettled occurrence identifies its
reminder so the manager can disable edits while its delivery is outstanding.
The catalog includes the fresh-Session interval and latest receipt.
Deleting one linked task requires its complete reviewed rule from this
catalog. A changed rule conflicts, a missing one returns false, and changes
to other tasks, conversation activity and transient delivery holds do not
invalidate the selection.
An explicit history read returns at most 20 receipts newest first for one
visible reminder. Inactive cleanup selects ended reminders by ID, grouped by visible
Session, with one atomic publication per source. A paused, pending or changed selection cannot be removed.
An active observer subscribes before its initial read and rechecks caller
visibility on domain edits, retirement, archive and policy changes. It retains a digest
per page of visible nonempty groups. Identical visible content emits no frames.

`SessionHandle::observe_terminal_output` opens one persistent output stream for a
`terminal::Request::Operate { operation: Read { .. } }` attachment, advancing the
stream cursor and epoch across consecutive `OutputPage` items until the terminal
exits and drains empty. Remote and local-IPC API clients implement this over a
single `terminal-output` subscription. Each received page must match the
[PTY read coordinates](../../rsi-pty/protocol/README.md) left by its predecessor.

`SessionReads::acquire_file` issues the immutable location- and object-bound
read grant. Its lease covers access through the last delivered page. Revoking
the lease cancels the operation, including reads suspended on a remote host.

The owner projects [branch cuts](../../rsi-agent/session-protocol/README.md#branch-cuts)
and pages review badges by source Fact. It matches the last review before
a direct Tool intent by model effect, including across the page boundary.
The decision travels with the intent or settled row. A nested Tool keeps its
own Program attribution. A pre-start Auto rejection projects the recorded
failure, reason and selected Tool display metadata directly. It creates no
intent or mounted surface. A failed Turn carries a safe reason.
Authentication, credential and private provider diagnostics are redacted on
the Host before projection. The mode catalog reports Auto only while the
review service is available. A response fallback settles the whole named
batch once. It has no save or remember operation.

The surface observation carries has_imported_exchange from the kernel's durable projection cut, independent of the loaded conversation page.
