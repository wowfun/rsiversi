# rsi-agent-session-protocol

Session format 57 admits one foreground coordinator with nested Tool effects.
The durable record contains no detached execution owner or completion sink.
Older formats are refused without rewriting their bytes.

`ImportedExchange` records a question and its historical reply.
The Fact time closes the exchange. A positive question time precedes or
equals it. An optional title on the first Fact carries at most 80 UTF-8
bytes. An answer can include readable reasoning. Missing, unfinished, empty
and template replies have distinct dispositions and carry no answer text.
A question can be empty. The ordinary message text and Fact size bounds
apply. These records carry no execution identity, claims, model events,
usage, tools or references. Readers group them by source Session and
sequence, using `imported-<seq>` as the conversation Turn key.

Session, Turn and Effect IDs and the other identifiers defined by
`string_identity!` carry immutable text. Clones keep short names inline and
share longer names without a new buffer. Their constructors accept text
convertible to `SmolStr`. Wire and schema values remain strings. Decoding and
direct text construction apply the same nonempty ASCII grammar and
`MAXIMUM_AGENT_IDENTIFIER_BYTES` bound. Generated Turn, Activation, Step and
Effect IDs format bounded numeric coordinates directly into the same type.
Their fixed prefixes and decimal or hexadecimal digits satisfy that grammar
by construction. Stored IDs remain opaque strings.

Model route and effort identifiers retain the invariants of their AI
protocol constructors on decode. Messages and Turns check that an effort
override names a model. Their owners and output-budget tables rely on the
validated route. Provider support belongs to the
[model selection plugin](../model-selection/README.md).

A Tool settlement uses its Effect ID as the domain request ID. A staged
BeforeStep uses its request ID as the external effect ID. These identities
convert directly, preserving the same text. Neither identifies an authorized
caller without the owning Session and execution context.

A single plain-text message between agents, including the first delegated task,
uses the same nonempty, safe UTF-8 bound as an agent mailbox text block
(`MAXIMUM_AGENT_MESSAGE_BYTES`). Direct human and application messages use the
separate Turn text limit. Safe text excludes NUL and DEL. Neither ASCII byte
can occur inside a multibyte UTF-8 character.

An explicit region trigger records the inclusive start and end offsets in the
current conversation after the system prompt. A prior head checkpoint, when
present, occupies offset zero. Turn selections and the view digest bind these
positions to the source history used by the summary.

A trusted application may supply the replacement itself. The Session records
the authoring plugin, the selected range, its observed native prefix and the
replacement shown to the model. If it frames the summary for the model, it
can identify the half-open range of content blocks to show in the reader.
The Host binds installation to a digest of the selected source identities
and their conversation view. A fork can reuse the summary only if its
visible history reconstructs the same view.
A plugin-authored checkpoint carries no
provider settlement unless a provider actually ran. The original Facts stay
available in transcript history.

Durable format verification uses the actual serialization representation of
`SessionHeader`, `SessionFact`, `AgentControlRecord` and their reachable payloads.
The serialization-mode JSON schema is structural evidence, not a substitute for
constructor validation. Custom serializers describe their emitted wire value;
opaque JSON remains explicitly opaque. Retained writer bytes additionally guard
field order. The
[Store corpus](../store-sqlite/README.md) owns retained database replay and
unsupported-version refusal. A format bump retains the previous corpus; a
same-version change may add cases but must not refresh existing evidence.
Older schema corpora are retained shape evidence: their hashes are checked, but
they are not serialized Session inputs and are not decoded as such. The Store
corpus exercises runtime read/refusal using actual database and payload bytes.

