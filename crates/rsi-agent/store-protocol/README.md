# rsi-agent-store-protocol

An [imported exchange](../session-protocol/README.md) contributes its
completion time to activity and its supplied title or ordinary first
prompt summary to navigation. It has no entry in the execution Turn index.
All exchanges form one initial suffix with a fresh root Header and only
the generation selection at control one. Times never decrease. A fork
through or before a native Turn counts each earlier exchange as one
complete conversation group. A selection ending in this prefix inherits
exactly the creation control. The invoking point remains a native Turn.

An executable-generation read returns the latest selection and stream
watermarks at the same cut. Clients can determine the effective preset and
whether a first Turn has started without resolving plugins or reading Domain
snapshots.

A local Session's working-directory change records the canonical target in a
`WorkingDirectoryChanged` control. A summary resolves the latest change at
its own cut. Cold validation binds
the child's creation directory and tree path to its parent. A blank parent's
preset can change later, so its full fingerprint is checked at insertion.
Session membership,
stored Header fingerprints and earlier observations keep their original meaning.

A per-answer feedback read returns its latest live value and both durable
cursors from one snapshot. A feedback append compares the stored predecessor
and requires a finalized local assistant answer within the control’s Fact cut.

Domain reads return canonical state positions and optional generation metadata
from the same Store snapshot. Named state reads do not decode unrelated generation
payloads. A generation commit appends only changed snapshots and explicit removals.
Recent Session reads may select one edited domain. The current domain head must
have a revision above its initial revision. Location, deletion and keyset filters
apply before the page limit. Listing summaries does not load any domain payload.
Unchanged heads keep their canonical positions and revisions. Historical reads and
forks resolve membership at their cut. See the
[generation contract](../docs/subsystems/composition-generations.md).

`read_domain_admission` returns complete current heads and Fact/control/domain
watermarks from one validated Store snapshot. It does not decode snapshot values
or generation payloads. Mutation admission uses this metadata; consumers of
values keep the separate domain-state read.

Plain Session lists, open-work recovery, waiting-activation settlement,
edited-domain scans and ready-root selection share one Session ID page.
The consuming loop checks strict ordering against its own exclusive cursor,
the actual requested row count and the global page bound. A continuation
requires at least one result. Direct-child pages also validate their paths.

Complete order membership includes immutable creation time and current activity
from the same Store snapshot. Shared Workspace account order uses creation time;
activity-based views retain the separate activity value. Neither requires loading
transcript bodies or a second timestamp record. Both `list_session_activity` and
`session_order_seed` exclude delegated subagent child Sessions (`fork_origin` /
agent-tree nodes) while retaining top-level Sessions and independent
conversation forks; explicit-ID lookups (`session_activity_summaries` and
`session_activity_cuts`) continue to resolve any requested Session identity.

`save_blank` reserves an ordinary root Header for discovery. Summary, membership
and maintenance include the reservation at Fact and control watermarks zero.
Execution's immutable `header` becomes available with the first accepted suffix,
which must supply the reserved Header. A blank preset change compares the
previous Header before updating its selection. Retirement fences the same
identity throughout. No Fact, control, command input or model request is
created by registration.

`attachment_header` distinguishes a mutable blank reservation from a published
immutable Header without returning a title, working directory or watermarks.
A missing or retired Session is not found. Callers authorize the current
principal and execution location on every attachment.

`session_summary` reads one durable Session's Header, activity timestamp and
Fact/control watermarks from one metadata snapshot. It returns the same
`StoreRecentSession` value used by recent listings, without loading transcript
or creating runtime activity. A missing or retired Session is not found.

Recent and activity rows include a short label from the first local human text
to enter the conversation. A direct user Turn or a claimed Human text block
qualifies. Attachments, pending or withdrawn messages, and other sources do
not supply text. The label joins text blocks with spaces, strips terminal
escapes and invisible directional controls, normalizes whitespace and keeps
up to five words and 40 UTF-8 bytes at a character boundary. Empty results
leave the next eligible input available. Later turns cannot overwrite it.

`session_access` projects the location, protection scope and before-first-Turn
state for 1–256 distinct identities at one metadata snapshot. Retired and
missing identities retain individual not-found slots in caller order.
A `StoreActivityRow` describes a candidate. Before exposing any candidate,
including a newest cursor, the caller obtains its location and protection
from `session_access` and applies current view policy. An inbox pause has
no bearing on that decision. `list_history_sources` and
`history_sources_by_id` project up to 256 immutable `(SessionHeader, durable_fact_seq)`
pairs per single-snapshot metadata read for bounded history discovery and visibility checks.
Discovery checks a page against the requested cursor and row limit before
charging or admitting any result. Entries, including errors, have strictly
increasing IDs. A successful Header belongs to its entry. The final scanned
ID covers every entry and advances the cursor even when all inspected rows
were blank. Only an exhausted page may have no scanned ID.
Metadata lookups require distinct IDs and a nonempty selection. A window
selection may be empty or repeat an ID at any cursor.
The caller transfers the ordered selection to `history_sources_by_id` and
`read_history_fact_windows`. The Store can move it directly to the reader.
A successful metadata batch retains one result per requested ID, in
request order, including missing-session and corrupt-row errors.
`history_write_epoch` optionally returns a monotonic counter for changes that may affect native history sources.
An unchanged value lets a continuing scan reuse the native horizons already
read at that epoch. Only a completed native listing can replace a new listing.
`read_history_fact_windows` returns up to 256 `StoreHistoryWindow` projections in
request order, stopping at a prefix that fits the shared encoded-byte limit. A record
that fits a fresh window but exceeds the remaining space stays available for the next
read. Each inspected interval can leave out bodies with no reference fields.
Its progress includes those coordinates. Oversized originals retain explicit omissions.
Only the canonical `StoreFactWindow` promises one body or omission per coordinate.
Both windows share the canonical interval boundary. Projecting history neither
prepares a Session for execution nor requires an execution proof.

