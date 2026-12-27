# rsi-conversation

[Imported exchanges](../../rsi-agent/session-protocol/README.md) expose
the question as Turn input, the original answer as assistant text and
optional reasoning as readable reasoning, each at block zero. These source
coordinates identify text only.

Entered runtime context carries the explicit participant label `Runtime context`.
Labels follow typed provenance; identical human text remains human input.
For application-authored inputs, the recorded source kind identifies the
producer. A `user` source is a user message. Other producers appear as context
with their kind as the label, or `Context` when unnamed. This attribution
affects presentation only. Native runtime snapshots, prepared injections and
consumed Tool context belong to the Step. A direct native claim keeps its
original delivery position.
The schedule deletion command contributes held context labelled `Automation task`.
Its original text and source remain available with the Step that consumed it.
An operator's Run now command shows the same collapsed automation trigger as a timed delivery.
An automatic input uses the continuation's recorded domain for its shared Web
and TUI label. Schedule deliveries read `Automation task`, Goal deliveries read
`Goal continuation`, and other domains read `Automatic continuation`.

Entered file attachments retain a borrowed `FileRef` and an `InputFile` source
coordinate. Detail reads expose immutable file metadata, never the file bytes
or a stored host path. Presenters may label the file without loading its contents.

An input source addresses the content owned by its Fact. For an original claim the
index selects a block of the claimed message. For a preparation it selects a block
among authored replacement and added messages, in final order, including developer
blocks. Unchanged references consume no authored index. Tool context claims address
the flattened text blocks of their messages. The first message starts at zero.
For later messages, index the preceding blocks on demand and reuse those
offsets for out-of-order visits to the same Tool batch. Details and recorded
references use the same positions. Input indices cover the full preparation Fact.

Assistant source fields address the ordered text, reasoning or Tool-argument
deltas of one ModelAttemptSettled Fact. A block's start establishes its field
and kind, even if the attempt ends before its first delta. A missing or
different block stays unavailable. Field windows borrow matching runs from
the recorded block onward and copy only the requested UTF-8 range. Request and metric reducers read usage
and terminal timing from that same packed attempt. One settlement advances
the Fact cursor once, irrespective of its original fragment count. Failed
attempts contribute any usage that was reported. A missing start excludes
the attempt from Session timing. Invalid transitions and arithmetic overflow
leave the previous counters, open request and cursor intact.

Metrics reduction receives the Session-frozen exact-model output budget table.
Each last-context observation binds its reported input to the prepared profile
and that route's explicit cap. Its input capacity follows
`LanguageProfile::input_capacity_tokens`, shared with Agent pressure planning.
ContextUsage validates this binding when decoded and exposes immutable fields.

Tool presentation retains at most one bounded external conversation identity from
a successful result. It exposes that navigation hint only when the exact matched
intent names `external_agent`; an isolated result or another Tool cannot supply
the affordance. Backfilling the intent can reveal the same hint without changing
result provenance. This is a navigation hint, not execution or permission
authority: the Host revalidates the conversation when a human opens it.

`ConversationIdentity` distinguishes durable native Sessions from locally observed
external conversations. Their identifiers, source kinds and capabilities never
convert implicitly. External sources bind the local conversation, replay epoch,
sequence and record kind; they are not Agent Facts. Native controllers retain
native Goal and preset authority, while external controllers expose only the
remote capabilities actually negotiated and local observation reads.

`RequestPresentation` retains a failed attempt's retry decision, including
the reserved effect, ordinal, delay and failure kind. The prepared request
supplies its retry limit when loaded. Attempt elapsed time excludes backoff.

`RequestPresentation` folds one effect's partial lifecycle for bounded history
windows. The title uses the model name and effective effort, reported
input and output counts, settled attempt duration and failure independently
of arrival order. A start marks the request as seen even if the window
has no settlement. The intent sequence addresses the full request, including
its deployment. The ordered metrics reducer owns Session accounting.
A successful `schedule_create` result paired with its exact intent supplies the
created reminder's ID, single-line title and recurrence. For a calendar
reminder the recurrence carries the five-field expression and IANA zone. The transcript can
reconstruct the creation from its original turn without retaining the reminders
array or performing another read.

