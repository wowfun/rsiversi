# rsi-agent-store-sqlite

The first acceptance or standalone command ends the initial
[imported conversation](../store-protocol/README.md) prefix. The merged
index already locates both. Fork selection needs neither another index
nor a scan of the transcript.

Atomic Session appends check retirement once in the writer transaction. One
indexed Session read supplies both expected-sequence comparisons. A newly
admitted Header starts with empty stream positions. The same transaction indexes
only the durable references declared by the typed Header, Fact or control.

Page, Turn and suffix reads keep each admitted Fact's position from the
index walk through materialization. One in-memory position identifies the
sequence, metadata and frame within that reader snapshot. Both backward
pages count scanned Facts before filtering the conversation projection.
After the frame and index agree, decode direct bodies with the Session
protocol's [indexed record decoders](../session-protocol/README.md#step-tool-selection).
An indexed body reuses the spelling and digests checked at admission.

[Review reads](../store-protocol/README.md) share the forward Fact page's
position walk, frame bounds, claim reconstruction and snapshot. Check
skipped direct records against their indexed lengths without decoding the
bodies. Review includes inline context claims along with mailbox claims.

Conversation and reference windows both retain imported exchanges.
The shared selector reads the body type directly from the canonical frame.
Backward conversation windows retain model and tool intents, starts and
settlements for the same request and activity projection as live sessions.
They include Step input decisions with an authored message and Step ends that
report the output token limit. They skip unrelated internal records, including
claim-only input decisions and prompt-free Step preparations, without
changing page cursors. Request evidence references stay unresolved during
projection. Opening an individual section resolves its original source.
The same Turn ordinals and imported prefix give the earlier Turn count.
One outline read resolves an ordinal through the hot or paged index, then
examines only the chosen Turn in bounded frame batches. There is no durable
outline copy, separate count table or catalog-wide log scan.

Live summary and access reads select the Header and check retirement in
one indexed statement. Access batches reuse that statement in one snapshot
and keep each Header's decode result in its own slot. After a successful
access read, an existing canonical validation proof may also remember that
the Session has started, runs locally and has no protection scope. Those
properties cannot change. Successful appends refresh a proof's recency
without clearing these properties. Eviction removes the entire proof.
An access batch reads only the remaining identities. When they are all
compact blanks the blank view suffices. A batch with every slot proven
needs only the Store's availability check. Opening a catalog with a
tombstone or starting the first retirement before its writer commit
disables reuse. A reader checks this after taking the proof snapshot
and again after reading any missing identities. If retirement overlaps
the read, the same transaction supplies the remaining Headers.
Access reads never create, pin or promote validation proofs.
The compact `sessions.meta_json` field `p` records only an inbox pause.
[Access](../store-protocol/README.md) uses the immutable Header protection
scope. `list_history_sources` and `history_sources_by_id` batch up to 256 live
`(SessionHeader, durable_fact_seq)` rows in one reader snapshot without adding
tables or columns. The [history cache](../../rsi/history/README.md) owns its separate FTS index.
`SqliteStore` exposes a monotonic `history_write_epoch` for SQLite row changes. A writer that changes rows
can invalidate the cache even if it later rolls back. Reads, writes affecting zero rows
and ordinary blank stubs keep the same epoch. Promotion changes the SQLite rows.
The SQLite reader takes ownership of each History request vector, including its Session IDs.
Batched history reads share one reader snapshot and one encoded-byte allowance across
the requested sources. The prepared Session log query binds only the Session
ID. It checks the metadata and log blob against their separate byte limits
before selecting either value. Forward Fact windows borrow the compressed
tail and Session metadata from the current SQLite row. A window finishes before
the statement advances and decompresses the tail only when selected.
Each window uses the live Session cut, the selected
index pages and the frames containing the admitted Facts and their claim
anchors. When both streams start in the open tail, the reader resolves
claims in that tail without planning cross-frame lookups. The admitted
extent bounds both the indexed and stored control lengths. A claim still
requires an indexed sequence and an acceptance at that sequence in the frame.
Mixed History batches capture compact Session membership through the first
catalog step. They release the compact read lock before decoding row
metadata or the Session index. The SQLite read transaction preserves the
same snapshot through the rest of the batch.
The ordered index walk passes each contiguous frame slice and its location
directly to the window. A fitting slice consumes its logical bytes
together. At a byte boundary the reader admits individual records, omits
only originals larger than a fresh allowance, and stops before a record
that fits only in the next batch. The reader retains the admitted positions
until materialization, including their sealed page or open tail. Multi-source
batches reuse the temporary position and open-tail control buffers between
sources. Their contents and control sequence state belong to one frame.
Neither cold nor warm windows consult or populate the execution
proof cache. The projection advances over non-reference Facts without
materializing their bodies. History and Turn excerpts omit inline plugin
and runtime context claims identified by the canonical prefix up to the
source tag. The check reads only the fixed tags and two bounded identifiers.
An escaped or unfamiliar prefix still goes through the normal decoder.
Canonical and Conversation reads keep both forms of context.
History and Outline size the initial result buffer for a prompt and an
answer per indexed Turn within the selected Fact budget. Tools, imports
and older paged Turns can grow the result as needed.
The durable index and frame readers check coordinate coverage and record
lengths before delivering either a projection or a canonical window.
Compact envelopes and claim references use canonical unsigned decimal
coordinates. Decode each field in one pass, checking overflow, leading
zeros and the exact delimiter before consuming the next field.
The Fact index decodes each length directly into the [protocol's bounded
value](../session-protocol/README.md). The wire representation stays an
unsigned integer.
Ordered Fact and control pages stop at the last requested coordinate in
each frame. In the open tail, Fact coordinates and control anchors locate
the first required line. Readers can pass over unrelated earlier lines
without parsing their envelopes. A Fact read can also pass over a line
with the control discriminator once no remaining claim needs a control
in that tail. Control pages and acceptance lookups pass over lines with
the Fact discriminator. The selected records must still match their physical
coordinates and byte lengths, including Facts omitted from a projection.
Claim references resolve their acceptance even when it precedes the page
or follows the claim. For a later acceptance in the open tail, continue
from the claim through the last required control. Unrelated envelopes
outside the selected interval cannot block the page.
The frame's size, checksum and final line terminator apply to the whole
frame. Full replay and offline verification inspect all records.
Multi-source History scans decode only the page directory, stream
coordinates, segments, tail and Turn bindings from the Session index.
They use the same directory, stream, frame and Turn identity checks as a
point read. Each hot Turn contributes its ID and acceptance coordinate.
The scan skips settlement state, model effect indexes and independent
mailbox, Domain, review and command indexes during JSON decoding. The projection
never enters the shared index cache. Single-source reads can reuse the
complete cached index.
Multi-source scans reuse one open-tail decode buffer within the
reader snapshot. An index that fits in the preceding tail can use that
same space until the next tail is decoded. Larger indexes and sealed
segments use separate buffers. The decoder limits each reused slice to
the new frame's declared raw length.
An attachment or execution read may reuse the last published Header selected
by either operation on this Store. The slot shares one immutable Header within
the 4 KiB decode-cache limit. It excludes editable blanks. The reader
selects the live row before publishing it under the same guard that excludes
retiring identities at commit. Contention falls back to a normal point read.
A tombstone leaves unrelated Headers usable, including on reopen. Summary
and recent-session reads select current metadata including both watermarks.
The process reuses at most 2,048 immutable decoded headers with exact
encoded keys of at most 4 KiB each (8 MiB of keys). Larger headers retain
the full durable input limit and skip both the lookup and the retained key.
Multi-Session History discovery and visibility batches borrow one read-only
view of those headers. Misses decode directly without retaining the rows.
Point reads can reuse the same entries during a scan. Adding a new entry
never waits for a scan to finish. Hits leave insertion order unchanged.
Every projection still checks its own identity and metadata against the header.
Only summaries and recent-session lists need to own the prompt title.
Identity, access, History, watermark and mailbox reads borrow unescaped
titles while validating the same metadata. History continues from the last scanned row even when
that row is blank and has no visible entry.
Recent and History pages compare the bounded SQLite text keys byte for byte
with the admitted Header ID and canonical execution coordinates. An exact
match establishes their syntax and encoding. History must independently
admit a Session key before returning a row error under it or advancing the
cursor past that row.
Recent pages read the bounded Header projection in creation order from
one index scan. When several location indexes contribute, merge only
Session IDs and creation times before reading the selected Headers.
Activity and manual-order reads scoped to an exact workspace use its
coordinates directly after SQLite matches the indexed key.
Unscoped Activity pages and exact summaries can reuse the preceding
row's typed coordinates when the bounded text matches the canonical
location and unescaped path byte for byte. Different keys and escaped
paths go through the full coordinate decoder. Reuse ends at the page
or batch boundary. An exact summary takes its requested Session ID
after comparing the bounded SQLite text directly with that ID's bytes.
Recent-session and activity pages capture the compact blank view at
the first SQLite step. They merge both sources by timestamp and Session
ID before decoding catalog Headers or metadata. A damaged Header or title
outside the returned page cannot block it.
Activity continuation keeps its head row open
until the page query starts in that snapshot. An empty head rules out
all matching catalog rows. Single-Session Fact, control, mailbox and Domain
reads borrow the checked Session row. This covers backward windows, Turn
boundaries and excerpts, feedback, suffixes, generation and version lookups.
The active SQLite statement pins the snapshot across nested page
lookups on that reader. Completion and errors release the row before the
connection returns to the pool. Operations spanning independent selections
and staged writes retain explicit transactions. Turn ordinals
follow acceptance order, independently of terminal order. Session validation
checks the open Turn rows in that order, walks Fact metadata for acceptance,
terminal and command coverage, and matches each terminal control through its
Fact's Turn ordinal. Settled offline verification reuses each decoded Fact's checked
ordinal to verify Turn boundaries and derived indexes in sequence. The same
pass checks indexed activity against the latest record and creation time.
It sums the original page counts before merging each Session's index and
compares the total with the physical rows. A structurally valid edit to unindexed
message text can pass this audit.

SQLite stores current Domain heads under Session and Domain names. The
Session index retains the current membership, active versions, generation
selection and latest Domain change. Current state and revision admission
use these positions from the same Session row as the watermarks. The
separate catalog supports discovery across Sessions and replay checks. A later change can move an older
position to a page that contains newer controls or only Facts. Historical
reads therefore use each position's own control sequence. They select the
last membership at the requested cut and resolve the selected names together,
including a named read only when its name belongs to that membership.
Every removal changes membership. The latest membership change and latest
versions of its active names therefore determine the Domain watermark,
including for a single requested name. An empty baseline at control 1
changes no head and leaves this watermark at zero. A lookup can stream one
descending page range for membership and one for versions and the generation,
independent of the number of selected names. A cold historical cut can
require examining all pages.

The index omits initial control sequences and revisions of one and
zero-based update slots of zero. All later values are explicit.
State pages resolve the indexed update slot in its canonical control.
They compare the selected name, version, revision, sequence and snapshot
length to the typed update before returning its identity. The 32-entry
read cache shares only the canonical updates and optional generation selection
from each control. It releases command arguments and input messages when the
control is decoded. Cache hits still compare each selected index position.
Metadata-only admission validates the indexed name and version directly.

A named version page reads the membership once and walks that name's
positions newest first, starting in the live Session index and continuing
through older prefixes on disk. One Session row and control reader
resolve the canonical replacements through the requested limit or the
registration's first version. Historical scans bypass the current-state
control cache.