A domain-state read can select one domain ID. It returns the same watermarks
and canonical state as filtering the complete page at that cut. A missing
domain yields an empty page. Readers can request a removed Domain by name at a
historical cut where that Domain was active, without loading its executable codec.
`StoreDomainValues` consumes a canonical Domain control for state reads. It
keeps the control sequence, ordered updates and optional generation selection.
The reader resolves each requested slot and checks its head against the index.
A command receipt still comes from the full canonical control.

The mailbox names claim anchors as claimed Facts, independently of final
model input. Claim validation still compares the complete original accepted source
and content. References introduced by prepared replacements and additions retain
their ordinary media/CAS/Session edges. Local claim coordinates do not grant read
authority or add cross-Session retention edges.

`read_inbox_control_state` captures Fact/control watermarks, inbox suspension,
open-Turn and activation presence, unpaused waking-input presence and, when requested, all pending message identities in
acceptance order. A metadata-only read does not enumerate pending messages.
After ordinary Session validation, neither mode materializes message bodies,
Header JSON or the Agent tree. The Store
owns bounded identity decoding and completeness at that one snapshot; Kernel
uses this metadata to prepare a Session stop and observe driver quiescence under
submission admission. Activation and waking presence use existing indexes;
quiescence reads do not enumerate queued identities.

Inbox pause state is a mechanical projection of `InboxPaused` and
`InboxResumed`, initially false. Ready roots/messages and subtree waking status
exclude a paused Session without deleting its candidate messages. Mailbox and
inspection snapshots expose this state at the same durable cut as their
contents. Promotion and queue editing preserve it. The Store does not decide
which user or Agent action requests a pause or resume; Kernel owns that policy.

`read_agent_mailbox_summary` also returns the source kind of the first pending
next-Step message in acceptance order, or none when that selection is empty.
It shares the summary's Fact/control cut and uses indexed metadata after ordinary
Session validation. Observing whether an Agent wait can resume does not load
message bodies or consume the queue; Kernel maps the source kind to the wake cause.

Each control record retains the immutable Fact watermark at the end of its
own atomic append. `StoreControlPage.fact_cursors` pairs those watermarks with
the returned records, and `durable_fact_seq` comes from the same read snapshot.
Anchors are nondecreasing in control order and cannot exceed the Fact tail.
For a single observed event sequence, Facts in one append precede that append's
controls. Controls sharing an anchor keep their control order. This is a
commit-order relation, independent of timestamps and caller timing; it adds no
control message to the model's conversation context.

A fork before a Turn or through a terminal Turn resolves its balanced
completed-Turn window and paired Fact and control horizons in one read
snapshot. A `BeforeStep` point instead identifies an exact Conversation model
intent in the invoking Turn. Its immutable cut contains all Facts before that
intent and the controls whose canonical Fact anchors fall within that prefix.
It includes the invoking Turn's balanced history prefix after the selected
complete Turns. No later sibling or message can advance the cut. An open
through-Turn or mismatched invoking identity is rejected. Historical references
and Agent-tree membership remain separate Store edges.

Command input is part of the canonical domain request digest. Every bound message
must appear immediately after that domain control in the same atomic append, with
identical identity, source, content and delivery intent. Extra unbound command
messages, missing messages and reordered or substituted payloads are rejected.

Reference maintenance reads bounded typed references persisted in each canonical
Domain snapshot, including ExtensionJournal. A control with one contributing
snapshot borrows its admitted set. When multiple snapshots contribute,
projection merges their edges in canonical order, retaining each edge once.
The writing Domain owner validates
these references with its state before admission. Store does not invoke plugin
code or reinterpret arbitrary strings as references. Historical business rules
cannot be rechecked without their plugin; canonical reference/index consistency
and CAS integrity remain independently verifiable.

Product purge previews distinguish `UncertainWork` (missing native settlement
evidence) from `Busy` (work that can still settle). Such a blocker does not admit
deletion or imply that retrying the mutation can resolve the native owner.