Typed Tool argument summaries retain at most 512 UTF-8 bytes; raw arguments and
results remain exact paged sources. Renderers own labels, color and terminal safety.
`FactField::ToolCommand` selects the raw UTF-8 `command` string of a `bash` or `pwsh`
intent or rejection, independently of the bounded argument summary. Other tools,
missing/non-string commands and mismatched Fact sequences are unavailable. Its
byte offsets and windows refer to that string, without JSON quoting or escaping.

Configured cost reduces each ModelIntent's frozen quote and normalized usage,
including failed attempts. Integer nanounit multiplication and accumulation are
checked; display alone rounds to four decimals. Missing prices, usage or required
cache subsets remain explicit. Totals keep at most eight separate currencies.

`ToolValuePath` selects an exact subfield of a `ToolValue` source without changing
the source's Fact identity. It has 1–8 components, at most 64 UTF-8 bytes each and
256 bytes total. Object keys are literal; array positions use canonical unsigned
decimal indices. Missing or mismatched fields are unavailable. Selected strings
yield raw UTF-8 windows; other values yield bounded canonical JSON windows. This
does not reread a file or infer historical output from current Workspace state.

This pure native/wasm library owns conversation source semantics. It consumes
validated Agent Facts without retaining them, observation leases, a Runtime,
domain capabilities or renderer state. Terminal sanitization and source-to-cell
mapping belong to the TUI; blocks and DOM identity belong to Web.

`SourceRef` identifies an exact Fact sequence and a closed `FactField` within one
attachment. Serialized sequences are canonical positive decimal strings, so a
JavaScript bridge cannot round durable identity. Applications bind every source
read to the captured Session handle and application/detail generation. Sources
are neither a Session selector nor authorization to read another Session.

Field selection checks exact sequence and the matching Fact variant/content kind.
A Tool argument source cannot select result text or another JSON field merely
because the old numeric index matches. Missing fields are unavailable, including
a text field targeting an image. Model errors use their display text; structured
arguments, results, rejection and outcome details use pretty JSON.

A `FieldWindow` carries the text and byte coordinates together across a
bounded Session reply. Decoded coordinates describe the display window and
confer no authority to read further data.

Windows contain at most 256 KiB of raw UTF-8, with actual start/end byte offsets
and a continuation flag. A start inside a code point advances to the next boundary;
the end never splits a code point. JSON is serialized through a bounded skipping
writer and stops after enough bytes to establish continuation. It never creates
a complete serialized copy before truncating. Walking an omitted prefix remains
CPU work; this is a retained-byte bound, not constant-time random JSON access.
Renderers may impose smaller limits and must preserve the returned source offset
when sanitizing or mapping display text.

`hex_window` formats an already bounded byte window as 16-byte rows with absolute
source offsets. It rejects a window above the shared window ceiling or an
overflowing source range. It performs no byte acquisition or text interpretation;
each consumer owns its smaller page budget and output retention.

Tool outcome classification preserves Tool-owned errors separately from nonzero
process exits and signals. These values are presentation semantics over the
validated result, not a new execution policy or reconstructed process authority.

Shared block keys use canonical structured identities: direct Turn input and
claimed Message input have different kinds; model blocks include Turn, effect
and content index; Tool blocks include Turn, effect and the complete retained
result identity. Immediate manual-compaction feedback and its durable outcome
share a key derived from the command ID. Renderers consume keys opaquely and may split a semantic block
into presentation items. They cannot pair different Tool registrations or calls
merely because an effect string matches.

Tool metadata retains only bounded identity, name, exact sources, phase and
validated completed-output references. Intent is prepared; only a started Fact
means running. A rejection has arguments and rejection provenance without an
invented intent. A suffix-only result exposes its missing intent. Older intent
backfill repairs name and arguments without regressing the newest phase, result
or output references. Output identities pass the Process read validator before
being copied; arbitrary JSON strings are never retained as output authority.
Each renderer retains this metadata with its block, charges its owned capacity
to that renderer's budget, and drops it when the block is evicted.