[Automatic review](../auto-review/README.md) records decisions in the
[enforcement domain](#response-reviews). The normal Tool invocation and
rejection Facts continue to describe execution.

Format 51 records a prepared Language or Image call's ID, route and retry
policy in its model intent. The selected semantic request stays with the
preparation. Its contents do not need encoding or hashing to name the call.

The executable generation records a selected preset when it differs from the
preset in the immutable creation Header. Cold attachment resolves that preset
through the current composition owner. The first Turn locks this choice.
A generation selection shares its validated digest across retained copies
and preset bindings. The source digest and an executable selection can
diverge without revalidating either one.

Preset IDs use the same inline or shared string storage as other Session
identifiers. Short names like `standard` fit inline. Cloning a longer
validated name shares its storage. The wire value and segment grammar stay
the same.

A typed preset replacement can grow the encoded Header only when its ASCII
identifier grows. Only that case needs a new framing-size check.
A Session is before its first Turn while its local Fact watermark is zero and
its inherited history contains no Turns. Queued input changes the control
watermark independently.

Frozen settings share immutable system prompt text across clones, including
Headers restored from one compact template. The wire value stays a UTF-8
string. Independently decoded settings own independent text. Header admission
trusts immutable settings and protection scopes already checked on construction
or decode. It checks their relationships with other fields and the combined
encoding limit. A Header's
fingerprint covers its exact canonical JSON and excludes the in-memory cache.
Header clones share one immutable value. `SessionHeader::fingerprint()`
borrows its lowercase hexadecimal SHA-256. The first reader streams the
already admitted canonical representation into the digest. Concurrent readers
share this computation. A builder changes only its result, invalidating the
digest on that copy. A derived child is checked in its final form, including
lineage, role, authority and encoding size. The immutable value retains
the compact JSON length established at admission. This length excludes
process-local caches. Changing a preset adjusts it by the exact difference
between two unescaped ASCII identifiers. Other edits measure the completed
Header again before it can be used.

An ordinary Session freezes its creation-time file policy in the Header.
The `sandbox` field carries either a sandbox mode with the default `ask`
prompt policy or a preset with both values. A blank Session keeps that
choice across Host restarts. A claim without the permission domain uses
these frozen settings directly. The [Session permission domain](../permission/README.md)
owns later selections and the initial policy for delegated children.

The [permission domain](../permission/README.md) carries Session-only
review decisions separately from frozen preset settings. Its exact scope
uses the Tool request digest and typed execution coordinates. Domain
version 3 rejects older payloads before execution.

## Message feedback

Feedback belongs to the Session that produced the finalized assistant message.
Its target is the nonzero local Fact sequence of the settled answer. A
`message_feedback_changed` control records one replacement or removal. Its
control sequence identifies the saved version. The expected version identifies
the prior live rating, with absence used for creation. Deleting an absent item
and saving identical content at the observed version require no new record.
Recreating a removed rating gets a fresh version.

A rating is positive or negative. An optional UTF-8 note can contain up to
8,192 bytes and must contain a non-whitespace character. The original spacing
is preserved. The optional category uses the feedback vocabulary shared with
the Web client. Feedback remains operator metadata throughout model input
construction, compaction and forking.

`SessionCommandDescriptor.composer_input` is explicit presentation metadata:
`null` means a structured-only command, `{"kind":"none"}` permits immediate
execution without arguments, and `{"kind":"text","hint":"..."}` enters text
argument editing. It does not change the command's typed execution arguments or
grant dispatch authority. Every producer supplies the field; consumers never
infer it from a name or description.

Session payloads use the [shared byte limit](../../rsi-meta/contract/README.md)
for compact JSON lengths, buffered Domain state and streamed digests.
A dedicated serializer pass to measure JSON counts both serialization and
measurement. Direct size arithmetic and string traversal count as measurement
alone. Only a finite application ceiling adds a budget check. Reading a retained
length performs none of these operations. A byte length alone establishes no schema, nesting or publication authority.

`SessionFactLength` carries the nonzero compact Fact byte count admitted by
the writer or durable index reader. The Store verifies the length against
the frame or expanded claim before reconstruction. Rebuilding a typed Fact
reuses the admitted length.

For an input claim backed by a mailbox acceptance, admission and indexed
replay share the same compact body measurement. Text claims count escaped
UTF-8, delimiters and unescaped ASCII identifiers directly. Unattributed
human input needs only the message identifier for its source. Other sources
use a compact writer limited to the remaining space. Mixed claims
measure text at both ends directly. A bounded writer measures the
source and the slice from the first through the last non-text block.
Admission still checks the claim's fields,
coordinates and full flattened Fact limit. It retains only the measured
length alongside the typed Fact.

Domain control records have a 2 MiB complete encoded bound, including command
inputs, invocation arguments, removals and the control envelope. SQLite Domain
reads use that same protocol bound. A Domain commit admits at most 1,024 distinct
durable references across all its snapshots, before it can become a publication.
The sum of the individual set sizes is an upper bound. Only a larger sum
requires comparison across sets. Repeated edges count once.

A complete Domain snapshot owns its canonical reference set. Copies share
the immutable edges and the compact length established on attachment or
decode. Empty sets require no allocation. Every snapshot encodes the
required sorted, unique `references` array, including `[]` for an empty set.

`DomainStateUpdate` encodes both expected and successor revisions. Ordinary
mutations advance once. A baseline update always carries zero and one, even
when it replaces a previous draft value. Generation commits may retain a nonzero revision or
introduce an absent Domain at a nonzero revision; Store admission checks the
canonical state and control sequence under the
[generation contract](../docs/subsystems/composition-generations.md).

Runtime context claims contain text only, like plugin context claims. Their
distinct provenance selects the User role and the entered-snapshot projection.

Native prompt runtime snapshots use `InputMessageSource::RuntimeContext` and the
User role. They follow ordinary claim/preparation/publication, so rejected or
omitted claims do not become entered context. Their text is a snapshot, including
an explicit cleared marker; provenance is not Tool or policy authority.

`StepPrepared.prompt` is an optional tagged `StepPrompt` replacement. `Assembled`
contains the complete resolved system sections (`<= 256 KiB` per section,
`<= 1 MiB` total) and up to 64 `attributed_digests` mapping contributing
identities to their SHA-256 section digests. Attribution uses the external
owner of a named section when supplied. Header and delegation otherwise
belong to `rsi.prompt-assembly`. Other sections use their own producer.
Each owner's digest covers its resolved sections in presentation order.
Each name and text contributes its little-endian u64 UTF-8 byte length
followed by the bytes. Construction validates the sections before hashing.
Durable inputs must also validate the digest count and representation.

`AppendToHeader` appends its sections
after Header/persona. Omission retains the current Step's tagged value. Empty assembled
sections clear the full system prompt; empty appended sections retain Header/persona.
Step start/end resets the value to empty append mode. Tool selection and application
capture remain explicit on every preparation independently of prompt equality.
Header decoding reports an unsupported format before interpreting obsolete
fields, regardless of key order. The current format checks the typed fields
directly, including unknown or repeated fields in nested settings. No saved-state
migration is performed implicitly.

`TurnOutcome::Blocked` records an input-preparation rejection. It is distinct from
cancellation, provider failure and successful completion; no provider request is
authorized by the rejected preparation. Initial `enter([])` completes normally.

`StepInputDecision` describes a final ordered input decision independently of
mailbox acceptance. Enter may preserve, reorder, replace or omit claimed messages,
and may add attributed user/developer messages. Reject is distinct from entering
an empty list. A claim coordinate is a nonzero local Fact sequence and its message
ordinal; the execution owner must resolve it against the current captured input,
not arbitrary historical Facts. Reusing a coordinate in the output does not claim
or consume its mailbox receipt twice. Unchanged messages retain coordinates only,
avoiding another copy of accepted text or attachments.

An entered decision can declare `starts_request_series: true` for its first
model attempt. Ordinary steps continue the current series. Retrying a request
does not repeat the declaration. Adding native context to an admitted decision
preserves it. A rejected decision has no request boundary.

Prepared messages preserve their original presentation identity and metadata;
these are not execution authority. Empty blocks and empty message content are
valid preparation results even though fresh ingress requires meaningful input.
The serialized entered list has a 32 MiB prepared-input envelope. Typed
construction and deserialization validate it; safe-Rust consumers borrow it
without repeating serialization. The Session retains verbatim files as
typed `FileRef` content, independently of image and conversation references.
Image blocks may include optional display metadata independent of the raster identity. File bytes and provider-local paths do not enter Facts. It separates `InputMessageClaimed`
and `ToolContextsClaimed` from `StepInputsPrepared`. Direct `TurnAccepted` text is
also a claim at ordinal zero of its acceptance Fact. A preparation consumes the
owning Turn's current claimed set and records its final input decision. A prior claim uses its absolute Fact sequence. A context input published in the same batch can use a positive distance back from the preparation Fact. This keeps the message coordinate stable when another writer advances the Session during a callback. A claim
reference cannot name another Turn or an already consumed preparation. An unchanged
input keeps its source role. Agent instructions, the skill catalog and ordinary
plugin guidance use developer; Tool-origin context and other inbox input use user.
An authored or replaced message carries its own final role. Only the
final decision enters model history. The complete activation is tracked in
[the proposed input-preparation decision](../../../.agents/notes/proposed/architecture/2026-11-04-claimed-and-prepared-input.md).

Entered tool context identifies the original Session, effect, result ordinal,
message ID and source metadata. Its PluginContext provenance remains distinct
from human input when a tool supplies a user-role model message.
One or more deferred tool messages entering the same Step share one
`ToolContextsClaimed` Fact. Its ordered entries each carry their own plugin
attribution and original text blocks. The bundle is bounded to 4,096 messages
and 16 MiB; Store paging and append limits remain independent of message count.

The Session format records inbox suspension independently of message horizons.
`InboxPaused` prevents the pending next-Turn mailbox from starting execution;
`InboxResumed` restores its eligibility. Neither record removes or rewrites a
message, changes a steering binding, or belongs to model conversation context.
New Sessions start unpaused. Kernel owns when a waking operation resumes the
inbox; queue replacement, non-waking injection and terminal promotion do not
implicitly resume it. An explicit `QueueResumeRecorded` is a self-contained
compare-and-set receipt. Its operation ID shares the queue operation namespace.
Only a receipt immediately following its expected Control sequence clears the
pause. A stale receipt leaves it unchanged. All transitions replay from the
durable control log.

The format retains optional original message attribution on command and
direct application/user inputs, independently of their native identity and
provenance. Attribution has a nonempty safe-text ID of at most 256 UTF-8
bytes. Its JSON source must fit the space left by the field names and
escaped ID in a 16 KiB compact attribution. The
[JSON structure check](../../rsi-ai/protocol/README.md) also enforces
that byte limit. The same
attribution and ordered text blocks enter the consumed input Fact and survive
independent history replay and forks. A command's optional attribution is
shared when its provenance is copied in process, so retaining the message
and its claim does not duplicate its JSON tree. No attribution value grants authority.
Direct ingress records `Human` for user actions and `Application` for unattended
submissions. Both reach the model as user messages. Only the former supplies
initial human authority. Origin and attribution are part of the exact accepted message. Changing either while
reusing a native message ID conflicts instead of changing the prior acceptance.

`StepPrepared` records the optional application source.
A ready source records its process generation and the admitted tool names,
application registrations and native result owners. The captured bindings
are shared through publication and execution. A narrower Step keeps only
the selected bindings. Fact admission verifies membership against that
Step's validated selection. The captured runtime owns
the schemas used for execution; `ModelIntent` request evidence owns their durable
inspection representation and may reference an earlier identical section.
`StepPrepared` does not persist a second schema catalog. When request evidence is
unavailable, schema inspection is unavailable. The captured identities bind registration
routing. An unavailable selected source records its diagnostic. Absence denotes no
selected application. The captured owner binds the application call to its Tool intent.
A result Fact shares the [completed Tool value](../../rsi-tools/protocol/README.md)
with the live execution owner until commit. Serialization always writes the
complete result into the Fact. Restart needs only that committed value.

Tool context messages originate in a ToolResult or in the ToolRejected Fact
of a model call whose policy returned deferred messages. A refusal with no
messages omits the optional field. Each claim records its
source Session, effect and message ordinal. Plugin metadata grants no Human
input authority.

A Session command retry must preserve the revision, command, request identity
and the original argument value, including nested object key order. Equality
of typed requests follows the same ordering as the invocation digest. Pending
owners, callbacks and retained invocations can share the immutable argument
tree. Decoding external or durable JSON establishes a new bounded value.

The `Command` provenance of a mailbox input includes the registered
contribution identity, exact request identity, invocation digest and output
ordinal. The canonical message ID is `command-`, the lowercase invocation
digest, a hyphen and the ordinal in unpadded decimal. Admission checks the
stored ID directly. In a bound command batch the ordinal is its position.
Held draft inputs may interleave invocations. Within each digest they must
keep the same command and request and strictly increasing original ordinals.
Withdrawal can leave gaps, including before the first surviving output.
An invocation that starts the first Turn is still complete. Its ordinals
start at zero and advance without gaps through the final task. The mailbox
groups admitted inputs by request ID and invocation digest. These messages
are never classified as direct Human input. Serialized provenance grants
no dispatch authority. Only the command owner may admit these messages,
atomically with its state change or the first baseline of an unpublished
draft. Text has the same bound as other non-human Agent messages and
cannot carry execution overrides.
Command inputs retain one or more typed text, image or file blocks in their original
order. Their external admission owner verifies referenced objects; the protocol
validates descriptors, provenance and aggregate bounds without filesystem I/O.
The Session admits this content under both pending and claimed command
provenance. Command input grants no execution overrides or frozen-reference authority.

`ExtensionJournal` is the built-in version-2 envelope for a trusted process
extension's event journal. It is one typed domain (`rsi.extension-journal`),
not a second Session store. Immutable Agent-CAS segments hold extension data;
the bounded domain records their contiguous event ranges, exact content hashes,
and an optional recovery checkpoint. Checkpoint JSON cannot
carry implicit Agent references: every retained CAS or Session edge must occur
in the envelope's typed reference fields. Up to 256 segments and 64 MiB of
segment bytes are admitted; a consumer must reject capacity before effects.
Each segment holds at most 4096 complete events. Small events pack toward a
256 KiB target; a larger event occupies its own segment within the same aggregate
byte allowance. CAS event data is independent of the inline Domain-state limit.
Readers may transfer authenticated segment bytes directly while retaining their
Store byte admission; semantic restore checks the decoded event count.
Extension and plugin journal validation checks every segment and explicit
Session edge. When a caller needs the reference set, the same visit emits it.
A reader validating only the envelope checks identical scalar and aggregate
limits without building a second copy of the roots.
The Store understands these reference semantics without an installed extension.
The current composition owns code selection; journal data can be adopted by a
replacement only after its semantic adapter validates it. Old envelope versions
and artifact-binding fields are unsupported.

The [plugin journal](#built-in-rsiplugin-records-cas-domain) owns plugin-specific
Session records and their reference edges.

`MAXIMUM_LIVE_TURNS` bounds concurrent nonterminal Turns in one Session. Kernel
admission and durable timing projections share this cardinality limit.

Live prefix transport appends incremental JSON `ModelLiveRecord` pages at an exact
original-event offset (`offset == prefix.event_count()`).
`ModelPrefixDecoder` retains immutable packed records and a grammar cursor, validating
only newly appended events. Each revision ends at an event boundary and declares
the complete event count; gaps, rewrites, malformed events and overflow fail closed.
The prefix decoder and complete attempt admission share the AI protocol's
`LanguageStreamValidator`. `ModelAttemptBuilder::assembled_bytes` exposes its
accepted UTF-8 byte position. Neither assembles a second copy of model content or
computes Base64 inflation overhead. Complete admission
still checks terminal grammar, including failed and incomplete evidence.

Format 53's version-2 compact attempt stream packs consecutive deltas of the same
`(kind, index)` into typed UTF-8 JSON runs (`text`, `reasoning`, `tool_args`) carrying
`i` (content block index), `t0` (first elapsed millisecond offset), optional `dt`
(elapsed millisecond gaps for subsequent fragments), and `s` (non-empty ordered UTF-8
fragments preserving exact stream boundaries), while structural non-delta events use
`event` (`t`, `e`). No Base64 wrapping, custom binary varints, or secondary
canonical-JSON byte re-serialization is used. In-process attempts share immutable
packed records with their event offsets and page sizes across prefix snapshots.
An active run stores short fragments inline so copying its bounded tail for
a reader does not allocate a string for each token. Longer fragments share
immutable text across snapshots and live pages. Conversion from a provider's
owned string follows admission. Live and durable arrays preserve the same
UTF-8 strings, boundaries and JSON byte accounting.
Sealing a durable attempt coalesces adjacent same-`(kind, index)` runs
directly into a single packed record per group. Fragments held by readers
stay valid across settlement. Unshared fragments move into the durable record.
The settlement Fact preserves each event's original index and elapsed time.
The attempt retains the admitted event count, so readers can obtain it
in constant time. Replay position belongs to the consumer. Live prefix
pages can seek by their sealed record offsets. At settlement an active
consumer maps its delivered count to the coalesced runs using only packed
record lengths, then resumes by record and fragment. The final structural
record owns the terminal event and elapsed time.
Usage and the first nonempty output offset are available directly from packed
records without replaying individual deltas. Text, reasoning and tool arguments
all count as output. Visible answer and reasoning text are infallible projections
of validated blocks in index order. A bounded read gives each field its own
UTF-8 prefix, even when a later block received fragments first. Answer-only
reads skip reasoning entirely. The reader
borrows runs in their recorded order where possible and reorders references
only for interleaved output. Tool arguments remain outside both fields.
Packed records accept any field order. Each kind admits its own exact fields
once, with an optional `dt` array only for delta runs. Readers can decode
gaps and text directly into the run vectors without a generic JSON tree.
Cross-language consumers decode the typed JSON records directly.

The attempt builder takes ownership of each normalized event and checks stream
grammar as it enters the accepted prefix. Rejection leaves the prefix intact.
The current terminal can be borrowed to decide cancellation and retry.
Sealing a local attempt reuses that validation. Deserializing an attempt from
any source checks the complete stream, including block order, fragment
progress, timing, byte bounds and terminal state. Packed runs pass through
the AI grammar by reference. Consumers can borrow the validated records for
block-level projections without expanding or copying each original event.
Only a completed `ToolCalls` attempt exposes the ordered calls for admission
and execution. The stream grammar assigns contiguous block indices in source
order. Argument runs join their call by that index. For each run, check the
call's cumulative UTF-8 bytes against the Tool input bound before allocating
or appending that run. An oversized call rejects the whole projection.
IDs, names and a single packed run borrow the settlement. A consumer can
read the parts of a run directly, joining them once only if it needs
contiguous text. When another block interrupts a call, append its resumed
input to one buffer for that call. A caller takes the completed string
without copying it. The packed stream owns original fragment boundaries.
The executor borrows the view until Tool preparation consumes it. A live execution seal gives the completed
ToolCalls response a private [argument issuer](../../rsi-tools/protocol/README.md).
Only the call projection can bind the exact block's decoded input.
The call fields are read-only. Each function call decodes at preparation
and freeform input retains its exact text. A plain seal or a deserialized
attempt has no issuer. Neither the stream nor its equality depends on it.
This projection alone grants no authority to execute a call. Recovery can
check for a Tool start directly in the admitted records, including a call
whose arguments never finished.

`ModelAttemptSettled` is the only durable language-output record. Its canonical
version-2 packed JSON stream preserves every accepted normalized event, original
fragment boundary and elapsed millisecond offset. Text, reasoning and argument
deltas pack into typed UTF-8 runs; other events use their normalized `LanguageEvent`
JSON. Live transport splits oversized fragments across bounded `<= 256 KiB`
UTF-8 JSON pages (`text_part`, `reasoning_part`, `tool_args_part`). An oversized
structural event such as a terminal with provider replay uses `event_part`
with slices of the normalized event's compact JSON text. Each part carries the
original time, a nonempty `s` and `more`. Only the final part advances the event
cursor. Parts must be contiguous with the same kind, time and block where
applicable. A structural event cannot contain a packed delta.
The complete settlement body is limited to 32 MiB. The builder and reader
leave 4 KiB of that allowance for the settlement envelope, bounded identities,
purpose and optional scheduled retry. Within the remaining event allowance
the builder reserves 64 KiB for a terminal event. The complete body writer
also enforces the 32 MiB limit. Capacity failure cancels the provider and settles the accepted prefix
with `model_output.capacity`; it never silently drops evidence or authorizes
tools. The existing 36 MiB Fact and 64 MiB Store transaction bounds remain.
The reader validates every event and clock. For finished streams it can
establish the byte limit from the validated event and record counts, the
[assembled UTF-8 bytes](../../rsi-ai/protocol/README.md) at maximum JSON
expansion and the admitted replay length. A stream that may exceed the
limit needs exact compact sizing. Failure records always use exact sizing
because the assembled output excludes error details. Neither path accepts
a length supplied by the sender.
Exactly one settlement must match a started effect, including after controlled
cancellation, before Step/Turn termination. A crash leaves no fabricated
settlement. Intermediate retry attempts have `retain_context: false`; final
partial text/reasoning is retained with an interruption marker and no tool
authority. Request, source, usage and replay evidence are projected from this
single canonical stream. A retryable failure can carry one scheduled retry in
the same settlement. It identifies the next effect, its one-based retry number
and the selected delay in milliseconds. The terminal event supplies the cause.
A later matching start proves dispatch. The scheduled retry grants no restart
authority. Cancellation during its wait leaves the original decision visible.
Invalid model terminal grammar becomes a typed Protocol failure before that
terminal enters the evidence. The accepted prefix and usage settle normally;
invalid terminal data grants neither Tool authority nor additional retry policy.

Format 23 gives every frozen reference snapshot a bounded `capture_id`, independent
of its content address, so pending captures can be released independently.
It also freezes `FrozenAgentSettings.output_budgets`: at most 256 unique
exact deployment/model entries, 64 KiB encoded, each with a validated
`max_output_tokens`. An empty table uses the selected model's declared default request cap.
Model/effort selection never changes this Session policy.
The immutable table validates at construction and deserialization; enclosing
settings validation trusts that typed value without reserializing it.
Within the current format, omitted output policy means an empty output budget
table. Serialization emits that table explicitly.
These policy defaults do not admit any earlier Header format.

Historical inheritance and execution ownership are distinct. A history origin
binds one source Header to the selected local Turns and exact paired cursors.
Independent forks use `before_turn` or `through_turn`. A Tool can also delegate
with `before_step`, which stops at the Fact immediately preceding its producing
Conversation model intent. It includes entered input and earlier settled Tool
batches, excluding the producing model call and all siblings in its batch. Agent spawn adds
tree membership and a live creator's execution owner; a manual fork has historical
origin only and starts an independent execution root. History links retain their
source Session without becoming parent/child control authority. Full traversal is
bounded to 32 source Headers; Last and None stop that traversal.

Reference envelopes use version 3. A suffix records its source and exact Fact interval. Source identity distinguishes native Header
bindings from observed product records; capture metadata distinguishes a bounded
suffix from an exact selected record, content kind, range and cutoff. These are
user-data provenance, never execution authority or evidence of an external agent's
durable acceptance. Only the source owner can reread and freeze a selection.

Headers require complete execution coordinates: a Local or stable SSH location
and its target-canonical workspace path. Decoding validates both together without
filesystem I/O; a path alone never selects an execution machine. An Agent spawn
inherits its parent's current working directory at admission. Manual history
forks preserve the source Header coordinates. Coordinates identify a location
and are independent of the execution lease.

Children that inherit the parent's Agent preset use its active selection at
creation. A Tool-owned child also inherits the invoking Turn's file-access
ceiling. Subsequent selection changes leave the child's creation evidence intact.
Child admission binds the effective delegation policy, named spawn receipt
and initial output contract together. The complete binding must fit the
Header limit and any named role must match the effective policy's role digest.
The Header freezes an optional `DelegationPolicy` with the selected role,
persona, normalized role digest and at most 1,024 ordered effective Tool names.
The root-only `ask_user` is absent from every delegated catalog. Role selection
cannot grant it and a persisted policy containing it is invalid.
This records a monotone restriction, not a permission grant or an executable
generation pin. Initial structured-output contracts are optional;
follow-up activations do not inherit their schema. Headers carry the selected
canonical workspace without a workspace-trust field. Header fingerprints and
fork bindings include the complete Header. All other format versions are
rejected before validating current Header fields, without migration or file
rewriting. Current Headers reject unknown fields. Construction, rebinding and
deserialization enforce the Header's field relationships and encoded size limit.
Consumers of a typed Header check its relationship to their own request, pin or
cursor without re-encoding it to measure its size again.

A `RootSessionTemplate` groups immutable coordinates, preset and frozen
settings for ordinary roots. Its first Header goes through full admission.
Later Headers from that template check the same byte bound using the fixed
part of that encoding plus the validated ASCII Session ID and positive
decimal creation timestamp. Headers share the immutable frozen settings.
Editing a policy leaves every other Header and its fingerprint unchanged.
Decoded settings IDs use the same inline or shared storage as Session IDs.

For a registered Session, the `WorkspaceEnvironmentChanged` initial generation at control sequence 1
binds the immutable opaque registration identity at creation. Unregistered
Sessions omit this control. Neither a directory list nor live access is
durable here. The binding survives folder changes and never resolves by path.

A local plugin child's creation directory follows its parent's creation directory,
including for nested children. When the plugin selects a different initial working
directory, its Header retains the creation directory alongside its initial execution
coordinates. The Store binds the creation directory to the parent at insertion.
Recovery may return the child to that directory after its selected directory
disappears. A trusted Host plugin can also change an existing local Session's
working directory. Each move records the canonical target in a control. The
latest control takes precedence over the initial directory. Moving or recovering
a Session preserves its immutable Header, workspace membership and lineage fingerprint.
If this child spawns another Agent, the descendant inherits
the same creation directory. Spawning after recovery therefore starts in the
restored directory, including when the old path has since been recreated.

Human message content may include a frozen Session reference. The Agent-owned
reference binds a bounded preview and immutable CAS envelope to the source and
original target Header fingerprints. It is user data, never instruction authority.
At most four references enter one message. Each preview is at most 8 KiB and
counts against the human text limit. The immutable envelope retains at most 1 MiB
of exported text, its exact source horizon and omission metadata. Validated fields
bound the canonical JSON length. Each text or preview byte takes at most six JSON
bytes. The 16 KiB remainder covers the closed metadata shape, including at most
two 256-byte observed source strings, a target ID, digests, fixed coordinates
and up to three omission labels. The snapshot descriptor separately bounds the
actual stored byte length. Reference reads use recorded Session, Fact and content
index coordinates, never an arbitrary digest.
Protocol validation establishes shape and size only. The
[reference owner](../references/README.md) verifies CAS bytes, digest, metadata
and the exact preview prefix before admission or a read; protocol validation
alone is not proof of that binding.

`AgentPath` owns its compact JSON number-array encoding and
`AgentPath::MAXIMUM_JSON_BYTES`. Indexed storage consumers use that bound rather
than deriving a second limit from the path's depth and segment representation.

ModelIntent request evidence is an atomic Available or Unavailable package.
Configuration, system and tools sections hold UTF-8 inline bytes or an exact
earlier same-Session inline section reference (sequence, section, digest, length).
References never chain. Each request admits at most 16 MiB of decoded section
bytes, independent of earlier requests in the Turn. Ordinary content contributes
only a count and byte total for each represented `EvidenceContentKind`.
Strictly increasing kind order bounds the manifest to one row per kind.
Tool result envelopes and file handles contribute zero bytes. Result content
is counted under its own kinds. Capture checks the combined section length
before hashing.
Each inline section binds its immutable text and digest at capture or decode.
Fact construction checks the final sequence and aggregate limits. Earlier
direct-reference targets are checked by Kernel and grouped
by source sequence, so shared originals are read once. Optional evidence cannot trigger a second provider Prepare.

`FrozenAgentSettings.pricing` captures at most 256 exact deployment/endpoint/model
quotes, 64 KiB encoded and eight currencies. Rates are unsigned integer currency
billionths per token. Optional cache rates replace that input subset and require
its measured count. ModelIntent freezes the matching quote; Kernel validates it
against the immutable Header. Empty pricing means cost is not configured.
Quote admission checks its identifiers and currency. Table admission checks
aggregate count, unique routes, currencies and exact compact JSON size once.
Encoding borrows the table. Intent admission checks a supplied quote against
its prepared route.

`FrozenAgentSettings::validate_metadata` validates identity and prompt for
configuration owners that have not selected a model yet. It does not construct
durable settings. Constructors and deserialization still require a validated
model reference and the complete policy before creating `FrozenAgentSettings`.

## Derived extension snapshots

Session projection DTOs are disposable read values, outside the durable record
format. A snapshot binds the exact Session, Header fingerprint, composition digest
and either draft revision or a simultaneous durable Fact/control horizon.
The optional `selected_preset` is the effective identity at this cut, including
a choice equal to the creation Header. Absence leaves the choice unspecified.
A true `preset_selectable` reports an ordinary, published Session with
a selected preset and no Facts yet. Other snapshots omit the flag.
It conveys no authorization. A user action still needs the owner and
the observed control horizon. Draft selection uses the draft revision.
The durable generation selection still records only an override.
Each registered producer contributes one complete value or one bounded failure. There
are at most 64 unique producers, each value fits 64 KiB of canonical JSON, each
failure fits 4 KiB of diagnostic text, and the complete envelope fits 5 MiB.
Decode validates those bounds and identities. Snapshot admission uses the
exact canonical length of each validated value without serializing it again.
Only the surrounding fields and failed entries need measuring at assembly.
`ProjectionValue::from_bounded` builds the JSON value directly for typed
views whose fields and container lengths are bounded by their producer
before serialization. This covers a model selection, validated Goal
state, the next Schedule mark and the effective permission view
without saved rules. User text still passes through its domain's field
limits. When the complete view is already an immutable `DomainStateValue`,
`ProjectionValue::try_from` reuses its JSON and admitted length and
applies the narrower projection limit. The producer owns the semantic
check. Dynamic views including saved permission rules, Team data
and plan tools use `ProjectionValue::encode` with a bounded writer before
JSON allocation.
Consumers advance both durable cursors monotonically. A durable view never
regresses to a draft.
The optional bounded `generation_rejection` is current resident replacement
status, not durable history or a producer value at that cut. It can change without
advancing either cursor and clears after adoption or return to the selected source.

## Session commands

The first accepted cancellation request owns its Turn's cancellation reason.
A native caller can supply diagnostic text. An Agent can instead identify the
user, parent, disposal or plugin hook that requested the stop. A hook includes
its original reason text. Readers with access to the Session can recover this
evidence after restart. A missing reason leaves the origin unknown.

Queue withdrawal preserves the input's source and does not cancel a claimed Turn.
Only replacement and steering conversion require Human provenance.
Withdrawal and steering conversion contain only bounded identifiers and fixed
tags. Their maximum encoded size fits the Fact limit by construction. Only
replacement needs an encoded size check during request validation. Every
mutation still binds its complete canonical request to the receipt.
A receipt has at most five such IDs, a validated SHA-256 digest, two u64
sequences and fixed tags. The largest canonical receipt fits the 4 KiB
budget by construction.

`DomainSnapshot::same_encoding` compares the exact codec, state and
ordered references. It uses the same JSON comparison as command arguments,
including number spelling and recursive object order. Ordinary Domain
value equality still compares JSON objects as maps.

A `DomainStateCommit` binds all replacements, inputs, removals and Fact
coordinates at construction. The control record, receipt, retained outcome
and retry share that immutable request. A command input shares its immutable
message with draft snapshots and the initial publication. Each owner has
its own delivery intent and ordered list. Decoding a record establishes
a new validated request. A state-only reader can take the ordered updates
out of an exclusively owned request. If a receipt still shares the request,
the reader copies just the updates. A commit can publish domain replacements, command-produced
inputs, or both. An input-only commit requires a command or an initial publication.
A generation selection can have no replacements or inputs. Turn and continuation
domain mutations require replacements. Readers validate the complete publication
and verify one digest covering the source, replacements, removed owners, Fact
bodies digest and ordered command inputs, including when the domain set is empty.
The Kernel supplies sorted replacements and sorted removed owners together for
each adoption. The names must be disjoint regardless of codec version. The writer
seals the final selection once, with its Turn identity for live adoption or a
recovery source for a cold Session.
The Turn writer binds accompanying Facts as a stream. It checks each Fact's
Turn and sequence before feeding its body to the span digest, and stops
consuming the source at the first invalid Fact. An empty stream has no span.
Turn requests bind that span before sealing the commit. A consumer with a
validated commit can compare its recorded span with the accompanying Facts
without reconstructing the commit or encoding its domain snapshots again.

Durable command inputs carry the same delivery intent as mailbox messages. A
follow-up targets the next Turn even when the current Turn is running. Draft
command context is held for the first Step of the first Turn. A submitted
command task can wake that Turn.

Command invocations bind a ContributionId, DomainRequestId, typed draft or
durable control revision, and at most 64 KiB of structurally validated JSON
arguments. A durable command control retains that complete invocation alongside
its domain replacements; the canonical request digest therefore binds command,
arguments and expected revision. Its request identity must equal the control's
request identity, and a draft revision cannot appear in a durable command.
A command that starts the first turn binds its request ID to the initial
generation commit. Its last input carries next-turn delivery and the original
command digest. Earlier inputs remain held. This single publication is the
canonical receipt after disconnect or restart.
Command controls contain no execution Facts and cannot claim a Turn's free
mutation lane. Their consumers obtain Session authority through the owning
Kernel service; serialized identities alone confer no authority. Header decoding
requires the current [Session format](src/lib.rs). Header protection is part
of its immutable shape. The
[SQLite contract](../store-sqlite/README.md) owns the exact database version;
earlier authoritative formats are rejected without rewriting their files.

Client command receipts are compact validated projections of canonical command
controls or lease-local draft mutations. DraftChanged binds the successor draft
revision and complete baseline digest; Committed binds the exact control cursor
and canonical domain request digest. Both retain command/request identities and
the original invocation digest. The projection reuses the digest bound to
the command's inputs. A state-only command derives it from the saved
invocation. The receipt carries no complete domain states and needs no
separate durable store.

## Execution records

`WorkspaceChangesRecorded` identifies a Turn with observed workspace changes.
The Session control log retains the Turn ID. File lists, counts and patches
belong to the live comparison owner.

Each ModelIntent freezes its full purpose. Each ModelEvent repeats only the
small Conversation/ContextCompaction kind, which Kernel checks against the
intent. Partial history pages therefore identify internal summary output even
when they omit the earlier intent. Only the intent's validated plan plus its
Finished output can install a summary; the event tag grants no new authority.
After the selected Context builder installs an automatic summary, the executor
records `ContextCompactionInstalled` for that Turn and effect. The settlement
remains the sole source of the summary text. A naturally finished attempt
without this confirmation has no recorded installation. CanonicalLimit
also covers pressure estimated from canonical bytes and an ordinary request
whose size left too little room for its configured output cap.

`PluginContext` attributes actual model-visible text to one validated
ContributionId. It is text-only, uses the entered-message byte/block bounds,
and carries the exact open Step identity. Kernel accepts it only at a boundary
without an active external effect. Context builders replay it as developer
content; they do not resample or rerun its producer.

`ToolRejected` records an exact prepared Tool call denied before intent/start.
It preserves name, arguments and identity plus a denied live approval,
a bounded contribution-attributed policy reason or a structured Auto review
code and explanation for this call. It counts as one
Tool call and one generated record. A rejection is not a retained Tool result,
never creates a started effect, and cannot replace an already admitted intent.
Context replay emits the corresponding error Tool response. Approval denial
retains the executor's existing failed-Turn behavior.

Complete domain values use a bounded JSON envelope (256 KiB, the shared JSON
depth/node limits), an exact identity/version and a checked revision.
Domain values and command arguments use the
[AI protocol's compact measurement](../../rsi-ai/protocol/README.md)
of the parsed value for their respective byte limits. `DomainStateValue::encode`
bounds dynamic typed output before parsing. Its input length can differ
from the retained length when decoding merges duplicate keys.
`DomainStateValue::from_bounded` builds JSON directly for linked producers
that already bound every field and collection, including small fixed Domain
defaults. Both paths check the final structure and compact size.
Domain names use the bounded ASCII identifier grammar. The immutable name
fits inline when short and shares storage between clones when long. The
wire field remains a string. The compact snapshot length is exact for every
typed snapshot. It uses the admitted state length and the wire widths of
bounded ASCII identities, reference values and positive decimal numbers.
Domain request, snapshot and Fact body hashes receive the canonical JSON
directly with their existing domain separators. JSON null is an ordinary explicit state, distinct from absent revision zero. A frozen
baseline contains at most 64 domains and 1 MiB of complete-state bytes. These
mechanical bounds do not replace the owning domain's typed semantic validator.

This package owns the exact pre-release durable Session format: immutable
headers, bounded identities, append-only Facts, and one terminal outcome per
Turn. It is a data contract, not a Runtime service or transport.

Canonical workspace paths in Headers and Facts describe their originating host.
They use the [Workspace host-path grammar](../../rsi-workspace/path/README.md).
Decoding never asks the reader's native filesystem whether that foreign path is
absolute. This lexical validation grants no filesystem authority; the native
Workspace, context and process owners validate the actual directory they use.

Agent control records form a second append-only sequence beside Facts.
They own mailbox acceptance/claim/discard, activation and wait transitions,
delivery-horizon promotion, completion reservations, and durable tree
scheduling signals. A pending non-waking next-Step completion or bound human steer which survives
its parent's activation Turn is explicitly promoted to a waking next-Turn
message before that activation can settle; ordinary fixed-horizon next-Step
messages remain held, and indexes never reclassify either without a canonical
control record. Model-visible
message entry remains a Fact: one atomic Store commit ties its control claim to
the exact activation, Turn, Step, and Fact sequence. A session may therefore
have a durable Header and control tail while its Fact tail is zero.
Mailbox depth, content blocks per message, and paths per workspace-touch Fact
have separate named 64-entry bounds. They currently share a value but are
independent contracts and may evolve without accidental semantic coupling.

The execution owner identifies the immediate parent in an Agent tree. An
independent history fork has a source Session and starts a new tree. A trusted
application plugin may start a child from a live parent even while the parent is
idle. Its creation records the plugin identity and binds the parent's permission
ceiling. An unseeded child inherits no conversation prefix. An application
plugin delegating from a running model Tool records its producing Turn and
effect alongside its package.

A trusted plugin can explicitly choose another local directory for its child.
The child's execution coordinates pin that canonical directory for file tools
and workspace-write. Its sandbox mode, approval requirement and protected
resource scope still derive from the parent.

A Session Header supplies the root ID and path for Agent routing. A child
borrows both from its Agent origin. A Session without an Agent origin is
its own root with an empty path, even when an independent fork inherits
history. These coordinates do not authorize an action.

A fork can select no completed Turns, all of them or the last positive
number of Turns. The wire and durable forms are `"none"`, `"all"` and
`{"last": N}` with a nonzero unsigned 64-bit integer. The [Agent Tools](../tools/README.md) select fresh or forked history by
Tool name. Trusted application callers may also select a positive Turn count.
The persistence schema describes the unsigned integer encoding and the
decoder enforces positivity.

Fork lineage records the parent Header fingerprint, tree path, invoking Turn,
balanced history interval, `resolved_fact_seq` and `resolved_control_seq`. The [Store contract](../store-protocol/README.md)
owns their atomic correlation. Fork
seeds retain provider replay events. The child has a new Session identity and
never mutates or truncates its parent's log. The effective count
includes only complete Turns. A nonempty `before_step` interval also includes
exactly one balanced history-only prefix of the invoking Turn. This permits a
first-Turn fork with zero prior Turns. No open execution or mailbox transfers.

Every header carries one required `AgentPresetId`. Its lowercase
`[a-z0-9][a-z0-9-]*` grammar is also safe as a preset-directory segment, and
construction plus deserialization enforce the portable 255-byte segment bound.
The durable
value records which preset a session selected; process-local composition
generation handles are deliberately outside this format.

Turns have no cumulative elapsed, provider, Tool, record or byte allowance.
Settings reject the removed `turn_budget` field. `max_tokens` is a terminal
Step/Turn outcome and never authorizes automatic output recovery. Single
messages, Facts, frames and storage batches retain their finite capacities.

Language, Image, and Tool effects follow explicit intent/start ordering. A
direct Image request is durable before preparation, each successfully imported
image is committed as an ordered `MediaRef` Fact, and a later failure terminates
as `partial_failed` with those already-durable refs. Facts never contain media
bytes, resolved credentials, filesystem locators, or live capabilities.
Unconfined (`danger-full-access`) frozen settings are valid only when live
approval is required; this cross-field invariant is enforced on construction
and deserialization.

Custom deserialization revalidates nested protocol values, exact format,
identifiers, paths, diagnostics, Fact size, and sequence rules. Older formats
are rejected; this pre-release contract has no migration or compatibility
reader. Inline Facts and new Agent control records encode their body
once into bounded compact JSON. Retaining the body transfers the encoder’s
buffer, releasing spare capacity before sharing the immutable bytes across
clones. Field order and bytes match Serde. The exact flattened
record length includes the sequence and timestamp. Model and manual-compaction
settlements enforce their 32 MiB body limit in that pass. For large live
attempts the encoder can reserve scratch space from the recorded prefix
length and the settlement envelope allowance, capped by the body limit.
This estimate is absent on replay and has no role in admission, equality
or the wire format. Records restored from a verified Store index may carry
just the proven length. The optional encoded body is transient, independent
of equality, and excluded from the wire and schema. Consumers own their
outer envelopes, page and batch admission.

Compaction identifies each source by its immutable Session, Turn, exclusive
start and inclusive end Fact positions. Summary eligibility also binds the
projected model view.

Reference envelope admission allows six encoded bytes per text/preview byte plus
16 KiB of provenance. This includes worst-case JSON control-character escaping;
decoded text and preview retain their independent 1 MiB and 8 KiB limits. Draft
and recorded page requests share `validate_reference_page_bounds`.

Initial structured output is frozen with the spawn message identity in the child
Header. It does not apply to follow-up activations or descendants. The accepted
value lives once in its ToolResult Fact; conclusion metadata, the Turn terminal,
ActivationSettled and the parent's Completion carry bounded references only.
References bind child, activation, Turn, exact Fact sequence, schema/value digests
and a 2 KiB preview. All three strings are immutable. Schema admission
streams the size limit and digest without producing a display excerpt.
Reading the schema digest borrows it from the compiled contract. Exact parent Completion
lookup proves final successful
activation settlement before the Kernel reads the referenced Fact. No latest
result or history scan is authoritative. The complete encoded Completion message
must fit the existing 8 KiB reservation.

Output schemas use the local Draft 7 validator with remote resolution disabled
and the finite, object-root JSON Schema subset. Schemas are at most 64 KiB, values 256 KiB;
refs and unrecognized keywords are rejected. Missing valid output at natural
completion fails with `structured_output.missing`, without a synthetic retry.

`DelegationPolicy::role_sha256` identifies the normalized requested role for
exact spawn retries. It covers compact JSON for the requested role or
`null` when no role was selected. Each configured and effective Tool name
uses the model-visible Tool name grammar.
The immutable Header fingerprint covers the effective policy, including its Tool
set. Durable Store ownership/integrity is required; this is not a signature against
a party capable of rewriting both Header and fingerprint. Current catalogs and
ancestor restrictions still intersect the frozen set before new admission.

Output contracts validate schema structure and Draft 7 syntax at construction;
they compile the value validator lazily once per shared contract, only when used
to validate a result. Bounded encoding computes digests and a preview without
materializing the complete encoded value. Digests identify exact compact JSON
bytes, including object key order; contract equality uses the same identity.
Process-local clones share the lazily compiled value; serialization remains schema-only.
Schemas permit at most 64 total `oneOf` branches
across the complete schema. Value rejection identifies the first failing instance
and schema JSON pointers (each capped at 256 characters), without embedding the
rejected value. Summarization encodes the bounded value once for validation size,
digest and UTF-8 preview.

`ToolCallsSuperseded` names a Turn and its completed Conversation model effect.
It closes the still unadmitted, unrejected calls when new NextStep input enters;
it is not a Tool result or a prepared Tool identity. Kernel records it atomically
with Step transition and input consumption. Terminal histories may still retain
missing outcomes; Context owns their provider-facing explanation.

Named spawn definitions are recorded in the child Header as a validated complete
role seed, source digest and immutable original-request digest. This seed is
separate from the effective DelegationPolicy, which intersects ancestor Tool
restrictions. A child never inherits its parent's spawn receipt or rereads the
definition during restore. Kernel owns fresh resolution versus exact retry.
A retry compares the saved Turn owner, parent fingerprint, creation workspace,
protection, preset, model selection and inherited settings by reference.
The working directory and delegated file-access ceiling remain those of the
original admission. The caller checks lineage, role, initial output and input
against the request.
Headers without a named spawn omit this optional field, preserving their canonical
encoding and existing fingerprint.

ToolIntent and ToolRejected share the invocation's
[immutable arguments](../../rsi-tools/protocol/README.md). The result
identity supplies the admitted call ID. Check the Tool name when forming the
Fact. Its JSON still contains the original argument value. A reader admits
that value independently at decode.

A ToolResult Fact uses the [admitted result](../../rsi-tools/protocol/README.md).
The Fact checks its own conclusion and its agreement with the result's
error flag. The result decoder owns the payload limits.

ToolIntent records an explicit `ToolOrigin`: Model binds the completed provider
effect, while Program binds an exact enclosing coordinator Tool effect and a
positive call ordinal. It also records the sealed Tool's program role for cold
validation. A program-origin intent must be Callable. Model-source supersession
remains specific to Conversation calls and cannot supersede program calls.

`QueueMutationRequest::freeze` validates the caller's edit and returns an
immutable `FrozenQueueMutation`. Shape and content limits apply before hashing.
One streaming pass over the canonical closed envelope computes the fingerprint
and enforces its encoded byte limit without retaining JSON. Only the request
crosses the wire. Each receiving boundary freezes the decoded edit independently.
The same frozen value binds a receipt or transfers its request and fingerprint
together to the Kernel.
## Step Tool selection

`StepPrepared` records the bounded, sorted names admitted by the complete
BeforeStep stage within one exact open Step. The encoded field is an array of
strings. A Step takes names directly from [validated Tool definitions](../../rsi-tools/protocol/README.md).
Raw names and ordinary JSON decoding use the same grammar. Fact admission
checks count, order and uniqueness.
The offered list stores short names inline. Filtering it in place preserves
the original spelling, including names up to the Tool identifier limit.
Consumers share the immutable selection through retries and Tool dispatch.
[Indexed reads](../store-sqlite/README.md) reuse the Fact admission checks.
Only the indexed Fact and control body decoders may reuse admitted name
spelling and digests. Their scope covers one synchronous JSON decode.

A durable Step may contain multiple model retry series. Each preparation replaces
the previous one after its effects and Tool calls have settled. It precedes provider dispatch and is
committed with that stage's context inputs and domain replacements. Absence means
the complete frozen catalog. It is execution metadata, never model-visible text.
Provider retries and Tools produced by that request retain its selection.
It also records up to 64 producer-bound instruction sections, at most 64 KiB in
aggregate. They apply until the next preparation or Step boundary; they
are not appended as historical conversation messages.

Format 39 retains typed Tool spill references independently of Media. They survive
Fact replay and fork without copying cache files; cache expiry or original-owner
purge can make retrieval unavailable. The schema gate retains previous shapes
without rewriting their bytes; runtime version refusal belongs to Store replay.

## Built-in `rsi.plugin-records` CAS domain

`DomainIdentity::PLUGIN_RECORDS` identifies the version 1 `PluginRecords` envelope
for plugin-owned Session data. Use that fixed identity for the built-in codec.
The declared codec still owns its version check. Stored identities enter
through the standard Domain decoder.

One Session admits at most 16 producers, 64 explicit `SessionId` edges,
64 MiB of CAS segment data and 256 immutable segments in total. Each producer
can hold up to 16 MiB of segment data, 100,000 records and one checkpoint
of at most 16 KiB. Pack up to 4,096 records per segment. A segment over
256 KiB must contain just one record. Every record
carries its monotone native `fact_anchor: u64` (`<=` the committing Fact tail).
All CAS segment digests and explicit `SessionId` edges project into
`ReferenceCollector` for Store GC and `session/purge`. Appends use
`DomainMutationSource::PluginRecords` and succeed whether the Session is idle or
running a Turn. Forking retains records with `fact_anchor <= fork_cut` offline
without starting external plugin processes, while still accepting an online
producer's `ForkTransform` replacement when registered.
Record readers decode from the immutable domain value. The decoded producers
must satisfy the segment limits and declare exactly the snapshot's CAS and
Session reference edges.
An offline fork retains complete segment objects through the cut and writes
only the selected records of a segment spanning it. A shortened producer
loses its checkpoint. Explicit Session edges survive the cut.

Each committed `DomainMutationSource::PluginRecords` control record binds
`request_sha256` to the SHA-256 of `rsi-plugin-records-append-v1`, one zero byte
and the compact JSON object with keys `checkpoint`, `expected_revision`,
`producer`, `records` and `sessions`. Absent options encode as null. All objects
follow the [shared key order](../../rsi-meta/contract/README.md) and arrays
preserve their order. Reusing the request ID with identical canonical bytes
returns the original receipt. Different bytes produce `DomainRequestConflict`.
Hashing borrows the request and leaves the original segment order intact.

## Workspace review publications

`DomainMutationSource::WorkspaceChangesRecorded` identifies one observer
publication after an execution interval. The source names the observed Turn
and may replace only the `rsi.workspace-review` head. It confers no live
Turn authority and can settle after the Turn ends. The kernel publishes
the product summary as an opaque bounded value. Its owner decodes the
same `WorkspaceReviewRef` envelope directly into a typed summary from
the admitted Domain snapshot. Validation checks the bundle address
and length even when the caller needs no collected object edges.

## Response reviews

`rsi.auto-review` version 1 is a built-in reset-on-fork Domain, absent until
needed. Its checkpoint holds the trusted user-instructions summary (8 KiB),
its source cut, consecutive denials and any in-flight attempt. The encoded
checkpoint fits 16 KiB. The attempt binds the response before reviewer I/O.
A committed decision records the source model effect and ordered outcomes at
the model settlement Fact anchor. Each attempt adds one record. An outcome
adds its call count and exact segment bytes. An attempt or exemption advances
the anchor, including after an interrupted attempt. Every other outcome must
match the pending attempt's Turn, source effect and anchor. Cold replay checks
these transitions in control order before using the last checkpoint. Neither
pending nor settled evidence is an execution grant.
Recovery never retries an unstarted response on its strength.

Outcome admission checks source, order and remaining capacity before a
CAS write. It yields a one-use operation that installs the returned digest
and advances the checkpoint. An abandoned write leaves the head untouched.
Immutable CAS segments hold up to 256 KiB each. At 256 segments, 100,000
records or 16 MiB the next append that would exceed a limit fails closed
with `AUTO_REVIEW_STORAGE_EXHAUSTED`. No committed outcome can be edited
or evicted. Segment ranges permit binary search by Fact anchor. Recovery
and human-facing history need neither a reviewer transcript nor plugin logs.

## Branch cuts

`ThroughTurn` accepts Completed, Cancelled, MaxTokens, Failed, PartialFailed
and Blocked. Open and Interrupted Turns do not define a settled cut.

## Diagnostics

Diagnostic text has a 4 KiB UTF-8 limit. Producers use `diagnostic_text` to
take a prefix ending on a character boundary and replace NUL and DEL with
U+FFFD. The caller chooses the fallback for an empty message.

The [provider error policy](../../rsi-ai/README.md) also applies to failed
Turn and activation messages. A withheld diagnostic retains a neutral
nonempty placeholder to satisfy the durable message contract. Clients
receive the code independently of detail availability. A non-owner's
projection copies the terminal identity, category and any completed media
without copying the original message.

Recorded references may address any ancestor admitted by the [Store interval contract](../store-protocol/README.md). The service checks the exact Fact and its recorded descriptor before releasing CAS text.