Explicit Session maintenance uses a sorted bounded selection with immutable Header
fingerprints and both durable cursors. It never expands to descendants or cancels
execution. The product must close its live owners before admitting retirement;
Store independently rechecks durable idleness, complete reference coverage and
incoming edges outside the explicit selection during initial admission.
An operation identity retains its original request and progress across restart.
Purge recovery retains only each selected execution location for product
authorization, not copies of the deleted Headers, configuration or workspace paths.
The immutable selection and tombstones remain necessary to reject identity reuse
and correlate repeated operations. Purge is logical deletion, not secure erasure
of SQLite free pages, WAL files or backups.
Persistent retirement tombstones survive Header deletion and reject resurrection.
Each deletion transaction admits at most 512 logical records and 64 MiB + 384 bytes
of stored payload. The extra 384 bytes accommodate a maximum-size Context checkpoint's
256-byte Session identity and two 64-byte digests. This excludes WAL and index overhead;
writer ownership is released between
batches. Session purge retains Agent CAS and Media objects. Object collection and
exclusive database compaction are separate operations with separate receipts.

Canonical reference indexes derive only from decoded Headers, controls, Facts and
canonical Domain reference sets. No plugin codec is needed. Missing, extra or
changed index edges are corruption, never proof of absence. All writes maintain
the edges in their canonical transaction and cannot
reference a retiring Session or deleting CAS object.

Model intent, start and settlement coordinates are unique by Session/Turn/effect/role
across the complete stored history. Append and atomic Agent commit enforce this
mechanical uniqueness in the same transaction as the Facts. Kernel validates
lifecycle ordering and exact Turn/purpose; it does not retain a set of every
completed model identity in a live Turn. A durable intent existence query supplies
the historical input for Kernel admission; providers may implement it through
bounded pages or their canonical-Fact index. Reusing an effect in a different
Turn is valid. A new intent must commit before dispatch.

`StoreError::Unsupported` identifies a missing provider or platform capability
before Store admission. It is distinct from malformed caller input (`Invalid`)
and from an uncertain durable write outcome.

Activity enumeration is a metadata-only live keyset over `(last_activity_ms,
SessionId)` descending, globally or within exact execution coordinates. It reads
neither transcript nor complete Headers and does not mount a Session. Within a
workspace, callers may restrict the page and its newest cursor to Sessions with
zero durable Facts. Accepted control records count independently. Each page
and its newest cursor share one read snapshot. Each activity row includes its
Session's durable Fact watermark and its latest indexed working-directory
change from that snapshot. Activity commits atomically with
the owning append and never regresses under wall-clock rollback. Header creation,
new human MessageAccepted controls (excluding same-commit queue successors),
TurnAccepted, ImageRequested, CancelRequested, ImageOutput, ToolResult,
ToolRejected and Conversation model settlements count. Every settlement contains
its qualifying Finished or Failed terminal event, including tool-only and
reasoning-only attempts; Context-compaction settlements do not count.
Other control and Fact kinds do not count.

Access batches are a required Store operation: 1..=256 unique Session identities
return ordered per-item location/protection results from one metadata snapshot.
Activity-cut batches likewise require 1..=64 unique identities and return each
Session's durable Fact tail and whether an open Turn exists. Successful cuts in
one batch share one read snapshot; separate batches need not share a horizon.
These batches and exact activity summaries accept distinct identities in caller
order. Once counts are bounded, batch, activation guard, pending mailbox
and open Turn checks establish uniqueness directly on strictly increasing
identities. Other orders use sorted borrowed identities and preserve the
caller's order.
Providers establish canonical-history validation before reading Turn indexes.
Missing, retired or corrupt Sessions are per-item errors; failure to admit or
read the batch is an outer error. Neither operation grants product authority.
Invalid selection diagnostics identify the access or activity-cut operation and
its cardinality and uniqueness requirements.

Complete ordering membership is a separate single-snapshot query returning at
most 1024 unique identities in ascending order. The provider can collect
these in any order. The complete seed groups coordinates in first-member
order. Count overflow returns an explicit
TooLarge result, never a truncated list masquerading as complete membership.
These indexes are projections of durable coordinates and records, not execution
or machine-use authority.
Creation-ordered recent pages, activity pages and complete membership accept an explicit bounded location
selection. Providers apply it inside the read snapshot, before row/byte limits
and newest-cursor selection. Unauthorized locations cannot consume a caller's
membership budget or appear as continuation metadata. Store treats the selector
as mechanical query data; its caller must retain the corresponding admission.

Exact message reads return only the selected indexed mailbox entry, including its
terminal state. They validate it against the durable control tail in the same
snapshot and never materialize or count unrelated pending message bodies.

Finite suffix capture returns a read-time Fact horizon from
the same metadata snapshot as its bounded backward page. The caller supplies
count and encoded-byte limits; providers check lengths before copying bodies,
including the first body. An oversized last Fact yields an empty omitted suffix.
This mechanical operation performs no conversation export or reference policy.

Finite forward windows likewise admit encoded lengths before copying any body.
They inspect at most 256 contiguous coordinates and retain at most the caller's
byte budget, including the first record. A record larger than the complete budget
is returned as an explicit length-only omission so a derived index can advance;
a record that merely exceeds the remaining budget is left for the next window.
The read-time durable horizon, returned interval, admitted bodies and omissions
come from one snapshot. This operation supplies no search or reference authority.

Evidence originals are resolved by exact Session and Fact sequence. The shared
resolver accepts only a ModelIntent's original inline section with matching
section, digest and byte length; reference chains are rejected. Consumers may
cache the resulting digest descriptors within the owning Store lifetime, bounded
independently of history size. Descriptors retain no evidence text. Fact decoding
still validates the original bytes at the durable boundary.
Consumers retaining one selected source can transfer its owned String after
the same binding check, releasing the other sections without copying that text.