Canonical replay verifies every membership change, including the initial
possibly empty name set, additions and removals. A removal changes membership
even when additions leave the count unchanged. This projection stores names
only. SQLite visits selected canonical controls in sequence order once per
distinct position shared by heads and the optional generation. It checks the
control kind and requested identity, rejects missing, oversized or mismatched
records and returns states in name order. Retained-state checks stay in the
write transaction so revision admission observes the same state as publication.
For each canonical request, replay checks its control position, originating
Turn and logical byte count in one indexed lookup.

Message feedback is stored once in its canonical control. The hot index and
its archived pages retain control positions in order for each local answer.
Replay folds changes in canonical order, checking each predecessor, the Fact
anchor on creation and the exact sequence of indexed positions per answer.
Replay keeps a predecessor only while that answer has another indexed change.
After Session validation, a read selects the last change and both watermarks
from one live snapshot. Fact-only pages cannot carry feedback positions.
The lookup skips these pages and scans contiguous runs of pages containing
controls in reverse. An append sees earlier changes
in its own batch.

A new Store acquires its exclusive writer lease at activation. Listing empty
session and recovery queues does not create a catalog, WAL or shared-memory
file. The first catalog operation requiring SQLite opens the database under
that lease. Existing catalogs undergo schema admission and recovery at startup.
A configured `SqliteStoreConfig::blank_backend` opens on the activation's
bound [storage hub](../../rsi-storage/core/README.md). Compositions that
load this backend independently set the same name as the hub's
`required_backend` so recovery runs against the supplying generation.
With that configuration, `save_blank` persists
eligible 0-fact ordinary root blank Sessions as compact `< 110 B` stubs in the
`Layout::Single` unit `"rsi.agent.blanks"` on that `StorageHubContract` backend,
deduplicating immutable `{c, p, s}` (coordinates, preset, `FrozenAgentSettings`)
templates by content fingerprint in table `"s"` and storing compact
`[created_at_ms, template_key]` stubs in table `"b"`. The initial read traverses
the unit in descending table and key order. It admits templates before
constructing a Session from each stub. A missing template or an invalid
record rejects the unit. Each stored template supplies one independent
[root Header template](../session-protocol/README.md), including when
stubs from several templates are interleaved. A template key locates
a candidate. Both the short and full key require an exact match of coordinates,
preset and frozen settings before reuse. Two conflicting occupied keys fail
the write as corrupt without changing existing identities. Eligibility reads
the validated Header directly. Lineage, protection, execution ownership,
delegation or an initial output contract exclude a Header from compact storage.
Reads include compact Sessions without creating `sessions.sqlite3`. When
a catalog exists, reopen probes only loaded compact IDs in one read
snapshot. An indexed lookup stops at the first matching Session or
tombstone. Either supersedes an unpruned stub.
Failure to complete the snapshot aborts open before any stub is retired.
An empty compact set requires no membership probes.

A single Session read checks for a compact entry before entering the catalog
reader queue. A hit supplies the pre-promotion result, including cursor and limit
errors. A miss observes any previously completed promotion in SQLite. The
first durable Fact/control append, checkpoint
write, or maintenance operation touching a blank Session atomically inserts its
Header into `sessions.sqlite3` within the same writer transaction before pruning
the stub. Cleanup queues each retired stub or template once, in retirement
order. Only the prefix confirmed by a successful storage write is removed.
Later promotions stay queued. An interrupted or failed cleanup leaves the
pending deletes for the next write or recovery on reopen.
The transaction borrows candidate identities from the request,
including fork ancestry. Only compact matches enter the promotion set.
An identity reached through multiple branches is inserted once. An aborted
promotion leaves the compact entry available. Promotions commit and retire
the in-memory entries under the same compact-store write lock. If SQLite
reports an error after commit, an autocommit lookup under that lock can
confirm the atomic promotion. Confirmed catalog rows then take precedence
over compact stubs on live reads as well as reopen. No such lock is needed to commit an ordinary
catalog write.

Point lookups, promotion checks and compact-only preflight use a published
presence bit. A miss on an empty compact store needs no read guard. The writer
publishes the first insertion and the last retirement under the write guard.
Access, activity and history selections that combine sources always hold
the compact view across the start of their SQLite read snapshot, even when
no compact entry is present. A selection answered entirely
by compact entries uses no catalog reader. History releases the view before
cold replay or Fact I/O. Listings use the same boundary, so a promoted
Session cannot appear twice or disappear between sources. ID pages seek
past the cursor. Time-ordered pages inspect matching compact keys but
materialize at most the page and one lookahead from each source. The activity
head covers the whole scope even after a cursor. Complete membership over
the manual-order bound returns `TooLarge`.
Offline inspection, index rebuild and compaction report zero work for a closed
Store that has only its writer lock. Its backup has a fresh, empty writer
lock so offline tools can recognize the destination. An unrelated directory
without a Store is rejected.
Within one active Store generation, the verified CAS read cache holds up to
128 immutable payloads and 8 MiB total. Populate it on the first SHA-256-verified
disk read. Publications alone consume no read-cache space. Larger bodies bypass
the cache. A hit requires the same digest and exact opened no-follow file identity
(`len`, `mtime`, `ctime`, and OS file identifier). Metadata drift, cold restart or
CAS deletion requires fresh verification. Readers share the immutable allocation
and retain independent [byte reservations](../../rsi-api/protocol/README.md).
The cache owns no caller admission.

CAS publication, reads and collection coordinate on a per-digest lease. Readers
and publishers may share one. A collector requires sole ownership. The table
keeps up to 1,024 reusable slots without object bytes. Only owners outside the
table count as active. An unseen digest at capacity reclaims inactive slots
before returning a capacity error.