Each block's `SourceIndex` retains at most 4,096 exact source identities, ordered
by Fact sequence and semantic content position. Text/image fields of one ordered
content array interleave by their original index. An exact duplicate returns its
existing position, including at capacity; a missing interior source is a distinct
insertion. Zero sequence and excess count are rejected without changing the index.
Sequence membership uses binary search, including when several fields share a
sequence. The index retains neither text nor Facts. Renderers remove corresponding source
entries whenever they evict a text span or Piece, choose the eviction direction,
and charge the index's allocated capacity to their own metadata budget. A highest
sequence watermark cannot substitute for this retained-source membership.

`MediaSource` borrows only a validated immutable image reference and its exact
closed source. Selection verifies the Fact sequence and media content kind;
input, Tool and generated images use distinct fields. The label contains only
canonical MIME, dimensions and byte length. It grants no byte-read authority.
Renderers retain bounded metadata text plus the source, then read the reference
again for a detail; they never retain image bytes or a Fact lease in the transcript.
Generated images have their own Turn/effect/output-index block identity.

Tests cover exact-source mismatch, closed wire fields and lossless sequences,
UTF-8 boundaries, large nested JSON windows and early serializer termination,
and independent Tool/process failure classification. Application tests cover
Session binding, cancellation and renderer-specific retention separately.

Session metrics are a pure, ordered reduction of this Session's own durable
Facts. The reducer retains one open model effect, checked inclusive totals and
the last completed attempt; it retains no history or growing effect-ID set.
Usage is counted when reported, including attempts that later fail. Missing
breakdowns remain unknown. A retry is another model effect. Sequence gaps fail;
replayed Facts at or below the reducer cursor cannot double count. Acquisition,
fixed watermarks, cache admission and tree membership belong to Session.
A successful ordinary request with captured evidence includes the byte
weights of its system prompt, exposed tools and messages in `last_context`.
Use existing section lengths and the ordinary-content manifest. This does
not load referenced sections. The weights estimate the share of the
reported input, which remains the only exact token count for this breakdown.
Missing evidence omits the weights.

A tree read folds only request counts, reported token usage and configured
cost. It shares the model lifecycle and overflow rules with the individual
Session reducer. It omits per-Turn timing, current context capacity and last
request details. Adding a member's usage either succeeds in full or leaves
the aggregate intact. The reducer is private working state. Only its
public summary or totals cross a serialization boundary. Retained state
follows the admitted field and collection limits, including the bounded
pending Turn set and the Session's frozen output table.

Metrics content events validate their open request identity and advance only the
Fact cursor; they do not clone completed request metadata or cost totals.

Tool metadata retains the recorded Model or Program origin. Program calls are
labeled explicitly in shared titles; loading only a result never invents its
origin. Bounded provenance bytes participate in retained-memory accounting.

Model previews use the independent coalesced model stream and never advance the
durable cursor. Each preview retains bounded text and an incremental event cursor,
with no source references until settlement. Because the streams can arrive in
either order, the reducer retains at most one additional bounded candidate ahead
of its ModelStarted Fact. That exact Fact makes the candidate visible without
waiting for another model delta; history backfills cannot admit stale candidates.
Start, update and settlement identify a model by Turn and effect.
Committed history replaces the preview by that pair and original content index.
Abandoned previews and candidates are discarded. A settled preview reads
borrowed text and reasoning runs directly from the admitted attempt. Block
previews preserve the live reducer's byte limits and timestamps. Once a run has exhausted its block's display window the preview skips
remaining fragments of that block. The underlying records stay intact.

Session timing is an ordered, bounded reduction alongside token usage. It retains
one start per nonterminal Turn, bounded by the session protocol's
`MAXIMUM_LIVE_TURNS`; terminal settlement releases that entry. Queued acceptances
cannot replace another Turn's start.
It counts accepted Turns and sums recorded accepted-to-terminal wall time, including
waits. Model time uses recorded ModelStarted-to-terminal offsets. TTFT is the first
nonempty text, reasoning or tool-arguments delta after that start. Decode rate
uses output tokens only for the same attempts that have a positive first-delta-to-
terminal interval. Missing starts or deltas remain unreported; failures with valid
evidence participate, and replay cannot count them twice. Checked sums and counter
relationships are validated at the metrics API boundary.