The current writer refuses older pre-release stores and preserves the original database for the operator.
Request inspection can seek the preceding model intent of the same purpose
before a selected sequence without materializing intervening tool or model output.
Stores implement only the current `AGENT_STORE_SCHEMA_VERSION` defined in
[src/lib.rs](src/lib.rs). The [SQLite contract](../store-sqlite/README.md)
owns database preflight and file-preservation guarantees.

## Domain mutations

Domain state is canonical only in `DomainStateCommitted` controls. One record
contains all distinct-domain replacements for a bounded request, its expected
revisions and Kernel-assigned source. A receipt identifies that control and the
request digest. Domain head/as-of and request indexes retain control positions,
never a second authoritative state payload. A mutation starts with the heads
at or before its predecessor and advances only the domains it updates.
The projection consumes that ordered set. Distinct updates and disjoint
removals let each lookup select both the expected revision and its write slot.
Store does not invoke domain codecs.
For command controls, the retained invocation's expected control revision must
be the exact predecessor of that canonical control, in addition to each domain
replacement's revision check.

A mixed Turn mutation binds its exact contiguous same-append Fact span and a
digest of those Fact bodies. The request digest includes that body digest,
but excludes allocated sequences and timestamps. Store admission validates the
binding before either stream changes; cold validation checks the canonical
Fact interval again. A retry cannot change Facts while retaining the same
domain request identity. Baselines and external commands do not claim Turn Facts.

The initial generation selection is control one of the atomic fresh Header
commit, including an empty Domain set. Registered Sessions bind the Workspace
identity in that same initial generation. A durable command can start with the
selection alone. A first input publishes its acceptance with the selection.
Generation adoption can
introduce and explicitly remove Domains. Ordinary mutations require an existing
matching codec and exact predecessor revision. Same request identity with
different content conflicts. Querying a committed request recovers the exact
receipt after an unknown result. Selecting a historical state uses the paired
terminal control horizon, so later idle mutations cannot enter that fork.
A canonical control and update slot supply both the typed state and its
head. The Store matches each indexed position to that head, including the
revision, identity and snapshot size. It then checks the ordered set and total
size against the page bounds. No head can follow the latest domain update or
removal at the selected horizon. Consumers bind the selected
horizon and domain to their request:
an explicit cursor must match exactly, and a current-state read must select the
reported durable control tail. Structural page validation alone cannot distinguish
a valid historical page returned in place of current state.

A named version page reads a single Domain's snapshots newest first from
one inclusive control cut. Each returned position resolves to a canonical
replacement. A page includes at most the requested number of versions,
bounded so even full-size snapshots fit a control page. Membership at that
cut determines visibility. An absent name yields no versions, and a
replacement with no predecessor ends the history of the current registration.
Consumers can continue one control before the last replacement.

A reader of an authorized Session's inherited history captures its parent
intervals in replay order. Each interval binds the source and parent Headers
to the parent fingerprint, effective turns and Fact and control boundaries.
An `all` interval follows the parent's own inheritance. Other selections stop
the walk at that parent. A live proof lease pins validation while each read
still requires availability. A retained interval instead uses the surviving
descendant's grant. Forward and backward pages honor the caller's byte limit
and count within the cut, including ordinary first-record capacity reporting.

## Correlated terminal commits

Every terminal Fact is committed with one `TurnBoundaryRecorded` control in the
same `AtomicAgentCommit`. Each Session append contains at most one terminal;
its marker is the final control, names that exact Turn and Fact sequence, and
defines the terminal's control horizon. A marker without that same-append
terminal, a duplicate, a later business control, or a Fact-only terminal append
is rejected before mutation. Recovery repairs separate terminal boundaries in
separate appends. This permits one exact Fact/control prefix pair for every
completed historical Turn without inferring a control horizon from timestamps.

The terminal index retains both sequences from canonical records. Fork boundary
reads return that exact pair.
`none` inherits neither prefix; `all` and `N` use the selected terminal's control
horizon, so later idle commands cannot alter an already selected historical
cut. Index and offline validation reject missing, mismatched or fabricated
terminal correlations. The schema cutover is explicit; old database files are
preserved and never automatically rewritten.

Every conversation window includes the preparation, start and settlement
Facts for language attempts within its scanned range. The latest window
also includes pending message metadata, the
inbox pause flag and whether any accepted Turn remains open at its Fact
and control cursors. This state comes from the same snapshot even when the
window starts after acceptance or every scanned Fact is filtered out.
A window requested with an explicit backward cursor omits current inbox
and activity state. Neither read loads queued content.

Each review appears in the window containing its source model Fact. The
immediately preceding review is separate so an intent at the page edge
can identify its decision without fetching an older page.

Conversation windows report the number of earlier local Turns, excluding
a Turn split by the page edge. A prefix of imported exchanges contributes
one entry per exchange. Standalone compaction commands own no Turn.
A one-based outline lookup returns the acceptance sequence, first Human
input and final text-bearing conversation settlement for just that Turn.
An open Turn has no settled answer. For an import the single exchange
supplies both fields.