The Store uses a hybrid durable layout combining concatenated checksummed
Zstandard Session logs (`sessions/<shard>/<sha256(session_id)>.log.zst`),
generation-numbered single-frame Context checkpoints
(`sessions/<shard>/<sha256(session_id)>.<gen>.ckpt.zst`) and a slim `512 B`-page
WAL SQLite catalog (`sessions.sqlite3`, 5 tables totaling `18` columns under
`PRAGMA table_list`, using `PRAGMA synchronous = NORMAL` during live steps with
an explicit `PRAGMA wal_checkpoint(TRUNCATE)` barrier on close and
maintenance). The writer starts a passive WAL checkpoint after 4,096 pages
(2 MiB of page data at 512 B). This batches repeated updates to hot Session
rows and reduces growth of the main file in small increments. With live
`NORMAL` synchronization, a larger batch can leave more recent changes
exposed to power loss between syncs. Concurrent readers can delay
reclamation. The threshold bounds neither transaction size nor the live WAL.
Clean close still truncates it.
Frame 0 of each Session log stores the immutable `SessionHeader`
as one JSON line. Each subsequent frame contains newline-terminated compact JSON
records. Event range reads and ordinary appends project the log state without
loading the immutable Header. Both append paths read the session head once in
the writer transaction and check the expected sequences before decoding the
compressed index. Index-only reads validate the same stream positions
and compressed tail framing while the SQLite row is borrowed. Ordinary readers
decode selected frames directly from that row. Writers and maintenance
can retain an owned tail beyond it.
Fact-only appends require the Fact sequence. Atomic Agent
appends also require the control sequence. Creation sets the initial activity
timestamp from the Header. A single typed decoder checks the compact
catalog metadata. The reader selects each requested text column once,
checks its SQLite type and byte bound while borrowed, and decodes UTF-8
only for a requested string. It owns fields retained beyond that row. The Header
projection checks the indexed location and path against the decoded Header
without serializing it again. New log lines copy the admitted body bytes into the Store's existing envelope.
A normalized input claim retains its compact acceptance reference. Recovered
records without retained bytes serialize the typed body. The writer projects
activity as it processes Facts
and controls. Each append updates the Session log, catalog metadata and any
qualifying activity together in one row update. Activity never regresses.
Appends without activity and explicit tail seals leave the activity indexes
untouched. The writer fetches the Header when it needs to emit Frame 0.
Offline verification compares that frame with the exact catalog bytes. A Fact carries
`k` ("f"), `s` (sequence), `ms` (timestamp) and `d` (the typed body). A control carries
`k` ("c"), `s`, `fs` (its Fact watermark), `ms` and `d`. Writers use this key
order so readers can locate records while skipping unselected bodies. Trusted
durable Fact reads check the frame length, sequence coordinates and Turn
ordinal against the committed SQLite index. [Operation counts](../../../fixtures/rsi/parity-bench/ceremony-spec.md)
include the compact JSON envelope parser for each line attempted, even a
malformed line. It admits the sequence, clock and optional watermark as canonical
unsigned decimal within the full u64 range. Before allocating a decoded
frame, the reader rejects zero control lengths and checks the physical
extent. Every control and its envelope must fit inside the frame, whose
raw limit is below the control page limit. Selected controls still pass
their own type and page limits. Direct records have a single length.
Only normalized claims contribute uncertainty to the extent.
The payload decoder runs separately for selected bodies. Copying already
encoded payload bytes into an envelope requires no second payload encoding.
Each applied SQL byte bound and each separate frame or page limit is
counted at the owner. Durable and wire reads share the same
[attempt decoder](../session-protocol/README.md). For the writer's leading
`model_attempt_settled` tag, the payload decoder reads the settlement fields
directly so the packed arrays enter the attempt decoder once. Other field
orders retain ordinary tagged Fact decoding. Both paths check the complete
body and stream grammar independently of the frame checksum. A direct Fact line is three
bytes longer than its flattened protocol value, including the final LF.
The reader compares those lengths without encoding the Fact again.
A referenced claim stores its acceptance sequence in place of the original
message. To restore the message, the reader requires a `message_accepted`
control object. It decodes the typed message directly. The other control
fields still pass JSON syntax, encoding and depth checks. Complete replay
checks their control semantics. The compact form has two bounded
identifiers and a single unsigned sequence. Noncanonical forms must pass
the Fact byte limit before the full decoder runs. The index counts
reconstructed protocol bytes.
The reader subtracts the actual envelope width from the bounded index
length, then requires the reconstructed body to fit that exact remainder.
Both append and replay use the
[Session protocol's claim measurement](../session-protocol/README.md).
The control index counts stored bytes
excluding compact envelope overhead, including any JSON body whitespace used
by the reader's page and replay limits.
The writer owns one active Session tail. At most 2 MiB, including buffer
capacities, the identifier, the optional log marker name and the writer's
append state, may survive a commit.
It moves the decoded tail and the exact catalog blob into the next append
only if Session identity and the borrowed SQLite blob match. The head and
index still come from the writer transaction. A mismatch, eviction, rollback
or seal drops the old buffers. A staged replacement becomes available only
after SQLite commits. Readers, recovery and offline verification always use
durable bytes. No cache state is persisted.

Each compressed value enters the decoder with its own admitted raw and
stored lengths. The index, open tail, sealed segment and Header readers
bound their own frames. Checkpoint metadata admits up to 64 MiB of
Context, with a positive stored length smaller than the original for
compressed data. Reserve the original length before reading the file.
The decoder verifies the checksum and exact output length for every frame.

Decoding a Session index establishes both contiguous stream ends in one
walk from the spill offsets through the sealed segments and open tail.
The open tail's indexed record lengths must fit its declared raw extent.
Readers share those checks and the immutable index for exact compressed
index bytes. Each catalog read checks the current tail frame's presence
and compressed length and compares both ends with the row's current
watermarks before exposing either one. Append conflicts still precede decoding.
A writer uses those admitted ends until it advances the streams in its transaction.
These checks neither open historical pages nor parse unselected bodies.
The process cache shares up to 16 slots between hot indexes and immutable
historical pages. Each key covers the exact compressed bytes including any
page bounds, at most 64 KiB. Search the slots newest first, skipping keys
of a different size or with a different frame trailer. Reuse requires the
same kind and a complete byte match. Replacing the least recently used
entry releases its decoded data after unlocking the cache.
A range scan admits at most the first 15 pages it visits to the shared
cache. It leaves a slot for the hot index and reads any remaining pages
directly. Historical lookups still read the current SQLite row in their snapshot.
A point lookup compares its bounds with the current directory even on
a hit. Historical ranges in either direction and full merges reuse their
prepared plans across Session IDs, page intervals and lookahead limits,
including after SQLite has gathered table statistics. Full merges decode
directly into owned pages for replay.
An append or seal takes an exact hot hit out of the cache. A reader
still holding the same index keeps its immutable snapshot through
copy-on-write. On a successful SQLite commit,
the writer can return the last appended Session's hot index under the
exact bytes it encoded. Its new stream ends come from appending the
records. Rollback discards this candidate. A merge takes ownership only
when the catalog actually refers to historical pages.

Sealed log frames belong to the reading snapshot. Their path, offset and
length do not establish their contents. Readers open the committed log,
check its bounds and decode checksummed bytes. A closed Store verification
or a later open always reads the current file, even in the same process.

Startup reclamation may discard idle Zstandard pools and the decoded index
cache. It skips unused or busy pools and frees detached entries
outside the pool locks. Each encoder class retains one idle context, each
decoder class up to two. Normal frame reads and writes do no idle tracking.

Intra-turn appends store the open tail ahead of the Session index in
`sessions.log_blob` (`[u32_le compressed_tail_len][tail][session_index]`,
empty `X''` when both are absent). The index describes one logical byte
stream of records. Its offsets ignore Zstandard frame boundaries, which
may fall inside a record or UTF-8 sequence. The writer divides this stream
into 192 KiB blocks and one optional shorter suffix, up to three checksummed
frames in total. The tail remains below 512 KiB raw and at most 512 KiB
compressed. Hot indexes and immutable index pages share their existing
length framing and admission limits.

On a cache hit the writer keeps the complete compressed blocks in the
catalog buffer and replaces only the suffix and index. It encodes the
hot index in spare space after the raw tail, then restores the tail length.
The same 2 MiB writer limit covers both retained capacities. On a miss it
decodes the entire bounded stream into space for both the committed bytes
and the incoming batch. The decoded length must match the index before
appending. A seal checks framing, Fact and control coordinates and counts
against the index whenever the tail contains a prefix restored from storage,
including after another append. For an exact cache hit built entirely by
the writer, the record bytes and index entries were produced together.
Sealing can coalesce those bytes directly into a
single `.log.zst` frame of about 512 KiB. Records of 36 KiB or more own
dedicated sealed frames. The writer borrows admitted records and assembles
one raw frame at a time. The Store admits contiguous suffixes against the
committed watermarks. The writer derives later frame starts from their
predecessors’ record counts. It appends each independent compressed frame to
one buffer per Session, recording the offsets and lengths in the index.
After index admission, the journal covers the entire contiguous write and
its sync.

All frames use Zstandard with a checksum. Frames below 4 KiB raw use
level 1. Larger frames use the static `session_log_dict.txt` dictionary
with a single level 2 encoder for indexes, open tails and sealed frames.
Each tier retains at most one compressor and two
decompressors across threads. A codec operation takes the first free slot
without waiting and returns the codec there on success. If all slots are
busy it uses a temporary codec. Idle reclamation skips active slots.
A multi-Session history scan prepares its live-row query once. The scan
reuses one decoder of each required kind for inline tails and hot indexes,
discards a decoder after failure and drops both slots when the snapshot
ends. These one-pass indexes bypass the shared 16-entry cache. Single
Session reads retain the shared cache and decoder pools.
The `SessionId` hex-digest cache holds at most 256 entries. Sealed log
extensions and newly created checkpoints sync file data and newly created shard
directory entries before their byte offsets or checkpoint generations commit in
SQLite. On Unix, creation and update both use the retained shard directory.
A writable open rejects links without following the name. Before any
write, the opened regular file must still match the current shard path.
Only logs with a zero committed length may be created on append. Each
validated transaction extends a Session at most once. Its rollback list
owns the same shard handles used for the writes. The log shard and staging
directory open relative to the same retained Sessions directory.
Under the writer lease, intent publication writes and syncs a private
`intent.tmp`, atomically renames it to its final name and syncs the staging directory
before any log extension. Recovery discards an unpublished temporary file and
reconciles every published intent. Before SQLite commit starts, rollback
uses the same committed lengths as recovery. It trims only excess bytes
and preserves the intent for exclusive recovery if the file is unavailable,
shorter than the committed prefix or cannot be restored and synced.
A commit error can arrive after SQLite has published the new lengths.
The writer leaves those logs and intents for recovery against the catalog.
It removes a newly written checkpoint after such an error only when an
autocommit read confirms the previous generation.

For one Session log extension the writer may keep the synced
`<sha256>.intent` after commit. It names only the Session. Recovery always
reads the committed length from SQLite. At most one such marker is retained.
Another extension may reuse it only if the freshly opened staging directory
and marker have the same native identities and timestamps, the file length
is unchanged and its bounded contents still match the exact Session ID.
Reopen markers read-only, validating the private Windows descriptor on the
opened handle. Inspecting an unchanged marker must preserve its version.
Every extension still syncs the log before SQLite commit. A different log,
a non-append writer operation or clean close retires the retained marker.
With multiple extensions or aborted writes the transaction owns cleanup.

Multi-session tail-seal batches (`<= 4,096` sessions per batch) stage one newline-delimited
`batch.intent`, write and sync `.log.zst` files concurrently through retained
relative handles shared by all sessions in each shard. At most 16 execution lanes
write disjoint slices of the batch, including the caller. They then sync deduplicated
shard directories concurrently before SQLite commit. The committed `tail_frame`
in `sessions.log_blob` remains authoritative across close, backup and reopen,
including when it uses the compression dictionary. Clean shutdown retires
superseded files. Before the WAL checkpoint it asks SQLite to release at
most 64 free pages (32 KiB) left by replaced overflow chains. This best-effort
step never reads Session rows, seals tails or rewrites the entire catalog.
Explicit `compact` seals
all open tails and vacuums the catalog. Target `purge` seals only the selected
tails. Aborted transactions and exclusive reopen reconcile both intent formats
from `sessions/staging`.
Unix log and checkpoint creation writes through the exclusively created file
descriptor. Store checks of an open file and its named regular entry compare
their device and inode on Unix.

The [current schema](../store-protocol/README.md#store-schema-version) stores
recovery and scheduling state in five `STRICT` tables.
- `sessions` (`7` cols): `(session_id, coordinates_key, created_at_ms, last_activity_ms, header_json, meta_json, log_blob)`. `coordinates_key` uses compact canonical JSON (`{"l":"L"|"S:<target>","p":"<path>"}`) to keep short keys inline on 512-byte SQLite pages. Longer paths can require overflow pages. `header_json` stays a direct bounded column for SQLite `BYTELENARG` size checks; `meta_json` (`<= 16 KiB`) stores compact JSON scalars (`fs`, `cs`, `lb`, `ls`, `p`, `t`, `ds`, `wd`, `ck`) so metadata, activity, readiness and checkpoint-head queries project only the data they use.
- `session_index_pages` (`3` cols, `WITHOUT ROWID`): `(session_id, page_seq, page_blob)` with `FOREIGN KEY (session_id) REFERENCES sessions(session_id) ON DELETE RESTRICT`. Each `page_blob` begins with a 32-byte little-endian `[first_fact_seq, end_fact_seq, first_control_seq, end_control_seq]` header mirrored in `SessionIndex.page_bounds` for historical Fact and control seeks. Catalog decoding checks the directory length against the stored page count once. A page read matches its header to the chosen directory entry. Binary search probes a logarithmic number of populated ranges. A stream with gaps also skips empty ranges encountered along the search path. Forward and backward Fact cursors begin on the covering page. Point and range reads in one snapshot share the last eight loaded pages in insertion order. Only a miss reads a bounded row by primary key.
- `reference_edges` (`3` cols, `WITHOUT ROWID`): `(source_key, target_key, target_bytes)` plus `incoming_references(target_key, source_key)`. `source_key` encodes `{session_id}\x01{h|f|c}{seq:016x}` (using ASCII `0x01` / `char(1)` with `0x02` / `char(2)` exclusive upper bound so SQLite `substr()`/`instr()` never truncate on NUL); `target_key` encodes `0:{target_session_id}` (session) or `1:{sha256}` (CAS), preserving session-before-CAS lexical ordering and prefix-bounded session deletion.
- `cas_objects` (`3` cols, `WITHOUT ROWID`): `(generation, sha256, byte_len)`. A digest identifies the current generation. Offline inspection streams this primary tree once in digest order and identifies malformed entries by their one-based position in that scan. SQLite checks `octet_length(sha256)` before returning a key. Inspection never uses a malformed digest as a file name or a paging key.
- `store_records` (`2` cols, `WITHOUT ROWID`): `(record_key, payload)` storing active cross-Session scheduling and maintenance records under fixed 3-byte kind prefixes (`ot:` open turns, `pm:` pending messages, `an:` agent nodes, `aa:` active activations, `dh:` domain heads, `po:` purge operations, `st:` session tombstones, `fr:` pending file reclamations, `cd:` CAS deletions) with primary or partial expression indexes for uniqueness and ordered cursor seeks without `TEMP B-TREE` sorts. Every `payload` read bounds `octet_length(payload)` in SQL before decoding; purge deletes Session-owned edges, pages and `store_records` rows before deleting the `sessions` row, and cold/offline validation checks that no orphaned `store_records` rows exist.

Schema 80 keeps the catalog at five tables and eighteen columns. The writer
checks prior schema versions before changing database or payload files.
The Session index has no independent script lifecycle or completion routing.

Per-Session active boundaries, recent mailbox metadata, Domain versions and
frame-offset directories live in the bounded compressed `session_index` inside
`sessions.log_blob` (`16 MiB` raw / `2 MiB` compressed symmetric admission),
with immutable history in `session_index_pages`. Once the index exceeds
96 KiB raw, move all sealed segment descriptors into one page. Its last
segment gives both stream ends, even if it has entries for only one stream.
This leaves the open tail and live state in the catalog. A Turn can move
only when the page covers both its terminal Fact and boundary control.
SQLite caps the complete log value before projecting it. The four-byte
tail length separates a compressed tail of at most 512 KiB from the
compressed index. The splitter admits each component once. The frame
decoders then check the declared raw sizes, expansion bounds and contents.
The current activation is projected once in `store_records`. Index spills do
not need a second activation history or lookup. Header and execution-owner JSON
projections check the stored byte length in SQLite before returning the text
for decoding. Page and frame admission validate physical extents before
allocating buffers, and metadata batches read validated catalog scalars without
opening dormant Session logs. Purge and checkpoint replacement record retired
external files under `fr:` records in `store_records` under a synced catalog
barrier and drain reader snapshot epochs before idempotent physical removal.
Each record names one Session and file generation. Generation zero identifies
the Session log during purge. Positive generations identify checkpoints. Under
the exclusive writer lease, recovery removes superseded checkpoints and then
clears their records together. A purge acknowledges only the files selected for
its operation.

Each Session row points to its latest working-directory control. The path lives
in the canonical control. Reading a Session with a change fetches its path by
the control primary key in the same snapshot. Cold validation checks the pointer
against control replay.

The Store uses the [Session Header](../session-protocol/README.md) with separate
history provenance and Agent execution ownership. A mailbox row retains routing, lifecycle and acceptance
coordinates. Body reads follow the indexed acceptance to its canonical control
in the same snapshot. Typed decoding transfers the accepted message, delivery,
bound Turn and root Session from that control. Cold and offline replay check
the projected routing fields. The protocol defines promotion eligibility
and order. A promotion in a validated writer transaction reads the pending
projection once. It updates only the ready cursor and does not fetch the
acceptance body. A missing, ineligible or already ready row rejects the
append. Settlement consumes the pending row in the same transaction. A
withdrawal compares its slot directly, without reading the message body.
An edit or conversion uses that same row to select the predecessor's
acceptance. A mismatch rolls back the removal and the rest of the append.
Pending rows use the protocol source and delivery enums with their
existing JSON tags. An acceptance inherits a slot only from the
immediately preceding successor
link in the same append. A slot read compares the latest pending and settled
acceptances, then materializes the selected row without looking it up again.
A Session inspection uses one snapshot of the live subtree, the root summary
and pending metadata. The summary supplies both durable positions. Only a root
with an open Turn or active activation needs the corresponding detail query.
The reader reuses the prepared subtree statement on its connection.
The bounded recursive query streams each reachable live member. Each
Agent node has one parent, so a cycle reachable from the requested root
must revisit that root. Both membership and activity reads reject a repeat.
The reader orders the returned descendants by Session ID in place. The
join bounds the Agent node payload before projecting its fields. The
reader checks each projected field against its byte limit while borrowed.
Only descendants need a parent, path, task name and execution owner.

On a validated Session, Step selection, inspection and summary read pending
metadata without loading acceptance bodies. Step selection and summary skip
the compressed log. Pending scans borrow identifiers from the current row and
retain only the fields the caller needs. Body selections and payload pages read
their watermarks and inbox state from the same log query. They borrow the
compressed tail for the duration of the lookup. Metadata-only reads keep the
metadata row open while selecting pending messages. Payload inspection
walks pending rows in acceptance order, counts the entire bounded queue and
decodes only the prefix (including the first non-fitting candidate) and any
requested identity. A requested pending message is decoded once, including
when the page contains it. An existence lookup observes pending membership
and settled history in a single read transaction, including when settlement
commits concurrently. Queue receipts use the same live-Session condition.
Agent control construction validates receipt content. The index checks operation
identity and uniqueness.

An inbox control read gets both watermarks, pause state and driver flags
from one prepared statement on a validated Session. When the caller requests
pending identities, the reader wraps that statement and the acceptance-order
query in one read transaction. Neither path needs message bodies.

A validated tail records the number of archived queue operations and the
ordinal of the first Turn still in the tail. A zero in either field rules out
older entries of that kind. An identity lookup checks the tail first and
reads older pages newest first only when they can hold a match. Command
positions follow Fact order. Domain request and queue operation lookups
select the control sequence and check the canonical record on read.

A latest conversation read shares the inspection query over the pending-message
index in the same read transaction as the tail. Only completed Turns can
spill to earlier index pages. The loaded tail index therefore also answers
whether a Turn is still open, without a second inspection. Older pages
skip both the queue query and this activity check.
A contiguous run of message acceptances shares one check of the validated
Agent root and mailbox occupancy, including reservations. A different
control ends the run. Subsequent inputs observe its effects. The writer
checks settled identities together across the tail and spilled pages, then
relies on the pending primary key for live duplicates. Any conflict rolls
back the append. Each bound steer still requires the current activation.

Within an atomic append, earlier controls in the same batch are available by
sequence as typed input. Reading a control from an earlier commit uses the
indexed frame in the transaction's SQLite snapshot. Both paths apply the
caller's control-size limit.
Claim selection reads the optional waking body and uses canonical command
provenance to group that command's inputs; other selected inputs carry only
identities and ordering coordinates. Canonical replay
checks the routing index against the original acceptance and later transitions.
The mailbox summary selects the first pending next-Step source in acceptance
order from that same index and snapshot, without reading the accepted content.
Queued input claims retain their Fact coordinates and a same-Session acceptance
reference, rather than another copy of content and attribution. The
[atomic Store contract](../store-protocol/README.md) lets claim controls supply
input Facts from already-durable acceptance. SQLite reconstructs and hashes
these bodies individually, then carries only acceptance coordinates into control
indexing. When the caller supplies an explicit input Fact, admission compares
that original typed Fact with acceptance before encoding its reference; it does
not validate a rehydrated substitute or reread a just-inserted Fact. Explicit
Facts also support same-append acceptance. Claims without a mailbox acceptance
remain inline.

When a Fact page or replay needs mailbox bodies from a frame, the reader locates
its control records in one traversal. Claims borrow the selected JSON until
decoding. A page moves each cross-frame acceptance's source and content
directly into its unique claim. Cross-frame replay keeps control locations
with the existing bounded control-frame cache.

The first control read in a frame uses its sequence and Fact watermark
to locate one line without decoding neighbours. Further point reads in
the same frame share line offsets. A mailbox read or atomic append
shares that reader across its selections. Canonical replay and point reads
derive the initial mailbox entry from the same typed acceptance. Only the
inspection page tracks remaining bytes under the
[mailbox contract](../store-protocol/README.md). Switching frames drops the prior
bytes. Each selection checks the requested byte bound and the index
watermark and decodes only its own body. Staged controls are borrowed
directly. The reader and open log file never outlive the operation.
Each open log covers one snapshot. Its length must cover the committed
watermark. Each selected segment must fit that watermark. Adjacent sealed
reads use the current file position. Gaps and backward reads seek to the
indexed byte offset.

Control pages retain admitted positions in order and write records and
Fact cursors straight to the result. Only metadata is needed to reject a
record at the byte boundary. Domain, reference and purge scans
consume selected controls in sequence and release each body after use.

Atomic append stages Facts in contiguous sequence order with their index
metadata. Claim controls use the Fact sequence to address the corresponding
slot even when control order differs. Its metadata holds the acceptance
coordinate. A referenced claim takes its queue position and target from
the same pending row that selects the acceptance. Settlement deletes
the pending key at the claim control so preceding admissions see the
original occupancy. An inline input borrows the caller's Fact until the matching
control checks the body and records that coordinate. The Store checks
durable tail metadata when loading the catalog row.
Sealing transfers the frame's metadata into the index.

All Fact reads return self-contained logical values. Internal selections supply
increasing Fact coordinates. The first selected Fact and earliest required
acceptance determine where to start in a catalog tail, sealed frame or paged
frame. The reader scans adjacent selections in order, including gaps in
filtered pages. An absent or
out-of-order selected Fact is corruption. The reader groups required acceptances
by frame and decompresses each touched segment once per batch. The acceptance
may physically follow its claim in a shared append. The reader selects it by
control sequence and decodes the message projection for that claim.
Canonical control replay validates its routing and options. Both indexed
selection and canonical validation reject out-of-range logical lengths
before decoding Fact bodies. The reader compares the decoded Turn directly
with the hot or paged index entry when admitting the Fact to the result.
Verification compares the stored outgoing edges with the other Sessions and CAS
objects referenced by each typed record and checks that every indexed edge has a canonical source.
Offline verification checks those edges during its existing canonical scan.
For each live Session, offline verification and reference-index rebuilding
read the log state once. Control and Fact replay share its merged index. With
no spilled pages, the decoded catalog index is already the complete index.
Offline rebuild writes the edges in one transaction after read-only preflight.
Purge removes Facts before their
accepted controls. Unsupported schemas are rejected during
read-only preflight; no automatic migration or reset is performed.
The Session row projects inbox suspension from canonical controls. Ready queries
filter suspended Sessions without rewriting their message candidates. Canonical
validation compares the stored flag with control replay. Each reader reuses
prepared statements for first and subsequent pages of roots and messages.
Mailbox, child, subtree, Session catalog and recovery reads keep the index
seeks and bounded lookahead independent of which Session and page size
the caller binds. Changing those parameters alone must not recompile the
statements.

An open-Turn page borrows the live Session metadata while it walks the
ordered index range on the same reader. Both statements share the snapshot.
The same decoded metadata supplies the watermarks and current working
directory. Canonical validation and append admit directory changes only
for local Sessions. Reading the page needs no Header decode. It retains
only requested Turns, without reserving space for missing rows or sorting
in SQLite.
Each control row also stores its committing append's final Fact watermark.
Append writes this anchor in the canonical transaction. Cold validation checks
anchor order and the Fact tail before exposing a control page. Presentation can
therefore merge the streams without relying on a wall clock or a live process.

Diagnostic lane samples label the owning mechanical operation explicitly.
Labels distinguish access batches, activity cuts, Headers, Fact pages, domain
states and durable watermarks without inferring caller purpose from a result type or page
size. Admission, scheduling, worker and JSON-decode durations remain report-only;
deterministic tests assert operation and decode counts. Reader concurrency stays
at two pending evidence that a different policy improves the mixed workload; the
first reader opens with the database, the second opens lazily on first concurrent
read, and both writer and reader connections bound SQLite page cache to
`PRAGMA cache_size = -512` (`512 KiB`).

`RSI_STORE_BENCH_LIVE_ONLY=1` times 100 successive atomic Turn
commits to one active Session after a 45-Fact prefix. Fixture construction
and final offline verification are outside the samples.

`RSI_STORE_BENCH_SEAL_ONLY=1` runs the optimized `store_scaling` benchmark
with a short tail and a transaction that crosses the 512 KiB seal threshold.
Each case reports append latency, logical bytes before and after offline
compaction, and the time for compaction including final verification.
Use a separate 45-Turn `session-storage` run for stopped allocation.
Normal close and explicit compaction exercise different write paths.

`RSI_STORE_BENCH_ACTIVITY_ONLY=1` compares sequential and batched activity reads
on the same validated 128-Session fixture. `RSI_STORE_BENCH_EVIDENCE` retains the
bounded raw lane samples; cold validation is reported separately from warm reads.

The ignored `compare_referenced_and_inline_claim_storage` test accepts an explicit
`RSI_STORE_CLAIM_BENCH_OUTPUT` JSON path. It compares identical logical Facts with
referenced and inline claim encodings, alternating read order and reporting
database bytes and latency without a nondeterministic timing gate. Its cold
samples reopen the Store and validate the Session; they do not flush OS caches.

An activity-cut batch checks up to 64 canonical-history proofs under one
short cache lock before its single snapshot query. Misses follow the existing
validation path sequentially after the guard drops. A fully cold batch can
require 64 validation jobs, with latency dependent on each Session's history.
The batch retains each validation result with its Session ID through the query.
It neither takes pin slots nor repopulates the cache after eviction.

Session maintenance persists operation receipts and retirement tombstones outside
Session-owned rows. An outgoing reference stores its source position, target
identity and, for CAS objects, its byte length. The index retains other
Sessions and CAS objects. References to the source Session remain in its
canonical record and add no index rows. Only records with an outgoing edge
need a source key and insert statement. All edges from one record share both.
Purging that Session removes the source and target together.
Maintenance retains a bounded, checksummed execution-location projection for purge
recovery instead of complete Header copies. It is collected during the same
admission read as the immutable selection. Protected Headers are never admitted.
Preview and admission read the Header, both tails, retirement and durable
work status together for each target. Only admission retains the selected
locations. Incoming references compare their borrowed source IDs directly
with the already sorted selection.
Each purge transaction reads its bounded operation record once and derives
selection, execution locations, completion and counters from that record.
A binding check uses the exact stored request and location bytes.
It walks that operation's tombstones in immutable target order, checking the
exact selection, status and both durable tails. A cursor stays within
that selection, with controls following the final Fact. The writer uses
the verified Session IDs and cursors directly for this batch. Each lookup
of a surviving Session's bounded Header projection uses the Session primary
key on both admitted table layouts,
including after `ANALYZE`. The same pass determines whether deletion work remains.
Fact and control cursors measure mechanical deletion. Completion records
the disposition of each selected Session with its operation.
A single partial index orders pending purges, deleting CAS receipts
and waiting activations by their existing record keys.
Each family occupies a disjoint range. Membership depends only on that
family's predicate, so unrelated payloads need no JSON decoding. Completed
receipts and unrelated mailbox traffic do not enlarge a recovery scan.
Offline maintenance checks only the retirement ranges and file reclaims.
A second partial index orders Agent nodes and active mailbox reservations
by parent and then by the record key inherited from the primary tree.
Child selection and slot accounting each seek their own range for that parent.
These reads name the corresponding partial index explicitly. Even with skewed
planner statistics, an empty page cannot require walking unrelated parents
or inactive rows of a busy family.
Cold Session validation opens its dedicated read connection on first use under
the Store's writer lease. Subsequent validations reuse it with the same busy
timeout. Opening the Store still validates an existing database schema.
A Session replay reads the Header, catalog fields and compressed index
together. Control validation and a full Fact audit share this snapshot's
decoded metadata, including both watermarks, pause and working directory,
last settlement, checkpoint and prompt title. Each projection is still
checked against its canonical records.

Open holds an exclusive OS writer lease across all Store connections and CAS jobs,
so a second Store process cannot publish or collect objects concurrently.
A new Store generation establishes full reference coverage before deletion.
For an interrupted purge, this audit visits retiring Sessions one at a time
and checks only the records after each committed purge cursor, in batches of
up to 256 coordinates.
Maintenance audits retain the writer lane through one immediate transaction and
proof publication; ordinary readers remain independent. A successful audit is
cached against the writer's commit-attempt counter and SQLite data version.
A maintenance request installs this tracking on its writer before opening the audit transaction.
Earlier session writes need no reference-proof lock or commit callback.
Successful Store-owned transactions maintain the cached proof.
A refused writer call whose transaction rolled back preserves it. Failed calls
that attempted a commit and unaccounted changes invalidate it. The proof's own
stamp must match external writes; sampling a newer stamp cannot authenticate them.
Reopen always requires a new audit. The first audit temporarily queues writes,
avoiding repeated full scans under continuous appends. Foreign SQLite lock
contention remains a pre-admission refusal. Domain snapshots carry their canonical
reference sets; maintenance and reference rebuilding need no executable plugin.
Subsequent batches authenticate that operation's immutable binding and only the
canonical records selected for deletion, in the same bounded writer transaction.
Before releasing any selected Session, the batch visits the operation’s
tombstones once for active records. Each selected ID supplies three
primary-key ranges for domain heads, pending messages and open turns,
and two point lookups for activation and Agent-node state. Both the row
and byte limits apply across active records, checkpoints, Facts, controls,
index pages and Headers. An item that fits only in the next batch stays
uncharged until then. The batch collects only admitted keys before
mutating that table.
A forward scan of each selected Fact and control range supplies the stored
edge charges before decoding bodies. Only records with outgoing edges
need an individual comparison. Each required edge must match at its own
source. Deleting the admitted prefix in the same transaction must remove
exactly that many rows, so an extra edge at any position aborts the batch.
Only a Session whose Fact and control records are gone can release its
index pages. Select that Session's next primary-key prefix and remove the
admitted pages together, before deleting its Header. Removing a Header
or its selected checkpoint must queue that file for its own operation
in the same transaction. A prior claim on that file aborts the batch.
A batch that began with Sessions and queued no files cannot have removed
its last Header. Reclamation confirms completion on the current snapshot
when it returns to the writer. On restart a purge may unlink only files
for Sessions in its verified selection, and never a log that still has
a Header or a checkpoint still named by its Session. Startup reclamation
without a purge may remove only superseded checkpoint generations.
Recovery checks the pending rows before unlinking any of their files.
New claims come directly from the transaction that released each file.
Reclamation generations, open-turn sequences and reference positions
use exactly 16 lowercase hexadecimal digits. Each position must have a
single spelling for range order and exact deletion.
The last Header delete also checks for any leftover edges from that Session. Corruption in a
later batch prevents that batch, without undoing earlier completed batches.
Transactional append rejects new references to tombstoned Sessions. Batches do not
replay unrelated or unselected surviving history.
New CAS collection and previews require that current coverage proof, so collecting
a page of objects does not replay the entire Store for each hash. Resuming an existing
Deleting receipt uses its original generation binding and per-hash ownership; its
durable fence already rejects new references. Completed purge bindings remain part
of full validation because they permanently authenticate retired identities.
Deletion stages select bounded rows through Session indexes without a global rowid
sort. Tombstones have an operation/Session index for repeated batch selection.
Deletion admission checks its current reference proof in the immediate writer
transaction. All canonical appends maintain complete reference coverage and reject
references to retiring Sessions or deleting CAS objects, without a persisted
reference-policy switch.
Retiring Sessions are unavailable to normal readers/writers, including old cached
validation leases. Batch limits describe stored payload and logical records, not
WAL growth, physical file shrinkage or a wall-clock deadline.
Batch receipts read observational free-page and CAS-count statistics after the
writer transaction commits; these statistics do not extend the deletion lock.
Header and model-intent reads check retirement in the same SQLite read snapshot
as their result, so a concurrent tombstone cannot split admission from observation.
All Session data reads enforce availability in their data snapshot. A cached
proof of canonical integrity also requires fresh availability evidence.
The serial writer checks the Store's retirement flag inside its transaction.
Opening the catalog initializes it from the tombstone range. The first
retirement sets it before committing. Until then, a Session append or
blank save needs no tombstone lookup for its source. Once set, writers
use the prepared point check in their own transaction. A rolled-back
retirement can leave that check enabled. Incoming edge targets and
offline writes always use the point check.
Ordinary warm reads do not dispatch a separate retirement query. Standalone
validation and preparation still check availability before returning a lease.
Indexed model-intent, Domain request, creator, queue-slot and queue-count
reads select the live Session row directly. An active activation lookup
selects the optional record and checks the tombstone in one statement,
including on a miss. Manual compaction looks up a
tombstone separately only on a miss, to distinguish an unknown Session
from a retired one. Checkpoint publication checks the live row in its writer
transaction before creating the checkpoint file.
The collection preview seeks the existing deletion index by object hash for
each unreferenced candidate. A pending unlink excludes the hash. A completed
deletion of an older generation leaves a republished object eligible.
Readers and publishers of one hash share a lease until its last holder exits.
A collector needs the hash exclusively. The Store tracks up to 1,024 live
hashes, reclaiming expired weak entries before adding a lease. Dispatched work
retains its lease if its caller disappears.
A collector checks the operation receipt in its writer transaction. A competing
hash lease still permits replay of a completed receipt for the same target.
GC authenticates the durable object generation and absence of references before
unlinking its no-follow regular-file entry. Damaged bytes do not prevent disposal
of an unreferenced object; file type, namespace and unlink failures remain errors.

Recent-session pages select bounded Header projections in the same ordered query.
They share the ordinary Header decoder and integrity checks, without one extra
query per result or decoding an unbounded JSON value. The decoder retains the
already selected activity time and Fact/control watermarks in each returned row;
the Header and these scalars describe that same SQLite snapshot.
The first human text label is projected in the Fact append transaction. Once
present, later appends skip label extraction. Recent listings and activity
queries read the bounded label alongside their other metadata.

Both append paths index each Fact in sequence. A new Session starts with the
canonical empty metadata object `{}`. Creation reuses the connection's
prepared insert. Every open Turn stays in the hot index. Acceptance and
terminal writes reuse prepared statements to maintain the open-Turn rows
in the same transaction. Between them, events use the validated index and changes
from earlier Facts in this batch. They need no separate SQL membership read.
ModelIntent, ModelStarted and ModelAttemptSettled must have unique
Session/Turn/effect/role coordinates across the open Turn's current and
spilled effects. A duplicate invalidates the entire transaction.
A closed Turn accepts no more stages. At closure the writer replaces
its stage map with sorted intent IDs for exact lookup, unless effects
already span pages or may need spilling. Closure never rewrites an
immutable page. The canonical Fact stream retains all stages.
Verification checks the entire map or the exact ordered intent set
against those Facts independently of the writer's spill threshold.
Spilled effects must be reachable through their indexed Turn.
Verification releases the reconstructed map at each terminal.

Public Store preparation and open require native filesystem protection on Unix
or a [fixed Windows volume with persistent ACLs](../../rsi-files/native-fs/README.md).
Windows validates exact no-reparse paths, private
TokenUser owner/protected DACLs, handle-based directory publication and a retained
namespace pin through the Store and blocking I/O. CAS creation is atomically
private; reads retain no-follow native files and publication failures propagate.
CAS staging, immutable publication, cleanup and directory sync retain the same
directory authorities through the operation, including if their pathnames change.
On Windows, the Store root uses its existing private `.writer.lock` as the
namespace anchor. Opening it for verification or refusing an older format
preserves the directory entries written on other hosts.
The persistent empty private `.rsi-namespace-pin` in CAS and staging
is namespace protection state. CAS inspection recognizes it only after no-follow
private-file validation and an empty-length check; invalid guards remain issues.
Startup staging cleanup retains this guard and refuses invalid guard state.
Offline verification/inspection retain the same native namespace protection.
Archival reset requires Unix rename-under-lease semantics and refuses on Windows
before filesystem effects. Other platforms reject native acquisition before I/O.
Static absolute-root validation precedes platform admission without I/O:
malformed input returns `StoreError::Invalid`; valid unsupported acquisition
returns `StoreError::Unsupported`. Factory preparation projects these as
`MetaError::InvalidInput` and `MetaError::Activation` respectively.
Default tests keep pure SQL, cache and codec invariants portable;
tests that acquire this native backend run on their stated Unix or Windows target.
Windows native acceptance covers private publication, exclusive writer ownership,
CAS integrity, schema refusal and reopen; Unix-only process-crash and descriptor
tests remain distinct.

Every Session row carries its execution coordinates and activity projection.
Append updates activity in the canonical transaction using the Store protocol's
closed activity whitelist. Activity and complete membership reads select bounded
scalar metadata without decoding Headers, validating history or mounting Sessions.
Activity pages continue by an index range. Within one snapshot, merge
the ordered compact and catalog rows by timestamp and Session identity.
Only selected catalog rows need decoded coordinates and metadata. One
additional row establishes whether a page continues. On continuation the
head lookup reads just the newest identity and timestamp in that scope.
An exact workspace must belong to the selected locations. The
coordinate index supplies the equality constraint, so the reader can use the
caller's typed coordinates for every match. Location-only filters use expression
indexes. Multi-location activity and recent pages bound each ordered index range
before merging candidates.

One SQLite statement supplies complete catalog membership. The compact read
guard spans the start of its snapshot. SQLite uses the same coordinate or
location indexes, with one limit across all selected locations. A single overflow
row rules out a complete result. The Store orders a complete set by identity after
combining it with compact entries. No cursor crosses that snapshot.
Exact activity summaries and validated activity cuts use one SQLite statement
snapshot per identity batch. Each operation reuses one prepared statement
per reader across all admitted batch sizes. The reader binds only the requested
identities and limits the input rows before the join to the batch length.
A requested identity absent from the catalog still has a row in the caller's
order. Summaries read no Headers. Cuts retain the validated Session proofs
through the read.

The hot index and its spilled pages admit the first member of each Fact
tuple as a nonzero length within the protocol ceiling. Appends take that
length from the admitted Fact. Selection uses these lengths directly.
The reader still checks the exact body and frame against the committed
entry before returning a Fact.

Forward Fact windows use indexed logical lengths to select up to 256 coordinates
within the caller's byte budget. A Fact that fits the remaining budget can
be selected immediately. Otherwise the window stops, except that a Fact
larger than the entire original budget advances the cursor and is reported
by sequence and length. Suffix reads walk lengths backward and return
the admitted contiguous range in ascending order. Both paths select and decode
in one snapshot, skipping unselected bodies within shared frames. Contiguous
Fact and control reads stop at the requested row count without opening the
next index page. Turn-filtered reads can look ahead to report another match.

CAS reads, retention and reference admission consult the publication and its
pending deletion in one indexed query. Deletion blocks access even if the
publication is missing. Reads enforce the exact registered length as the
physical file-read ceiling before allocating file contents.
A replaced or oversized file cannot consume the Store-wide CAS maximum through
a smaller reference. Digest verification still follows the bounded read.

CAS publication acknowledges success only after its required filesystem
operations succeed. New objects synchronize their file before publishing its
name, then remove the temporary name and synchronize staging and CAS directories
on Unix. Reusing an existing object verifies and synchronizes the same open file
and the CAS directory; readable matching bytes alone do not establish durability.
The per-hash lease keeps a matching published generation live during a
repeat put. That put needs no SQLite writer. Concurrent first puts check
for a conflicting publication under writer ownership.
A digest's publication history
does not prove durability of the currently opened filesystem object.
Each reuse compares the entire bounded body and performs the required syncs in
one publication lane. Payload reads have a separate single-slot lane, so a slow
publication does not occupy their admission permit. Both dispatched lanes retain
the root writer lease until the actual file operation completes, even if its
waiter disappears. Publication computes the candidate digest once internally;
callers cannot supply an unrelated digest name.
An admitted object read decodes the requested name before opening it and
compares the binary digest with the returned bytes. Equal-length corruption
fails the read.
Any failed publication step prevents new metadata publication. An unregistered
complete object may remain and can be reused only after successful synchronization.
Staging cleanup is separate from existing-object publication.

`SqliteStore::inspect_cas` is an explicit offline, read-only inspection under the
existing writer lease, with the same no-create and nonempty-WAL refusal as
`verify`. Default `Metadata` mode reports bounded registry/file observations;
optional `Full` mode also hashes registered bodies and checks typed
frozen-reference addresses in canonical Facts and controls. It does not interpret
opaque domain payloads or change lightweight `verify`. Inspection streams bounded
events to a visitor and reports completion, cancellation or visitor stop; fatal
errors retain partial counts. It retains no global object inventory and never
deletes files, including metadata-owned abandoned captures. Interrupted inspection
can restart safely but has no persistent directory cursor. This synchronous API
performs blocking database and filesystem work, including full-body hashing in
`Full` mode. Async callers must run it on a blocking worker. Dropping that worker's
join handle does not stop inspection: cancel the supplied token and await the
worker to release its lease. Cancellation is cooperative between rows, entries
and hash chunks, and cannot interrupt an active syscall or visitor callback.

SQLite and filesystem-CAS ordinary plugin for
`rsi-agent-store-protocol`. Opening the Store acquires one cross-process writer
lease for the entire root before recovery reads. Only the current schema is
accepted. The exact schema is checked before writer startup or CAS cleanup.
A checkpointed database opens immutably. If the WAL contains commits, SQLite
reads them with a private WAL index and checkpoint-on-close disabled. Rejection
neither changes catalog or staging bytes nor creates WAL or shared-memory files.
Copies missing the optional writer lock are checked before creating it and
admitted under the same lease as any other root. Open validates root ownership and the exact schema without
scanning dormant session history. Header and recent-session reads validate only bounded immutable metadata.
The factory retains one startup failure category and its configured root for its
direct owner. Schema diagnostics include expected and actual versions; other
categories omit backend text and stored content. Taking the diagnostic consumes
it. Generic Profile diagnostics remain redacted.

Explicit `SqliteStore::reset_and_open` bypasses schema interpretation, acquires
the existing root's writer lease, and atomically moves the entire root into an
exclusively created private sibling backup container before opening a fresh
Store. The backup retains the database, WAL, CAS, staging, and original writer
lock. Before mutation, an existing nonempty root must contain a regular
`sessions.sqlite3` file or a real `cas` directory; an unrelated directory is
rejected without creating a lock or changing its permissions. These are layout
markers, not schema checks. Missing and empty roots simply initialize. The result reports the backup path;
failures after the move retain and report that same backup. Existing backups are
never overwritten or deleted. Root symlinks are rejected, including paths ending
in separators or `.`; root checks normalize this syntax without resolving links
or collapsing `..`. Ordinary open and offline verification use the same rule.
The writer opens the lock file without following links. On Unix the
lock file open is nonblocking, creates new locks with owner-only access
and leaves an existing file intact. Offline verification can open an
existing lock read-only on Unix and never creates one. A successful nonblocking lock is
followed by one comparison of the open file with the current name on every
platform. A waiter holding a moved lock cannot open the replacement root
under the old lease. Reset is a deliberate root
replacement; ordinary open and verification never move or remove the writer lock.
The factory only opens the configured Store; activation and configuration cannot
request a reset. Standalone reset callers receive the receipt with the result,
including when opening the replacement fails. Product-home maintenance belongs
to the [launcher](../../../apps/cli/README.md), before plugin activation.

Canonical Fact and control pages follow the bounded interval contract in the
[Store protocol](../store-protocol/README.md). They read only selected canonical
rows and their snapshot watermarks, without consulting the Session-proof cache.
Control pages compare physical and encoded sequence numbers and read the cursor's
preceding anchor in the same snapshot. An exhausted interval before its expected
tail is corruption; byte or count limits may end a page earlier. Claims resolve
their payload from canonical acceptance controls, not a derived mailbox body.

Explicit `validate_session` and `prepare_session`, indexed turn, mailbox, domain,
lineage, checkpoint, and append access validate the selected session's mechanical
durable invariants in one snapshot.
A single least-recently-used cache holds at most 4,096 validated Session
identities. Each hit moves the selected proof to the back. A miss changes
nothing and eviction requires fresh validation in the absence of a live pin.
The 2 MiB bound covers maximum-length identities, their table and list nodes,
the independent 256 pin entries and one transient insertion. Charge the
worst-case size at compile time. No historical keys are kept after eviction.
Metadata reads leave LRU membership and order unchanged. Poisoning disables
cache reuse and post-commit marking while in-use pins remain independent.
Pins retain proof and admission capacity. They leave the Store and writer lock
free to close and confer no authority after that point.

Preparation shares a live pin or pins a resident proof under one cache lock.
The registry reuses the handle for a returning reader. Only a reader-held
handle protects the proof from eviction. Idle handles grant no proof, consume
no admission capacity and are reclaimed when a new identity needs a full
registry slot. Only misses consult compact blanks and cold validation. Once retirement starts,
every preparation still confirms availability before admitting a lease.
The LRU contains only catalog proofs. Indexed reads can use a hit to skip
checking compact blanks. A live pin without a resident proof can belong to
either kind of Session, so that case still checks the compact store.
Compact blanks have no checkpoint target.

Cache failure cannot turn a successful
durable commit into an error. Cold proof publication still requires a usable cache,
as described by the validation failure contract below. Cold validation
still runs before any indexed execution read. Kernel prepares a proof
before admitting payload memory; a plain canonical page is not that proof.
Every canonical terminal Fact must have the matching non-NULL terminal index
Fact and control sequences. The final control of each
terminal commit is its exact `TurnBoundaryRecorded` marker. Missing terminal metadata is corruption in both
online indexed reads and offline verification; it never describes an open Turn.
The lazy
check does not decode every Fact JSON body, but its watermark count and
turn-membership queries cost O(that session's history) on an uncached access.
It streams and decodes each canonical Agent control once. That same
ordered pass checks row/record sequence agreement, the exact control watermark,
and nondecreasing Fact anchors within the durable Fact watermark; it does not
prescan the control stream for counts or anchors. It checks the
terminal control marker against its indexed Turn and Fact sequence and reconstructs
the mailbox, the Session's optional active activation and bounded domain heads.
An activation start must match the immutable Header's lineage. A child
whose execution owner requires completion can settle only with a mailbox
reservation. Replay checks this even after settlement removed
the active row. It compares the resulting identity, parent, Turn, phase and
reservation to one indexed activation read. The compact record uses typed identities and the existing
`running`, `parked`, and `waiting` spellings at the storage boundary. Its three
bounded ASCII identifiers, finite phase, reservation and flag fit the payload
bound by construction. Reads enforce the stored byte bound before decoding.
A Session append projects activation controls in order. An ownership guard
on a Session being written shares its proof and exact activation row with
that append in the same writer transaction. Each attempt reads an existing
activation at most once for these checks and transitions. It writes only
the final row, before the next Session append or log spill. Starting with a new activation
claims the sole slot by insertion. If it also finishes in this append, a
single absence check replaces the insert and delete. Overlap rejects the
entire append. An unchanged Turn binding or a Steer check needs no update.
The reconstructed pending messages supply the expected ready cursor for each live mailbox row.
Once those rows match, checking for one extra row after the expected page
detects surplus entries even in an oversized damaged mailbox. Domain
version/request membership and exact canonical update positions are verified in
that same pass. Domain indexes retain positions and derived capacity metadata;
only controls contain the authoritative complete state. Queue receipt indexes
are checked against the already decoded canonical record's
operation identity and sequence, without rereading that receipt body. Cold proof
still grows with session history and may repeat after validation-cache eviction.
Replay binds replacements and conversions to consecutive successor, acceptance
and receipt controls as they pass. A withdrawal checks the immediately preceding
cancellation and its original slot. A replaced status comes only from a successor.
These checks do not seek to adjacent controls or reload the accepted payload.
Receipt retention has no expiry, so replay still covers every receipt.
Mailbox index checks match each settlement in order, including its exact
control sequence and disposition. Replay checks message identity uniqueness
across settled and pending entries. The pending row check and the surplus
probe establish that no settled entry remains pending. Each comparison
uses the replayed acceptance and transitions. They do not reload the canonical acceptance
body to reconstruct a second message. Pending rows must match the acceptance
coordinates, source, options presence, route, queue slot and final state.
Settled entries keep the message ID, acceptance and settlement sequences,
resolved target, inherited slot for successors and reason for discards. A
full message read takes the timestamp, delivery, turn binding, source,
options and root from the selected acceptance. An ordinary slot uses
that same acceptance. Slot lookups compare the inherited ID or the
message ID without reading controls until the entry is selected.
The pending key holds the Session and message IDs, separated by the same
reserved byte used in other Session keys. Indexes and row reads project
both IDs from that key. The payload omits next-Turn delivery and a false
options flag by default. It keeps the source kind explicit. Only successors
need an inherited queue slot. Otherwise the message ID, acceptance time
and sequence are the original slot. The slot index uses the same rule.
Pending command inputs store the full Session request identity. Waking
a command selects its siblings by both request and invocation. The request
limit applies to that identity alone. The invocation digest is already part
of each canonical command message ID.
Completed pending payloads
are released during that pass. All projections borrow the same immutable Header
already decoded in that validation transaction; control history length does not
multiply Header reads. Activation guards require this proof even when
the guarded Session is outside the write set.
The lineage index includes a bounded execution-owner projection, compared with the
canonical Header during first-access and offline validation. Warm subtree reads
decode only that projection, without rereading each descendant Header.
The unique root/path and parent/task-name indexes arbitrate child insertion in the
same transaction as its Header. A rejected collision leaves no child row.
Subtree reads and transactional quiescence guards require that same proof for
every previously unvalidated member. A foreground subtree snapshot with a
missing proof is discarded and collected again on the validation connection;
validation and the returned activity flags share that new snapshot. After
commit the validation cache reads member identities from the returned tree.
For a headerless append to the guarded Session alone, the writer first
checks the parent index in the same transaction. With no direct child there
are no strict descendants, and this append cannot add any. The usual append
checks still require a live root. Otherwise a guarded writer uses the same
bounded subtree membership query as the activity snapshot. Before writing,
it reads only member identities and checks
them against validation leases, cached proofs and proofs held by this commit.
On a miss it releases the writer and validates the missing members in one
private validation snapshot. It carries those proofs across retries without
evicting other members from the shared cache. The retry checks membership
again. Each retry adds a distinct immutable member, up to the tree limit.
The full activity check runs once after the appends in the writer transaction,
including children created by this commit. Only after commit does the writer
publish newly obtained proofs and the identities it appended. It does not
reinsert every already validated member.
Successful typed writes preserve the proof; external writes
while this Store holds its exclusive lease are outside that ownership contract.
Proofs obtained after applying a transaction enter the cache only after commit,
so rollback cannot publish validation of discarded state.
`SqliteStore::verify` is the
explicit no-create full-store check for SQLite integrity, foreign keys, all
bounded Headers, mechanical watermarks, Fact/turn relationships, and
per-root Agent-tree cardinality. The audit streams and validates every
Fact body. Session enumeration retains at most 256 identities per keyset page.
SQLite checks each identity's stored UTF-8 byte length before materializing its
text; invalid identities fail the audit as corruption instead of being skipped,
including invalid UTF-8 and incompatible SQLite value types. The exclusive
immutable audit still checks every Session.
Mailbox-index verification compares each canonical control with its
indexed row and a final cardinality check. Ready-index comparison streams at most
the bounded expected cardinality plus one row, rejecting extras before collecting
them. Offline verification reuses the control replay's count, digest and activity;
each canonical control is decoded once. Replay retains only bounded pending
message payloads; completed entries are compared and released as they close. It opens the existing writer-lock file and database read-only,
performs no writes, and does not perform WAL recovery. A nonempty WAL makes the
audit fail explicitly because the immutable read-only connection cannot inspect
that committed tail; run it against a cleanly closed Store or a complete
consistent Store copy (`sessions.sqlite3`, `sessions/` logs and checkpoints, and
referenced `cas/` objects). This audit covers both the SQLite catalog and all
committed Session log and checkpoint frames; CAS objects remain validated on
each exact read rather than by `verify`. Kernel recovery owns paged Fact semantics, while each CAS read validates
the exact requested body digest. Indexed boundary reads compare every decoded Fact's
sequence, turn, and kind with the relational row that selected it. Recent
listing returns validated bounded Headers from its original read snapshot
instead of requiring one later reader job per row. Header, Fact, control,
mailbox-message, and mailbox-state reads project SQLite byte length and return
no TEXT body to Rust when that row exceeds its protocol bound. Fact and
control-page aggregate admission also uses the stored byte length before
copying or decoding the next body. During replay, frame admission checks
control extents against the Store page bound. Reconstruction of the typed
control then applies the specific protocol limit for that record kind. Unexpected SQLite column types, including
NULL in a required column, are corruption rather than retryable I/O failures.
Mailbox payload and summary reads also pass through the same lazy per-Session validation gate
as other public reads. CAS publication never deletes caller or unrelated files.
It stages publication in a dedicated private directory that is reset after the
writer lease is acquired on open. Recovery synchronizes staging after
removing orphan files. An empty scan leaves the directory untouched.
A crash after the immutable digest file is
published but before its SQLite metadata commits can retain an unreachable
complete object; ordinary open deliberately does not scan the unbounded CAS
directory to reclaim it.

The configured root must be on a filesystem that honors the host's exclusive
file locks, same-directory atomic rename, and file/directory sync semantics.
Network or shared filesystems that weaken those operations are outside this
backend's durability and single-writer contract; the Store does not infer their
behavior from a path string.

SQLite owns one serialized writer, two foreground readers, and one validation
reader. Readers are read-only and no-create. Foreground admission allows two
blocking jobs; writer and validation admission each allow one. Queued async
callers do not occupy blocking threads. Cold validation
admits at most 256 callers and 256 outstanding jobs without an unbounded outer
queue. The caller permit lives only in the requesting future. An independent
job permit covers blocking work even after the future is dropped. Private
validation reads and reusable Session-proof flights share these pools; draining proof flights can temporarily refuse private reads.
Session-proof misses share one flight. Each waiter needs caller admission;
only a new flight needs job admission, so job pressure does not refuse a caller
joining an existing flight while caller capacity remains. An admitted Session-proof
flight finishes and publishes its proof even without waiters, so client deadlines
cannot repeatedly restart its full scan. The job owns its admission and Store handle until
the blocking work ends. Before waking waiters it retires the flight, returns
admission and releases that handle, including on task failure. A caller can
drop the last Store after an awaited read and immediately run offline verification
when no other work or handle remains.
Other private validation reads cancel cooperatively when their
waiter leaves; their results are not reusable Session proofs.
The [Store failure contract](../store-protocol/src/lib.rs) owns pre-write refusal semantics.
SQLite BUSY during owned read validation, cooperative cancellation and its interruption have that same
classification. Connection poisoning, worker panic and closed admission remain
I/O faults. A poisoned proof cache refuses publication rather than issuing an
uncached proof; interruptions outside a validation read scope do not acquire refusal
semantics.
The validation reader uses a 100 ms busy timeout. Private reads check cancellation
at Rust record boundaries and every 1,000 SQLite VM operations. Cancellation
ends before transaction settlement and the handler is removed before connection
reuse. Shared proofs have no cancellation token or SQLite progress callback.
Queued validation rechecks the proof cache after admission. If another
operation supplied a proof or live pin in the meantime, validation reuses
it directly without starting a blocking job or adding a catalog proof.
A successful read commit publishes its proof even if its last waiter
subsequently leaves. Long cold scans
therefore do not hold the foreground reader or writer.
Multi-statement reads, including fork selection,
use a deferred transaction so watermarks and rows come from one WAL snapshot.
For a Step fork, the validated Conversation-intent index and Fact Turn
ordinal identify the producing request. Its position must follow the
acceptance and precede any terminal of the invoking Turn. Resolving this
boundary never opens its inline evidence or decompresses a Fact segment.
The ordered control anchors resolve its paired control position without an
extra checkpoint or a scan of control payloads. Only the invoking Turn may
be open at the resulting cut.
Every earlier Turn must end before the invoking acceptance. On a Last
selection the excluded Turns must also end before the selected suffix.
This proves Step balance using Turn metadata alone. A recent Step can use
the hot index when it covers the selected suffix and its control predecessor.
For a Turn fork, selection uses terminal sequence. The accepted Turns in a balanced interval
are the contiguous suffix ending at the last selected terminal. Its first
acceptance must own the earliest selected terminal. Only an earlier Turn
that overlaps this interval can contribute stray Facts, so only overlapping
histories need a Fact membership scan. Turn lookups borrow hot entries and
only copy the selected historical entry from a shared page. A spilled Turn
must have both terminal positions at or before the corresponding spill boundaries. After
validation, a Last selection with enough completed Turns accepted beyond the
Fact boundary can use the hot index alone. The overlap check still compares
global Turn ordinals. Earlier cuts, shorter suffixes and All selections use
the merged index so imports and overlapping Turns remain visible.
Nonempty fork selections resolve on the validation lane. Empty selections retain
the foreground indexed lookup. A Store-private LRU retains at most 256 successful
fork boundaries, keyed by Session, invoking Turn and exact selection. Admission
rechecks that cache. A hit refreshes the existing entry once. The worker
publishes a new boundary only after successful transaction completion.
Cancelled incomplete work is not cached. Append-only history keeps these
boundaries immutable. Eviction and Store reopening require resolution again.
This cache holds no Session pin or validation lease, never caches failures, and
does not bypass the ordinary Session-validation gate. Cache failure falls back
to resolution. Kernel still compares the complete saved fork origin.
Descendant control snapshots drive lookups from the bounded recursive result
without scanning the complete sessions table. Ready-message and ready-root
reads use distinct first-page and continuation SQL. Record-key pages use
one range for both. The exclusive lower bound is the three-byte prefix
before the first nonempty ID, or the complete cursor key on continuation.
The next prefix bounds the range above. Every continuation keeps the full
cursor tuple in the index seek. Validating the Fact or Session page limit
also bounds the single lookahead row and its SQLite integer representation.
Ready-root pages seek one distinct root at a time inside one deferred reader
transaction, reusing prepared statements for at most the page limit plus lookahead.
The initial seek allocates no result slots and skips the continuation
statement on an empty index. A supplied cursor skips the initial statement.
A lookahead establishes whether more roots exist without growing the result.
The reader decodes bounded borrowed IDs directly. The shared Session page
drops the lookahead on ordinary, open, waiting and edited-domain reads.
The [paired counters](../../rsi-counters/README.md) observe the requested
bound, each executed SQL limit and the returned page check at their
respective owners. A borrowed string incurs one byte bound and one UTF-8
conversion. A null column incurs neither.
Each continuation seeks the partial `ready_by_root` index on
`store_records` (`pm:` pending messages) with `root_session_id > cursor`. A next-Step row has no
ready cursor. A next-Turn row stores the ready timestamp and control sequence.
Initial delivery and promoted steering keep the original queue slot order.
Other eligible promotions take their promotion order. Claim and discard remove
the mailbox row and its index entry in one delete. The index's default
SQLite BINARY collation agrees with Rust's byte ordering of validated identifiers.
One foreground reader remains held for this bounded page; the other can serve
an independent read. The contract does not promise a wall-clock latency bound.
Duplicate messages do not determine selection work, with or without statistics.
Ready pages read bounded message source metadata directly from the mailbox row.
Pending and settled message projections derive the wake flag from the resolved
target, including after promotion. Settled JSON stores the protocol's target
enum, decoded once when the index is loaded. Running and parked activations
do not determine waiting page work.
Each immutable CAS candidate is hashed once under bounded publication admission;
publication consumes that private prepared value. Existing durable bytes still
receive independent integrity verification. CAS reads retain their separate
single-slot blocking admission. Hashing and
immutable file publication do not hold a SQLite connection mutex; metadata is
checked or inserted only after the file phase completes.

Every admitted blocking database or CAS job retains the complete Store owner,
including its writer lease, even after its async waiter is cancelled. A reusable
Session-proof flight can notify its waiters before dropping its final owner;
completion of `validate_session` is not a writer-lease release barrier. The four
connections share that lifetime: clean shutdown closes all readers first
and the writer last, checkpointing the WAL into `sessions.sqlite3`, then explicitly
unlocks and closes the persistent writer-lock file. Ordinary operation never removes the lock path.
After the final Store handle and operation close, a complete Store backup copies
`sessions.sqlite3`, `sessions/` (`.log.zst` logs and referenced `.ckpt.zst`
checkpoints), and `cas/` preserving private permissions (`cas/staging`,
`sessions/staging`, and `.writer.lock` may be omitted). The copy uses open
no-follow handles, checks each byte count and syncs each destination file.
A database-only copy omits canonical sealed history. A live backup must hold file reclamation or use an
atomic filesystem snapshot while capturing a checkpointed `sessions.sqlite3` via
SQLite's backup API, each Session log through its captured `log_bytes` watermark,
its referenced checkpoint generation, and every referenced `cas/` object. Open initializes only a missing or
zero-length database; an existing nonempty database without the exact schema is
rejected instead of being republished as an empty Store.

New Session catalog databases use 512 B pages to limit space reserved by sparse
tables and indexes. The writer applies its normal synchronous policy before
switching the empty database to WAL. That first journal transition and live
writes use the same policy. The writer establishes incremental vacuum before
installing the schema. Only the empty catalog can be rebuilt during that setup.
Opening a compatible database preserves its page size and vacuum mode.

New catalogs use a rowid table for `sessions`. Its separate `session_id`
primary index lets SQLite seek a Session without comparing other Sessions'
inline tails. The internal integer is never a Session identifier or cursor.
Schema 80 also admits the identical `sessions` declaration with the exact
suffix `,WITHOUT ROWID`. Both layouts use the same queries and data encodings.
Opening a catalog leaves its layout intact.

On reopen, one catalog scan compares every application object's type, name and
stored DDL with its admitted declarations, including the exact spelling of
literals, whitespace and punctuation. Initialization requires an empty
application catalog and publishes its schema and version in one transaction.

On Unix, the Store root, CAS and staging must be real directories with
mode `0700` before use. Preparation creates missing directories and repairs
different modes, including special permission bits. Reopening an already
private directory leaves its mode alone. A single no-follow metadata read
establishes the type and size of an existing database before deciding
whether to initialize it. Every SQLite connection opens the database with `SQLITE_OPEN_NOFOLLOW`, closing the
final-component symlink window after the path precheck.

The exact current schema stores immutable queue successors and a lifetime-retained queue operation index with individually bounded receipts. The format admits version 3 selected-reference envelopes and the current mandatory Agent-preset
Header encoding, indexes Fact rows by turn, and tracks which accepted
turns do not yet have a terminal Fact. Agent-node root/path lookups have one
schema-owned index, and pending rows project the validated message-source class
needed by metadata-only completion-summary reads. Index maintenance is atomic with append;
the Session row also retains the last `ActivationSettled` control sequence.
Subtree snapshots capture it with the control tail, and cold control validation
recomputes it in the existing single decode pass. Zero means no settlement.
SQLite stores one bounded opaque Context checkpoint per session. Its write
transaction binds it to the immutable header and exact durable tail. It does not interpret
checkpoint bytes, effect state, or choose a terminal outcome. Write-behind
timing, interruption recovery, and turn state belong to the Kernel. See [the
Agent architecture](../docs/architecture.md).

The [checkpoint target](../store-protocol/README.md) uses the existing Turn
index and Fact positions. When the count is insufficient, it scans indexed
logical lengths only until the byte minimum is met. It needs neither a
separate durable counter nor decoded Fact bodies.

Checkpoint reads reassert the stored header fingerprint against the immutable
session header and reject a checkpoint cursor beyond the current durable tail.
Context checks the cursor and validates the projection in the checkpoint bytes.

Only successful validation or committed typed writes establish a Session proof.
Within a Store generation a resident cache key or live pin records this fact.
The same lock protects pin lookup and
recency updates.

Prepared operations keep validation available independently of eviction.
At most 256 distinct Sessions are pinned at once. Preparations of one Session
share the same handle. A live handle keeps its Session pinned without retaining
the Store or its writer lease. Active I/O retains the Store until work completes.
Lookups examine only the selected pin. At capacity, a new identity first
reclaims expired handles. If all entries are live the Store returns
`ValidationBusy` without waiting on a nested reader's own pins.

Indexed scalar text uses one borrowed-value boundary;
large JSON bodies retain their SQL projection and aggregate page admission.
Indexed text is checked as a borrowed SQLite value before owned allocation:
storage type, UTF-8 and owning protocol byte bounds fail as corruption. Existing
JSON projection and page-lookahead gates remain in force.

The default Store records no cold-validation counters or timing samples. Unit
tests and builds with `test-support` expose `SqliteStore::cold_validation_metrics`
for cumulative cache hits, shared-flight joins, admission refusals, queue/dispatch
time and validation work time without retaining session identities. The
opt-in `test-support` capture separates reader,
writer, validation and CAS admission, blocking-worker dispatch, service and JSON decode
samples, retaining the first 4096 completed samples per lane and dropping excess
samples until the capture ends. These observations do not change
admission or establish a latency guarantee; benchmarks report optimized-build
measurements separately from correctness tests.

The diagnostic sample remainder includes SQL, row extraction, page checks and
other worker work, so it cannot isolate SQL CPU time.

The Agent CI job explicitly lints this feature and runs its ordinary tests,
including a small warm-reader case with exact sample and validation counts.
The larger contention report remains an ignored opt-in test using the same case.

Pending inspection reads a stored `has_turn_options` scalar, computed from the
validated acceptance at append time. It never parses message JSON to determine
queue action availability. Canonical/index validation checks the scalar against
the decoded immutable message, including on reopen and offline verification.

Cold index validation derives each accepted queue slot once from the canonical
stream and its immediately preceding successor link, then shares it with the
mailbox and ready projections. It does not re-query or re-decode that link for
each projection. Successor and receipt boundary proofs still read their bounded
adjacent controls; these checks are not a constant-cost session-open guarantee.

Opt-in control decode counters observe each record as it is decoded, including incomplete validation. The connection-scoped observer is removed before a worker can be reused.

Context checkpoint reads look up the live Session and its optional checkpoint
in one metadata query. A Session without a checkpoint returns an empty result
without requesting byte admission. The writer stores a Zstandard frame when it
is smaller than the original checkpoint. A compressed row records the original
byte count in `uncompressed_bytes`. A NULL count denotes a raw blob. Readers
bound both lengths and reserve the exact original byte count before fetching the
blob in the same read transaction. Decompression writes directly into the
admitted buffer and must reconstruct that exact length. Byte pressure returns
`ReadCapacity`. Invalid framing or a length mismatch is corruption.

CAS reads reject symlinks, metadata/length
changes, unexpected trailing bytes and digest mismatches while holding worker
byte admission through returned buffer ownership.
An unexpected EOF within an admitted CAS body is corruption, not a retryable I/O fault.

CAS payload and inspection reads retry interrupted trailing EOF probes. A signal
alone cannot classify a complete object as unreadable or growing.

Offline verification and CAS inspection refuse unfinished Session or CAS retirement with an explicit
pending-retirement diagnostic; resume the original operation before verifying.

Reference-index rebuilding is an explicit offline operation with the exclusive
Store writer lease. It first
validates canonical history, rebuilds only derived edges in one transaction, and
rejects unfinished retirements. Canonical Domain reference sets require no plugins.
Compact is a separate offline operation: it requires an existing valid Store,
refuses unfinished Session/CAS deletions, obtains the same writer lease, uses
SQLite VACUUM, and reports database-file bytes before and after checkpointing.
Neither Session purge nor CAS collection promises to shrink the database file.

Each foreground reader stays in a separately locked slot. Reads use the
first slot unless busy. Only an overlapping read opens the second, and
a failed open leaves that slot available to retry. The two admission
permits cover slot selection through release, including the connection's
single post-operation transaction check. The writer and cold-validation
reader retain separate single-slot lanes. Each blocking job owns its
reader, admission slot and Store until actual completion,
including cancellation of its async waiter. A panic or a connection left outside
autocommit closes that entire lane's admission and wakes queued callers with Io;
unhealthy connections are dropped immediately, releasing transactions and WAL
read marks, and are never recycled or automatically reopened. Healthy concurrent
readers stay in their slots for ordered shutdown even after lane admission closes. Post-write
proof maintenance does not run on a condemned connection or replace its lane error. Shutdown
still drains jobs and closes all readers before the writer and its exclusive lease.

The opt-in `store_scaling` benchmark's `RSI_STORE_BENCH_COLD_MIXED_ONLY=1`
mode measures long cold histories alongside small cold reads, a fork-boundary
read, warm reads and writes, and abandoned waiters. It reports lane admission,
worker scheduling and execution medians/p95 plus cold-validation refusals for
the selected `RSI_STORE_BENCH_COUNTS`. These observations are not timing gates.

Domain control reads allow the 1 MiB snapshot aggregate plus 48 KiB for bounded
removals, revisions and provenance. Named reads fetch only selected canonical
controls; their metadata cut is obtained in one scalar query at the chosen horizon.

Schema 80 accepts only Session format 57. An incompatible catalog or log
is refused before mutation. [Review evidence](../session-protocol/README.md#response-reviews)
uses existing Session control records and CAS reference edges. Its heads and
segments do not add a table, column or default row. The canonical control
pass checks review history alongside the Domain projections. The response
anchor must follow its Turn's acceptance and stay within the control's
durable Fact watermark. This check needs no separate reads of earlier
checkpoints or outcome bodies. Backward paging takes the source range
and its predecessor from the ordered index without
opening any additional log or segment. A `ThroughTurn` fork
requires a [branchable settlement](../session-protocol/README.md#branch-cuts).

### Lineage and first Fact

Store 81 requires the first Fact kind in the compressed index. Empty holds
exactly at Fact tail zero. The first append distinguishes ImportedExchange
from Native and canonical verification checks Fact one. A paged tail alone
cannot distinguish imports. The Session format stays at 57. No in-place
migration is supported.

An independent Header atomically publishes ig (parent and child separated by
byte one) with the parent digest, both Fact boundaries, control bound, effective
turns and All flag. Publication stops at the 256th existing child. Verification
checks the cap in parent order, using the contiguous grant keys. The live
maintenance audit must reject grants without a matching independent Header.
An outgoing grant survives retirement only while a direct
All child needs it. Incoming grants defer physical deletion. An st tombstone
immediately hides the Session. Completed po receipts are permanent. Each
retired_retained tombstone has a separate ro obligation containing the original
operation, retained bytes and readiness. Removing the last grant makes it ready.
Its rf file claims use the same reader barrier as normal deletion and survive
restart independently of fr claims. Reclamation never edits a completed po.

Canonical verification and rebuilding preserve CAS edges and admitted Header
grants. A retained source loses other edges to retired targets. A settled offline
catalog may have outstanding grants, but must drain ready obligations first.
