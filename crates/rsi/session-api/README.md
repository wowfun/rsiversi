# rsi-session-api

Version 90 requires a matching Web interface. Programs are foreground Tool calls.
History and normal Tool settlement carry their results.

Credential-scoped `chat-import-limits` v1 takes null and returns the
[import limits](../session-protocol/README.md) or null for a non-owner.
`import-chat` v1 is a credential-scoped Data mutation with the same ownership
check. One normalized conversation fits a single language request's byte
ceiling and the Store's atomic Fact count. Only the local operator and
the actual managed owner credential qualify. A paired device, including
one with configuration access, and a Session-scoped plugin cannot import.
The Host receives no archive, filesystem path or external execution target.

The credential-scoped `workspace-conversation` mutation opens an eligible
member or creates a shared blank in the named registration. It returns the
chosen Header so the client can address the actual Session in its next request.

The credential-scoped `workspace-shells` v1 Data read accepts a registered
Workspace ID and returns the [manual shell choices](../session-protocol/README.md#live-session-terminals)
for a new Session there. Session-targeted clients cannot address this read.

`surface-observe` v11 follows one attached conversation. The request
has one input key. `records` takes a SurfaceView (source mask and cursor)
and returns complete observations. `chat` takes an ObservationCursor
and follows History, Model and Interactions. Chat may receive a history
item of kind `model_settled` in place of a repeated conversation
settlement. It contains the durable
`request` summary for that Fact and `durable_fact_seq`. The request's
`seq` and `settled_seq` are the same. This frame is allowed only after
the connection has delivered every event of that exact attempt and its
commit marker naming the same Fact. The reader uses the committed text
and reasoning for that Turn and effect. A missing or mismatched preview
is a stream error. A new subscription, an incomplete delivery or history
arriving first receives the ordinary Fact. Direct observation and the
records mode always return the complete Fact.

One read subscription carries tagged Session updates under the authenticated
Session ID. A draft receives projections and Goal state. A
durable reader also supplies its Fact/control cursors and receives history,
interactions and incremental model pages. Optional source bit 6 follows Agent
terminal openings. An `agent_terminals` frame carries up to eight
`{key,id,shell,title}` records scoped to that Session and caller. Each source keeps the bounds and
validation of its individual read. Live history and direct observation reuse
the admitted Fact or control body inside their existing, independently bounded
JSON envelopes. Each outgoing message owns its API byte reservation and
releases its observation before yielding. A delayed subscriber retains only
the encoded message in this adapter. Cancelling the surface releases every source.

`session/jobs-observe/1` streams the exact Session's promoted and explicit
background jobs. Combined surfaces subscribe to this roster alongside other
sources in one request. A row may include the approved description.
`session/job-kill/1` requests a Host-authorized stop by job and effect ID.
The `session/job-output/2` read subscription accepts a `background` target
with job `id` and `origin` or a `foreground` target with `turn_id` and
`effect_id` under its attached Session. Each reply has `stdout_keep`,
`stderr_keep` and `append`. The latter carries status and the two appended
ranges with padded base64 bytes, absolute offsets and any completed output
references. A retained suffix must fit the previous tail and end exactly
where the new range starts. Initial delivery, size bounds and cancellation
follow the [Session contract](../session-protocol/README.md).

The Host owner can author reminders through `execute-command` using the
[Schedule command](../../rsi-agent/schedule/README.md) and the ordinary
command predecessor.

The caller can run or delete a scheduled task through the
`run-scheduled-task` and `delete-scheduled-task` mutations. Run requests one
explicit delivery to the configured destination. Delete v2 takes
`{session_id, expected}` with the [reviewed rule](../session-protocol/README.md)
from the catalog. Its 16 KiB request allows for an escaped instruction,
recurrence and delivery receipt. Both use the Session protection and
mutation admission of an attached writer.
`scheduled-task-history` v1 reads one reminder's delivery receipts.
`delete-inactive-schedules` v1 takes the completed reminder IDs grouped by
visible source Session. Each group commits together through owner mutation
admission. A later conflict leaves earlier groups committed and observable.
A successful request returns the number removed.
The caller-scoped `scheduled-tasks` v6 Data read and
`scheduled-tasks-observe` v6 Subscription report the task title, one-shot, interval or
zoned calendar recurrence, current execution holds and the linked
Session archive state alongside visible reminders without
attaching their Sessions. The subscription sends changed, zero-based pages of up
to eight Session groups and completes each update with its page count. A shorter
count truncates the previous catalog. The first update includes every page.
Hidden changes with identical visible results produce no update. Target-narrowed
clients have no access to the Host-wide catalog or its mutation.
The attached Session exposes `message-feedback` for reading one answer and
`change-message-feedback` for a version-checked replacement or removal. Both
return the canonical head, including on a version conflict.
The attached Session also exposes `plugin-records` v1, `plugin-record-segment` v1
and `append-plugin-records` v1 for bounded multi-producer CAS plugin records
(`rsi.plugin-records`), supporting idle appends without an active Turn, fork
prefix retention, and automatic CAS reference cleanup on `purge` v2.
The interface carries the current Session format, typed Spill references,
`session/terminal-shells` v1 (`Data`, `Read`) returning the target `terminal::Catalog`
(location, actual sandbox policy, discovered shells, and caller bindings),
`session/terminal` v5 (`Control`, `Mutation`) admitting verified `shell`/`title`
creation parameters and `rename` alongside scope operations, and
request tool inspection through the attached Session evidence operation.
`purge` v2 and `purge-status` v2 report independent Store, Navigation and Spill
cleanup outcomes. `observe` v11 controls carry the committing append's Fact
cursor, preserving historical generation-to-intent correlation.
`projections` v4 exposes transient rebuild activity and the
[published preset selection window](../../rsi-agent/session-protocol/README.md#derived-extension-snapshots)
at the same cursor.
It carries `read-summary` v1 and `recent` v11 summaries with the
Header, activity time and Fact/control watermarks from each Store metadata snapshot.
The fields are required; clients validate activity against Header creation under the
[Session listing contract](../session-protocol/README.md).
It admits `submit` v8 with non-waking `NextStep` input under
the [Session input contract](../session-protocol/README.md). It publishes accepted
context without starting a Turn; ordinary message bounds and receipts apply.

`wait-idle` v1 is a Session-bound Data read that waits for whole-driver
quiescence without retaining inbox bodies or reserving future work. Waiting
for the driver must leave the [Control lane](../../rsi-api/README.md)
available to cancel a Turn or answer an interaction.
The `cancel` v5 mutation uses the original credential to admit exact and Session-wide
cancellation under the [Session control contract](../session-protocol/README.md). It supports Session-wide stop and inbox-only
clear targets as defined by the Turn protocol. Each captures a new cut, so
transport failure never triggers an automatic replay. Exact Turn/Message targets
retain their identity-based semantics. Inspection includes the durable `inbox_paused` flag in each inspected
Agent-tree Session status. Pending messages remain visible when paused, while
`has_waking_message` is false until native wake policy resumes the inbox.

`draft-observe` v1 is a Session-bound Subscription Read carrying an initial draft
revision and strictly increasing coalesced revisions, then `null` on publication.
Premature EOF does not establish publication. Each request and reply fits 8 KiB;
the observation preserves the Session protocol's draft lifetime and access rules.

`discard-draft-inputs` v2 accepts a bounded MessageId list and returns the
unchanged Header, current draft revision and remaining command inputs. The client
validates the snapshot and that none of the selected identities remain.
`mutate-queue` v3 permits withdrawal regardless of source.
Replacement and steering conversion retain Human-only semantics.

`execute-command` v3 admits the Session protocol's 64 KiB encoded argument
budget within a 128 KiB request envelope, including the target and invocation.
An owner can call the Session-bound `prepare-application-commands` mutation
to publish the current draft before freezing a durable command invocation.
Its optional draft revision must match. The reply identifies the durable
control revision used by local and remote clients for the subsequent edit.

Purge previews include UncertainWork for missing native settlement evidence.
The decoder bounds total refusal evidence by the Store protocol limit and checks
selected identities and uniqueness, without mirroring a per-target server count.

`session/model-observe` v6 carries incremental packed UTF-8 JSON `ModelLiveRecord`
entries inline in `ModelLivePage.records` with no binary attachment, so `rsi-mux-v2`
delivers live model deltas as pure WebSocket Text frames.
`session/surface-observe` v11 uses the same pure-JSON model update payload.
Both operations support [split structural events](../../rsi-agent/session-protocol/README.md)
so a provider replay extension can use the full language protocol bound.
A status-only page has an empty `records` array. A connection starts at event offset
zero. The first page for each attempt supplies the [Turn protocol's
`after_seq`](../../rsi-agent/turn-protocol/README.md). Subsequent revisions append at the previous prefix's exact event count (`offset`).
A new attempt or an empty terminal status resets that prefix. Each complete API item
is at most 256 KiB; metadata fixes Session, Turn, effect, revision, page count and
event count across all pages. Clients reject gaps, mixed revisions, unexpected binary
attachments, invalid stream records and incomplete EOF. Both clients use the
[Turn decoder](../../rsi-agent/turn-protocol/README.md) for effect revisions
and observation retention. They share the Session client's observation pool.
No live page advances the durable Fact/control cursor.

`session/export` v2 is an authenticated Subscription Read bound to the attached
Session ID. Requests fit 8 KiB; each JSON stream item fits 512 KiB, including
worst-case escaping of a 64 KiB chunk. Clients check start identity, options,
offsets and terminal byte count. EOF before completion fails the export.
The [export owner](../session-export/README.md) defines content and source cuts.

The closed `setup_required` domain failure preserves `SessionError::SetupRequired`
across local and remote creation. Backend diagnostics remain redacted and retain
their API failure category. Clients may show setup without treating data or Store
failures as missing configuration.


The endpoint consumes only trusted `SessionIngress`, binding finite operations and
subscriptions to the authenticated `ApiContext.origin`. It never falls through to
the unscoped Local Session service. Handles recheck location Use for new operations;
stream frames recheck before publication without retaining draft or composition pins.

`tool-result` v1 reads a [recorded Tool result](../session-protocol/README.md)
from the authenticated Session. The input carries `intent` and `result`
source references with positive decimal sequence strings and the respective
`tool_arguments` and `tool_value` fields. The 8 KiB request and 256 KiB
response bounds include the Session envelope. Replies distinguish matched,
opaque, unavailable, mismatched and error results. A match includes the
recorded contract ID and version and at most 16 fields with 128-byte source
labels and 1,024-byte JSON previews. The raw JSON window includes at most
16 KiB and reports truncation.

The durable format follows the [Agent Session protocol](../../rsi-agent/session-protocol/README.md).
API operations negotiate their own versions:
Create uses v12. Recent and observe use v11. Inspect, draft-snapshot and select-preset use v10. Attach uses v9. Draft responses include the exact held command-input
batch, bounded by 256 KiB in addition to the Header and envelope. Clients validate
the batch's Command provenance, first-Step delivery, identity and ordering.
read-summary v1. Create admits an optional fork selection before an accepted Turn
or through a completed Turn, using the existing typed `ForkPoint`. Its
clients verify the returned Header's exact immutable history binding.
`history` v12 accepts a Session ID and optional cursor and returns the
authoritative raw `SessionFact` page. `conversation-history` v16 accepts a
Session ID, optional backward cursor, limit, and optional `include_coordinates`
/ `include_inherited` flags, returning a bounded server-derived conversation
projection (`entries` with Turn, Fact sequence, assembled visible text, optional ordered [file
references](../session-protocol/README.md), reasoning, optional [system notices](../session-protocol/README.md), tool results and
historical `ui_mount` surface summaries, optional `last_settled_seq`, `running`,
`last_terminal_turn`, `before_seq`, `earlier_turns`, optional `next_before_seq`, and exact `(durable_seq,
durable_control_seq)` watermarks) without sending raw step snapshots or Base64
`ModelAttemptSettled` chunks to Chat views. Remote Session handles request this projection directly and check the attached
target, requested window and progress of the scan cursor before exposing the
page. Follow `next_before_seq` to request the preceding page, even when
this page has no visible entries. Omission ends local pagination. A manual
compaction row omits `turn_id`. Context notices identify the type of input that
was added. Read the source of a notice by requesting its exact fact with
`history` v12.

`turn-outline` v1 takes a one-based local Turn number through the attached
handle. It returns the requested number, starting Fact sequence and bounded
prompt and response strings. The count comes with the page even when
a preview is never requested.

For a latest page, optional
`pending` and `inbox_paused` convey the
[conversation queue](../session-protocol/README.md) at those watermarks.
Omission means empty and unpaused. Earlier pages never replace the current
queue. Tool result entries carry the
original typed outcome and the intent Fact sequence when paired. A Program subcall also carries the coordinator effect
ID and admission ordinal recorded on its intent. An intent awaiting a later
result contributes its Fact sequence, Turn ID, effect ID, Tool name, optional
subcall origin and optional historical surface summary. Follow the same
[Tool pairing rule](../session-protocol/README.md) across pages and live observation.
The projection's `is_root` flag identifies a Session without an execution
owner. The local Session reads it from its attached state regardless of
whether the caller requests coordinates. The flag grants no write or
configuration permission. A failed model attempt marks its visible assistant
entry with `is_error`, even if a retry later succeeds.
The optional `model_requests` list contains the
[attempt summaries](../session-protocol/README.md) in Fact order. All
stage coordinates belong to this window. The separate `evidence` read
resolves an exact section by the intent sequence, including a recorded
earlier reference. It can report unavailable evidence.
The optional `turn_usage` map groups the window's evidence by local Turn ID.
Each part includes `admitted_ms` for an acceptance in this window and
`end` for a terminal Fact. The latter uses the Turn outcome's `status`
and only `completed` includes `at_ms`. The `failed` and `partial_failed`
variants include `code` from the [Turn evidence](../session-protocol/README.md).
A missing boundary belongs outside
this page or has not yet occurred. Each part
counts started and settled model attempts, including retries and compaction.
The Agent matches each settlement to its exact started effect. A positive
settlement count with absent tokens means at least one usage was missing or
the exact sum overflowed. Token inputs include cached tokens and outputs
include reasoning. A subset is available only if every attempt reported it.
Clients combine adjacent parts and live Facts at the existing observation
cursor. A complete total requires both Turn boundaries and one exact report
for every started attempt.
Both page types carry the durable Fact and control watermarks together
so observation can resume directly after that snapshot. Their common envelope
reads the Header once when coordinates are requested or the client requests
inheritance at the start of local history. Other pages skip that Header read. The child-targeted
`inherited-history` v2 operation returns a bounded page of display messages and its
earlier cursor. Each cursor addresses an interval selected by the child Header.
Both forms use the caller's Session authority. The optional `imported`
field identifies a [historical question, answer or omission](../session-protocol/README.md).
The two roles can share a Fact sequence. Inherited messages are identified
by source, sequence and role.
Submit v8, message-status v4 and cancel v5 address the Session by ID.
They use the caller's scoped Session service and echo that ID. Read-message is v7;
discard-draft-inputs is v2 and mutate-queue is v3.
Direct submitted messages and their consumed Facts retain optional original
application attribution under the Session protocol contract. Interactions v4, questions v3, approvals v2
and surface-observe v11 return each live item as `{request, deadline_ms}`.
The timestamp is null while held. Answer-question v2 still carries the exact
closed-review binding. `session/hold-interaction/1/mutation` accepts a
question ID or an approval ID and owning Session. Its boolean reply says
whether the live hold took effect. Holds have the same Session reach as answers.
`answer-approval` v1 is an authenticated one-time answer. The credential-scoped
Data mutation `answer-and-remember` v1 additionally requires Host ownership
and targets the exact owning Session. Its input supplies the approval ID,
decision, prepared request digest, command request ID and durable control
sequence. The [Session contract](../session-protocol/README.md) defines
settlement and recovery. A target grant cannot confer Host ownership or
extend this mutation to a descendant. For interactions the client checks requested Session ownership,
then the [snapshot](../session-protocol/README.md) admits counts, unique
identities and retention. Invalid remote shapes are API errors. Exhausted
local retention remains a capacity error.
Metrics is a read-only v2 operation returning a validated fixed watermark,
progress and checked Session totals in at most 64 KiB. The last ordinary
request may carry [context composition weights](../conversation/README.md).
Evidence is a read-only v1 operation. Each page of one exact request section
permits at most 256 KiB decoded source and a 2 MiB encoded response. Clients
check source identity, byte offsets, the optional UTF-8 continuation
[`next_offset`](../session-protocol/README.md) and package-level unavailability.
Other schemas retain their existing versions. ModelEvent purpose tags remain
present in bounded partial history and observation payloads.

Reference-capture, reference-preview and reference-read are authenticated finite
Data/Read v1 operations. Capture binds a durable source to the target's actual
Header. Preview accepts that immutable draft descriptor; recorded reads accept
only exact Session/Fact/content-index coordinates in the current or inherited
direct-parent interval. The service verifies the stored reference against the Header
that owns the Fact. Clients correlate its Session, request echo, preview bytes, page
offsets and progress. For inherited reads they also check the parent's Header
digest from the child's history origin. Requests and responses fit their
explicit 8/64 KiB input and 64/512 KiB output ceilings. Capture may leave an
unsubmitted immutable CAS object after cancellation under retain-all ownership.
The authenticated Session service is the authority for CAS contents. Page checks
detect malformed or mismatched responses; they do not authenticate arbitrary
tail bytes against the envelope digest independently of that service. Pages
carry neither the full envelope nor a cryptographic range proof.

Ordinary endpoint and client plugins expose the Session domain through registered
versioned operations. The server uses the [caller-bound Session
service](../session-protocol/README.md) for creation and subsequent reads.
It owns no draft table, execution pin, provider or durable log. The client
publishes only the application-facing Session capability.

`SessionTargetClient` narrows an existing client or an explicitly supplied local
dispatch/origin pair to one Session. It advertises only attach and handle
operations, never creation or deployment-wide recent listings. It validates the
closed Session target envelope before dispatch and rejects another Session ID;
the ordinary handlers resolve the current Session and admit each domain
input. Local construction reuses the registry's input pools and invocation
ownership. It never derives caller origin from JSON or a presentation identity.
The grant preserves that handle's domain authority: approval answers may name
the attached Session or a descendant in its current Agent tree. The Session
service validates that membership and the exact owner/approval tuple; unrelated
owners are rejected. Cancellation and commands remain scoped by that handle.
Reference capture through this narrowed grant may use only the bound Session as
its source. Cross-Session capture requires the full application connection;
knowing a source Session ID does not extend a contribution's read authority.
Preview and recorded reads retain their exact target and inherited-input checks.
`SessionClient::attach_target` consumes this smaller catalog and returns only the
attached handle. Exporters retain normal domain receipts and never replay a call.

Handle operations, replies and stream items carry the Session ID. The scoped
service resolves the current Session for each call. Two windows can share a
draft and submit to its current preset after either window changes the preset.
The live draft lease owns idempotency and the draft owner compares revisions
on edits to settings.
Transport EndpointId/HostEpoch checks independently fence the deployment generation.
Draft preset selection validates the returned Header as exactly the previous Header with
the selected preset, validates the successor draft revision, and replaces that
handle's cached view atomically. `preset-view` reads the active preset and its editable
revision. After publication, `select-published-preset` compares the control
revision under owner authority and returns the committed sequence. Reply and
stream correlation use the requested Session ID. A stale selection response cannot
overwrite a newer view. Creation replies echo the original creation input alongside the current draft snapshot, so a retry
after selection can return the actual draft without changing its creation identity.

An `agent-subtree` v1 authenticated Data read accepts unit input and
returns the [Session subtree](../session-protocol/README.md) alone. It is
available through the same target-bound grant as `inspect`. The receiving
client validates the tree and matches its root to the requested Session
before using membership to check approval owners.

All DTOs are closed; receipts, history, recent pages, inspections, observation
cursors and live interactions are validated against their request before exposure.
Message reads also echo the exact acceptance cursor. Invalid-input diagnostics
retain at most 4 KiB of UTF-8 text; clients reject an oversized diagnostic.

Command discovery, execution and receipt lookup use authenticated Data operations.
The command catalog identifies text commands that accept file and image
arguments. Clients freeze the selected contribution and its ordered attachments
in the same invocation.
The adapter validates the request identity, command identity and complete invocation
digest on execution replies; uncertain or mismatched mutation replies preserve the
original request identity as `CommandOutcomeUnknown`. Lookup validates its exact
request identity and never repeats execution. Command revision conflicts echo the
caller's expected revision. Compact receipts do not contain domain state values.
An execution receipt advances the supplied revision in its current class, or
publishes a draft's first command task at durable control 1. Model selection
and Goal control advance only their current revision class.
Command discovery returns at most 512 KiB and command receipts at most 8 KiB.

The `execute-command` and `compact` mutations preserve the original credential
for Host owner admission. Catalog and receipt reads accept the usual Session
caller. The authenticated `select-model` mutation accepts an exact model
selection, predecessor and request ID and returns its canonical command receipt.
The authenticated `model-selection/1` read returns the selection, route
availability and command predecessor for the addressed Session. The selector
can show and edit that model with one read.

`goal-control` v2 preserves the original credential for the Session to authorize
its action. It is an owned Data mutation carrying the immutable Goal request and
expected command revision. It reserves the command materialization ceiling and
returns a verified canonical command receipt plus a separate small live snapshot.
`goal-status` is a Control read and `goal-observe` is a disposable Subscription;
neither arms a controller. These calls use the Session ID and limit live diagnostics to 4 KiB. A malformed control reply preserves the
original request as `CommandOutcomeUnknown`. Disconnect never retries or cancels
an owned Goal. Durable Goal values use the existing projection subscription.

`jobs` v3 is a finite Data read for the exact current active Turn. Job names
carry the producer's bounded UTF-8 display text. Its capture
and page bounds follow the [shared Jobs contract](../session-protocol/README.md),
with a separate bounded transport envelope.
Both sides validate Session/Turn, claim generation, cursor, ordering and
summary semantics. The decoder reserves its independent Jobs page budget before
decoding; retained snapshots own the final bytes after transport delivery ends.
Unavailable claims are not read from history, and no output or reporting operation
is exposed by this status port.

The authenticated `session/projections` version-4 Subscription returns complete retained
extension snapshots with a separate 5 MiB payload plus 64 KiB envelope limit.
It includes transient generation rejection status without adding durable writes.
The same snapshot on this subscription and on `session/surface-observe`
carries the effective preset ID for display. A published selection uses the
control sequence in that snapshot without a separate `preset-view` read.
The Host checks the revision and owner again on mutation.
The envelope addresses the Session ID and the snapshot binds the captured Header; the client also
checks monotone draft or durable dual cursors. Changing a draft Header ends the old
subscription. Each decoder reserves its bounded projection collection before
JSON decode and retains the resulting snapshot before releasing wire ownership.
Server capture admission belongs to the Session service, independently of API
delivery-byte admission; idle streams reserve no maximum reply buffer.
Fact/control and interaction items follow the same separation: their already
admitted immutable payload is measured, then encoded under its exact wire charge
and the registered maximum. Domain capacity remains a Session failure; API
delivery capacity remains an API failure throughout an opened stream.

Create, input, direct Image and interaction answers are owned mutations. Unknown
message outcomes retain the caller's MessageId for status/retry reconciliation.
No operation is replayed automatically. Short cancellation, message status and
interaction answers use the Control lane. Reads use Data, and observations use
Subscription. Each returned observation owns its decoded retention independently
of the temporary wire buffer; an idle stream does not reserve a maximum payload.
After API admission, independent finite calls can enter their Session owners
concurrently. Each operation bounds its domain input or page, and the API
registry limits concurrent calls and retained encoded output by lane.
Overlapping reads can hold multiple bounded domain pages during encoding.
Mutations retain independent job ownership.

History pages fit within 64 MiB including their envelope. An oversized full page
drops its oldest prefix and reports more history, preserving contiguous backward
cursors. Recent reads cap the underlying count by the 1 MiB Header ceiling before
materialization, so a bounded reply cannot first collect 256 MiB of Headers.
Page count is an upper bound; callers continue using the returned cursor and
`has_more`. Atomic inspections and individual Facts retain their domain bounds.

Tests use the shared Session testkit against actual isolated services and domain
adapters. Transport-specific authentication, delivery and disconnect checks belong
to the API adapter fixtures.

Goal status and observation replies each allow 16 KiB encoded, including the
target envelope and maximum JSON escaping of the 4 KiB diagnostic.

Live-preview admission uses a monotonic native/browser clock; deterministic tests
pass the observation time explicitly without sleeping or requiring a Tokio timer.

The finite `resource` operation reads the selected Session's pinned resource
catalog or one resource preview. Requests and replies use the validated resource
protocol, require the Session read grant, and retain generation-bound identities.
The narrowed Session-target adapter exposes this operation only for its bound
Session; discovery and previews neither submit a Turn nor authorize execution.

Terminal output uses authenticated Subscription admission, leaving Data slots
available for finite Session reads and submissions. Terminal-output v6 emits
the requested page, then follows its attachment cursor until the final process
output is drained or the reader disconnects. Idle followers wait for a change.
The input supplies only the terminal, attachment, stream epoch, cursor,
wait flag and page format. The Session client
selects `text` for streams over JSON-only transports such as SSE. Each
page carries the UTF-8 text directly in the typed output page. The browser
mux selects `binary`, with the same target and output coordinates in JSON
and the UTF-8 bytes in the frame attachment. Empty binary pages omit the
attachment. Both formats carry the optional [terminal
appearance](../../rsi-pty/protocol/README.md) in JSON, including on
metadata-only events. Cursors count the original bytes in either format. The 512 KiB
encoded page ceiling accommodates JSON escaping of a 64 KiB text page.
The finite Session client consumes the first page and drops the stream. Terminal
controls use Control mutations with an 8 KiB encoded request ceiling. The `session/terminal-input/2/mutation` Data operation takes a binary request.
Its 20-byte header contains the session ID byte length (u16), terminal ID
and attachment ID byte lengths (one u8 each), controller epoch and sequence
(u64 each), all unsigned big endian. The three ASCII IDs follow in order
(1–256, 1–64 and 1–64 bytes), then 1–65536 arbitrary PTY bytes. The
operation admits at most 65940 bytes. The Mux OpenCall binary payload and
a finite request body have identical bytes. The target-scoped client checks
the same session prefix before dispatch. The typed JSON receipt identifies
the session, controller epoch, sequence and accepted prefix. A lost or
mismatched receipt is uncertain and cannot authorize a retry.

Clients validate operation-specific terminal, attachment, stream, controller and
input receipt coordinates before exposing replies. Unsupported terminal policy
and native failures retain the bounded typed terminal error taxonomy.
Terminal control v5 supports closing by caller creation key and returns a
Done receipt after cleanup. Terminal control and output carry the actual
process sandbox mode in each terminal status. Earlier clients must negotiate a matching Session API rather
than treating an unconfined manual terminal as the Agent's restricted sandbox.

In Session API 79 a successful takeover can advertise `can_hand_back`.
The `hand_back` operation identifies the terminal, current user attachment
and controller epoch. Its reply is the new terminal status with a later
epoch and Agent control. The caller supplies neither a destination nor a
claim about the process policy. Agent creation and the reserved controller
are unavailable through the wire. See the [Session checks](../session/README.md).

`mutate-queue` is a Data mutation with an 8 MiB request and 8 KiB reply ceiling;
`queue-mutation-status` is a Control read with 8 KiB bounds. Both use the existing
Session ID and grants. The server freezes the decoded request before dispatch.
The client retains its own [frozen edit](../../rsi-agent/session-protocol/README.md)
across the call. Replacement content uses the same media
and captured-reference verification as submission. The client validates the
receipt's operation, request fingerprint, slot and predecessor, and treats an
untrustworthy mutation reply as an unknown outcome. The caller can use the same
edit for status lookup or an explicit identical retry. Transport never invents a
new operation or replays a mutation automatically.
`resume-queue` v1 is a Control mutation with an 8 KiB request and reply.
Send `{operation_id, expected_control_seq}` to the Session ID under its write
grant. The reply repeats these fields and supplies the committed
`control_seq`. Only `control_seq == expected_control_seq + 1` resumed the
queue. A later Stop takes precedence. An unknown reply is resolved by
resending the exact request. An operation ID already bound to another
intent conflicts.
Inspection includes pending queue-slot identity, source class and invocation
option metadata. Observation carries successor and queue-receipt control variants.

The [summary read](../session-protocol/README.md) returns one `SessionSummary`.
Its response bound is the Header bound plus 256 bytes for the wrapper and three
numeric metadata fields; it creates no attached handle or subscription.

`team-tasks` v2 is an authenticated finite Data read for the addressed Session.
The input is an array of objects containing only `id` and `revision`.
The reply is an array of strings or nulls under the
[Session contract](../session-protocol/README.md). The 128 KiB
reply bound fits at least one fully escaped description. Session-scoped plugins
have no access to this operation.

Recent v7 carries the opaque continuation owned by the [Session protocol](../session-protocol/README.md). Clients authenticate visible descending ordering, the next visible cut, token bounds and forward token progress, including empty pages.

The deployment-level `purge-preview`, `purge`, and `purge-status` operations use
the caller-scoped Session maintenance service. Narrowed Session contribution
clients do not receive these operations. Requests carry an exact sorted selection
and a caller-allocated operation identity; responses correlate that identity and
only report bounded, authorized blockers. Purge advances one batch per call.

Purge uses Data/Mutation because 256 exact targets can exceed the Control request
budget. One-object CAS collection fits Control/Mutation. Both retain mutation
ownership after waiter loss; malformed mutation replies mean outcome unknown.
An acknowledged `maintenance_outcome_unknown` failure carries the original
operation identity and receipt family (`purge` or `cas_gc`) through the wire.
The client accepts it only for that family's mutation and the caller's exact
operation identity. A foreign failure is malformed evidence, never a recovery
instruction for another operation. Maintenance identities are validated by the
Store protocol type when constructed or decoded, including error receipts.
Store read/publication admission pressure remains a retryable Capacity refusal.

Metrics replies include Session timing counters from the conversation reducer.
These counters share the reply's fixed Fact watermark and completeness flag;
clients validate their relationships before exposing the reply.

A changed-file observation is a `domain_state_committed` control with
`commit.source.type = workspace_changes_recorded`. Its Turn ID gives the
authorized [Review API](../workspace-review-api/README.md) lookup key.
The control never contains the diff body.

The [Session projection](../session-protocol/README.md) includes pending
delivery targets and promotions, review summaries and sanitized failures.
`permission/catalog/1` reports available modes and the review model for the attached Session. `answer-response/1` accepts only the matching claim, source effect and decision. Both require the Host owner. The one-time response
fallback is visible and answerable only within the live owner interaction.
It is separate from Tool approval and cannot write an approval rule.

Version 90 carries the [import origin](../session-protocol/README.md) in surface observation. Recorded reference reads authenticate the entire selected ancestor chain.