`inspect_session` is one bounded read snapshot of immutable Header, durable
Fact/control cursors, pending-message metadata, current Turn and activation
phase, and complete bounded descendant activity. It decodes no message bodies
or historical Facts. The Memory adapter holds one state lock; SQLite uses one
read transaction. Clients cannot reconstruct this contract by combining
independent reads across concurrent commits.

Agent subtree snapshots carry descendants in strict Session ID order. Validate
that order, the complete parent chain and owner correspondence at the Store
boundary. Readers can resolve a descendant directly in the ordered snapshot
without constructing another index.

Mailbox entries retain immutable delivery intent, original acceptance timestamp,
and an optional bound steering Turn separately from their mutable current
target. Pending next-Step completions and bound human steers can be
promoted at terminal settlement. A bound human steer retains the timestamp
and sequence of its queue slot. Completion notices take the
promotion timestamp and sequence. The decision depends on the projected
source, delivery, binding and queue position. Both adapters validate this
against the canonical control stream. A bound steer
requires the matching current activation in Running or Parked phase. Duplicate
queue operation IDs are invalid commits, not transient I/O failures; rejection
leaves both streams and all derived indexes unchanged.

Ready-message pages carry the authority-neutral source kind without message
bodies. The source kind comes from the same classifier as the mailbox index;
it does not replace canonical Session validation or continuation admission.
Missing mailbox rows and inconsistent ready routing remain corruption, including
the pagination lookahead row. Ordinary ready selection does not materialize a
pending mailbox merely to classify its selected message.

With the Session validation proof warm, fork `none` does not query completed
history, and fixed `Last(k)` selection visits only the bounded completed suffix.
The Store checks the invoking Turn identity and the selected Fact interval.
Cold canonical validation and work proportional to selected history
are outside that selection-work bound.

This crate owns the mechanical durable seam for Agent sessions. A Store accepts
one immutable header, contiguous compare-and-append Fact batches, bounded
reads, session enumeration for recovery, and immutable CAS objects.
Append and atomic-commit suffixes own `Arc<SessionFact>` handles. Transferring
or retrying a prepared suffix shares immutable payloads; adapters validate and
encode borrowed Facts. The Memory adapter retains those same allocations.
Read pages keep their separate bounded materialization contract.
Alongside
the canonical session sequence it transactionally maintains mechanical turn
membership and open/terminal indexes. Those indexes select durable bytes; they
do not apply effect transitions, classify recovery, or select a turn outcome.
The protocol-owned `store_fact_turn_role` classifier is the single authority
for acceptance, terminal, and in-turn event membership used by Store adapters.
One exact turn-boundary read validates and returns the indexed acceptance
sequence, optional typed terminal Fact, and read-time durable watermark without
materializing intervening event Facts. Each returned Fact must match the exact
session sequence and relational turn/kind selected by its index; typed JSON
validity alone is not an index proof. Kernel alone interprets the terminal outcome.
See [the Agent architecture](../docs/architecture.md).

`header` and recent-session listing validate bounded immutable metadata only;
they do not scan history or establish a historical validation proof.
`validate_session` explicitly checks the mechanical durable session invariants.
Execution, recovery, lineage, and control decisions require that proof before
using a cold Header. Callers retain `prepare_session` across canonical reads
used for these decisions. Turn, outcome, mailbox, domain, lineage, checkpoint,
and mutation boundaries establish the proof themselves.

Canonical Fact pages (forward, backward, window and suffix) and control pages
validate only their selected interval in one read snapshot: framing and byte
bounds, typed records, physical/logical coordinate agreement, contiguous progress,
and read-time watermarks. Control anchors remain nondecreasing across the
preceding cursor and within the page. These reads neither inspect unrelated history or derived indexes nor
establish a Session proof. A malformed selected record fails; unrelated dormant
corruption is left to explicit validation, indexed decisions and offline audit.
A backend may cache successful proofs within its exclusive writer lifetime;
metadata and canonical page reads neither fill nor touch that cache.

With a Session validation lease, a response review can project a forward
Fact interval. Its count and byte limits cover the original interval,
including skipped records. The cursor advances through the last scanned
Fact even on an empty result. Retain Turn acceptances with text, imported
exchanges, all claimed inputs, model settlements and every compaction
boundary. A Store may return additional Facts. The [reviewer](../auto-review/README.md)
owns the transcript and speaker rules.

Agent control commits compare both Fact and control watermarks and atomically
touch at most three sessions. A `MessageClaimed` control supplies its input Fact
from the canonical accepted message when the caller does not supply that Fact.
The Kernel chooses the message, Turn, Step, timestamp and exact Fact sequence;
Store only reconstructs the body and validates its pending state. Explicit Facts
and these references must form one contiguous suffix, with a unique claim per
message and Fact. Each supplied input naming a claimed message must use
that claim's exact Fact sequence. The Store checks the whole commit once
before I/O. It matches supplied inputs and earlier promotions against the
claim positions, then keeps only the ordered positions of referenced inputs
alongside the immutable append, including across a quiescence retry. Without
claims there is no promotion index. A suffix with only supplied Facts reads
directly from the caller's slice.
A bound steering message can be claimed by another Turn only after it has
been promoted. Promotion earlier in the same append counts for both
supplied and referenced inputs. The Store checks eligibility when the
promotion is applied. A later promotion cannot authorize an earlier claim.
The batch byte budget counts supplied payloads and references. SQLite resolves
one accepted body at a time inside the same transaction. The
[Session protocol](../session-protocol/README.md) moves that message into a
validated logical Fact with its exact byte length. Turn-origin domain receipts
include the expanded Fact in their span. Logical Fact readers retain their
existing byte bounds and representation.

`read_mailbox_selection` captures the Fact/control tails, pause flag and at most
one requested message body in one snapshot. Exact status reads select only that
message. Submission also selects the identity, source class and target of every
pending message, so the Kernel retains live execution leases and applies human
priority across the whole mailbox. A Step claim selects next-Step messages. A
waking claim includes those messages, its waking identity and same-command
siblings, and reports whether an ordinary next-Turn message is pending. These
identity lists have the mailbox cardinality bound. Kernel orders selected
next-Step inputs before waking inputs and claims them atomically.

Within each Session append, capacity and reservation
checks observe controls in sequence order, including slots released or consumed
earlier in that append. Admitting a message or reserving a child completion
without a free slot returns `StoreError::MailboxFull` and rolls back the
whole commit. The occupancy read counts pending messages and reserved
child completions together for callers that can omit an optional message.
The same activation transitions govern append
and replay. A claim binds one Turn, further claims keep that binding,
and Steer requires a matching Running or Parked Turn. Before settlement,
a child with a completion parent must have reserved a mailbox slot.
An independently owned plugin child has no completion parent.
The Store maintains mechanical indexes with
bounded query and atomic-update surfaces for ready messages, immutable
parent-child lineage, terminal Fact and control positions,
a byte-bounded prefix plus the exact pending-mailbox count and direct message
status, and the one currently active activation per session. The default mailbox
selection, payload page and summary represent an unpaused empty Session
with zero watermarks. A lightweight
mailbox summary returns the pending count, the count of non-waking injected
command inputs, the bounded ordered identities of
pending promotable next-Step messages and supersedable continuation inputs,
and Fact/control tails. Command admission uses these identities and counts even
when the pending bodies span multiple payload pages. Payload inspection reads pending messages,
optionally with one exact message status. Claim metadata selection separately
reports whether any ordinary next-Turn input is pending, so continuation
priority needs no unrelated message bodies. Ready-root pages contain distinct
Agent-tree IDs with waking input. Ready-message pages contain only waking
next-Turn messages. The scheduler checks ordering against the exclusive cursor
it supplied. Each page carries only the selected rows and continuation flag.
Every read uses one Store snapshot:
it never materializes the valid 64-message worst case at once, returns the Fact
and control tails observed by that snapshot, and lets callers reserve its fixed
page bound before I/O. Message admission
and status reads use that index rather than replaying an unbounded control
history. A single accepted message must fit a mailbox page. Its enclosing
control's checked length bounds the message. Only if that bound is too
large must the Store measure the inner value separately. The payload
inspection page charges the exact compact JSON bytes of each pending
message in order and stops at the first that does not fit. Its bound is
half the atomic batch byte limit. Exact status, claim and replay do not
retain page accounting on individual entries. This inspection page does not
limit the metadata selection used for claiming. A descendant
status snapshot reads one subtree's immutable membership, parent/path/task,
control watermarks, the last settlement control sequence, and open-Turn,
active-activation and waking-message flags
in one Store snapshot; Agent waits use it as their race-free
observation baseline. The settlement sequence is zero when absent and cannot
exceed the captured control tail. Backends maintain it atomically with appends;
the Kernel interprets an advancement inside its captured interval as completion.
Activation guards check exact ownership before applying
appends; quiescence guards check the resulting indexed state before committing.
The Kernel chooses policy and the Store proves these atomic conditions. Guard failures have
dedicated errors and are not encoded as synthetic Fact-sequence conflicts. This
prevents a parent settlement from racing a child claim.
Quiescence guards name a subtree root, not a previously enumerated list. Within
the same write transaction, after all appends, the Store checks every strict
descendant against all three busy indexes. This includes children introduced by
that transaction. The root may itself be newly created and is excluded.
Traversal rejects cycles and trees exceeding 256 nodes.
An append without a Header requires an existing Session. Its absence is
reported as `NotFound` before Fact or control cursor conflicts, identically in
the production backend and the shared in-memory contract fixture.
An active-activation lookup likewise returns `NotFound` for an absent Session;
`None` denotes an existing Session with no active activation.

The lineage index is derived from immutable Headers rather than trusting
duplicated root labels in writes. A child root must equal its parent's derived
root, and the Kernel derives every accepted mailbox message root from the
target's prepared Header before it can enter either mailbox or ready indexes.
The Store revalidates that derived root. Memory, SQLite, and offline verification
enforce the same rule.

Ordinary forward/backward Fact pages, per-turn Fact pages and control pages accept
an explicit count (1..512) and encoded-byte budget (1..64 MiB). The same snapshot
checks each stored length before copying or decoding its body. If the first
valid record exceeds the complete budget, ReadRequiresCapacity reports its exact
minimum_bytes with no body materialized. Later records that exceed the remaining
budget end a continuous short page; callers continue by cursor/has_more, never by
comparing the returned count with the requested count. ReadCapacity remains a
separate allocation-admission refusal. Oversized durable records remain Corrupt.
No separate size probe or durable length column is part of this contract.
`admit_page_record` owns the shared first-record refusal versus short-page rule
for implementations that have already validated their page limits and lengths.

An open-Turn page carries the durable Fact and control tails and the latest
working-directory change from the same snapshot, even
when the requested range is empty. Recovery uses those tails as commit
preconditions and resumes in the selected workspace.
Indexed Session activity summaries also carry both durable watermarks. Consumers
can identify a changed log from a single batch of metadata reads.

Forward and backward Session Fact reads, per-turn Fact reads, open-turn
enumeration, lexical session enumeration, lexical enumeration restricted to
sessions with open turns, and creation-time-ordered recent-session enumeration
are cursor-paginated with protocol-owned count and byte limits. Backward reads
take an exclusive sequence cursor and still return Facts in ascending sequence
order; a nonempty page ends at `before_seq - 1`, while only cursor one may
produce an empty page. Each backward page also reports the durable control
watermark from the same read snapshot as its Fact tail. The recent-session cursor is the exact descending
`(created_at_ms, session_id)` key; lexical enumeration remains the recovery
contract and is not reused for presentation. Startup recovery uses the
open-session index, so closed historical sessions do not impose Store calls or
decoding work. No Store method materializes an unbounded durable catalog.
Each recent-session row carries its validated bounded Header, last qualifying
activity time and both durable watermarks from the same Store read snapshot.
The optional `prompt_title` carries the first entered human text's short
label. Rows omit this field until they have a title.
Providers validate these rows at the Store boundary. Before following a
continuation, the consumer checks the page count and descending order
against the requested limit and its own exclusive cursor. Filtered-out
rows still advance the scan. Consumers can render a
catalog or compare log revisions without later Header or activity-summary reads.
The row contains no duplicate identity or execution coordinates beside its Header.

Context checkpoints are an optional cache, not canonical session state. The
Store preserves at most 64 MiB of opaque Context-owned bytes with a header
fingerprint and cursor. Installation requires the cursor to equal the durable
tail and the fingerprint to match the canonical header. A missing, stale, corrupt, or unsupported
checkpoint never changes Fact replay semantics.

A checkpoint target is the durable Fact tail in one snapshot with a terminal
Turn and a nonempty suffix after the supplied cursor. The suffix must reach
either the requested Fact count or the requested canonical Fact bytes. A zero
minimum admits any nonempty suffix. An unavailable target skips maintenance
without loading the suffix.

The Store also derives the latest instruction-baseline and skill-catalog
SHA-256 values from canonical input Facts. This bounded projection lets a cold
Kernel restore replacement suppression without replaying a whole closed
history; it is mechanical cache state, and offline verification recomputes it
from the Fact stream.

Activation starts must match the immutable Header's root, parent, and Agent
path. Store adapters enforce this relationship before committing any control
or index row; SQLite verification independently rechecks historical starts.

Inspection's pending-message metadata carries the immutable promotion capability
(Completion source or steering intent bound to a Turn), so a promoted Completion remains a valid
next-Turn route without materializing its payload.

## Prepared reads and scalar watermarks

`prepare_session` returns an opaque `SessionValidationLease` that keeps the
selected Session's successful mechanical validation available through ordinary
cache eviction. Cloning the lease shares the adapter's handle directly. It
grants no execution authority or snapshot isolation. Trusted
Store mutations preserve that proof within the same Store ownership lifetime.
`read_watermarks` reads one simultaneous pair of durable Fact/control cursors
without validating history or decoding payloads. Consumers use those cursors for
CAS; commits and indexed history operations retain their validation obligations.
`StoreSessionWatermarks` represents both a read snapshot and committed cursors.

Execution-owned descendant quiescence excludes independently owned branches.
Complete tree idleness includes them. Both guards validate membership and
activity in the committing transaction.

## Queue successors and receipts

A queue slot starts with the initial MessageId and survives Human replacement or
conversion. Each successor has a new MessageId, acceptance timestamp and control
sequence. Append-only successor controls retain the predecessor and inherit its
original ready-order key: root grouping, timestamp, SessionId and ready control
sequence. Neither original payload nor delivery intent is rewritten, including
prefixes already pinned by a fork. Steer promotion preserves that same order.
Withdrawal permits every pending source and never changes the original source.

Store admission removes the predecessor from the mailbox and scheduler before accepting the
successor in one transaction. A full 64-message mailbox can therefore replace an
entry without temporary capacity overflow; failure rolls the entire transaction
back. Store graph validation independently rejects a successor whose
predecessor is no longer pending or belongs to another slot. The successor
link, acceptance and successful receipt must be consecutive within one append.
A new append cannot continue a link from a previous batch. Typed controls
already validate receipt contents. The suffix check binds a withdrawal
to the immediately preceding cancellation and message ID. Discarding that
pending message checks its original slot against the receipt. A successor
also requires the predecessor's delivery, root and options. Conversion
preserves its content.

Each admitted queue operation retains a receipt of at most 4 KiB, indexed by
operation identity into the canonical control stream until Session deletion.
There is no lifetime receipt count limit. Both success and rejection must remain
replayable to distinguish an unknown outcome from a new request. Disk history may
grow with use; indexed reads and bounded append batches do not load that history
into memory. SQLite's offline verifier checks derived indices against canonical
controls. Receipt counts are an inspection/validation operation, not admission.
The Store returns a validated receipt for the requested operation, including
its control sequence and any successor boundary. Slot edits and explicit
resume share this index. For resume the scalar expected Control sequence is
the complete intent. The Kernel compares that scalar directly on retry.

`agent_message_exists` checks an indexed identity without loading message content.
It uses the Store's validated Session boundary; callers reserve only metadata
capacity for this probe. Full payload reads retain their separate byte budget.

`message_permits_promotion` owns the shared ingress promotion rule used by Store
validation and client projections. Source kind, resolved delivery and an exact
Turn binding determine the result; adapters do not duplicate that decision.

Complete order seeds dictionary-encode execution coordinates and carry a group
index and indexed last-activity key beside every SessionId. Both derive from the same read transaction, so a
flat view can reject cross-machine/workspace moves without reading all summaries.
Groups are unique, referenced and in first-member order. The caller applies its
publication byte limit after selecting authorized members and their groups.
Summary pages are independent later read snapshots.

CAS reads accept ByteAdmission, reserve in the actual owning worker before payload
allocation, and return RetainedBytes whose shared lease survives the last clone. Missing metadata or a missing
CAS file returns `NotFound`; malformed files and inconsistent metadata remain
`Corrupt`, and other filesystem faults remain `Io`.

CAS publication takes ownership of one producer buffer. The Store checks the
payload length and carries that buffer through hashing and installation.
It returns a non-serializable `PreparedCasObject` whose retained lease blocks
reclamation until the canonical referencing commit finishes. A new lease
for an existing descriptor checks its registry identity, length and deletion fence
without reading the payload; it never recreates a missing registry entry. It is
ownership, not a byte-integrity proof. Consumers must authenticate newly loaded
bytes with `read_cas`; a previously verified immutable cache can reuse its bytes. Active readers retain the same ownership through actual I/O,
including cancelled waiters. Agent CAS collection is explicit, checks complete
typed reference coverage, and admits one hash/generation under exclusive local
ownership plus a durable deleting receipt. Canonical appends reject deleting or
missing objects. Namespace removal and directory sync precede metadata removal;
completed old receipts cannot remove a later publication of the same hash.

Native canonical reference projection is shared by the derived edge index and
offline CAS inspection. Domain references are explicit canonical data;
inspection never infers references from opaque business fields. The derived
domain head stores the [compact snapshot length](../session-protocol/README.md).
Resolving a head checks that length against the canonical update.

Pending maintenance can be rediscovered through `StoreMaintenance` without a
remembered operation ID. Purge and CAS collection each expose a read-only,
lexically ordered page of at most 256 unfinished IDs, with an exclusive optional
after-ID cursor. Cursors and IDs read from durable keys use the same borrowed
identifier check as `MaintenanceOperationId` construction. A short page ends
the current scan. Concurrent completions may remove IDs. Discovery grants no mutation authority and never resumes work. Use the
existing binding/status methods and ordinary authorization before explicit retry.

Session access batches select 1..256 unique identities in caller order from one
metadata snapshot. Each result retains only SessionId, execution location and
optional protection scope. Providers validate each full bounded Header before
projection and release it before the next row. Per-item NotFound/Corrupt errors
remain ordered; a batch failure describes the whole snapshot. This seam grants
no access and does not validate historical Facts.

Edited-domain discovery pages through live Session IDs in lexical order. It
selects current heads with a revision greater than one and excludes retired
Sessions and removed domains. A domain first introduced by a later generation
can also have a revision greater than one. The read returns candidate identities.
Its consumer selects eligible work from their current typed state.

## Plugin child creation

A trusted creator can register an unseeded child before its first prompt. The
writer verifies the captured parent Header and immediate path, then publishes
the child and its tree entry together. An exact retry keeps the same Header.
The saved child binds its preset and permission ceiling at creation.

## Store schema version

`AGENT_STORE_SCHEMA_VERSION` is `79`. The [compact catalog](../store-sqlite/README.md)
has five tables and 18 columns. An open tail may contain multiple Zstandard
frames. Earlier
schemas are refused during read-only preflight without automatic migration.

### Independent fork retention

Each published independent fork owns one immutable inherited interval. A parent
can have at most 256 direct grants. Authorization starts at a live descendant,
crosses only authenticated intervals and continues through an intermediate
Session only for an All selection. Unpublished drafts can read live parents
under their owner's lease. The ordinary Session APIs never expose retired data.
Recorded quotes retain their exact CAS snapshots. Their source metadata has
no independent lifetime claim on another Session.

A completed purge can disclose retained lineage counts and bytes. Once
complete, its selection, locations and deletion and retention counters are
immutable. Physical cleanup after the last grant is independent of that receipt.

The Domain state page includes the first Fact's imported classification at
its durable Fact watermark. It stays false on an empty Session. Consumers use
the page that supplied the projection's state and generation.
