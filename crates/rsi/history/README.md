# rsi-history

ProductHistorySearch owns a rebuildable SQLite FTS5 cache in an exclusively leased
private directory outside the Agent Store root. On Unix, only the trusted first
absolute path component may be a platform root alias; every suffix component is
acquired without following links. On Windows the [native filesystem](../../rsi-files/native-fs/README.md)
creates missing private directories. An existing cache directory must already
be private, as must an existing database. Hold the directory pin and the
single-link writer lock through the last database operation. The writer lock itself keeps the directory nonempty.
Reject linked database files before opening or rebuilding the index.

History consumes the public Store,
[observed history](../../rsi-acp/protocol/README.md), Workspace and References contracts. Kernel, Meta and the
Agent Store do not own search semantics or the FTS database. The
[wire contract](../history-api/README.md) owns user-visible bounds and scope.

Two retained workers admit finite operations without an unbounded queue. Reads
may cancel their waiter; admitted mutations retain completion ownership until their
Store, journal and blocking SQLite work has settled. Route retirement closes new
admission and waits for those mutations. A deadline cancels further steps but joins
the actual worker and returns its known result. A dropped mutation waiter does not
cancel that worker. From the moment References returns a capture, History owns
it until delivery. Failed source or target authorization, reply validation and
abandoned delivery all release that exact pending capture. Lost workers or ambiguous shutdown
return `OutcomeUnknown`; partial effects are never
reported as a definitive pre-execution rejection. A request registers for draining before taking a worker slot.
Retirement closes admission, cancels outstanding work and drains registered
workers before releasing the lease. Each native Store window admits at most 256 Facts and 16 MiB before
body decoding. Combined discovery and search use spare windows to finish
longer native conversations in the same index transaction. The first window
observes the target horizon. Subsequent reads stop once it is covered, at a
derived document boundary or when the step must yield. One conversation
publishes its accumulated documents and coverage together.
Derived index documents additionally stop before an original when reaching 8192
fields or 64 MiB of encoded metadata plus text. The batch takes ownership of
exported text from consumed native windows, reusing the decoded strings
where possible. All fields of one original stay together. If they do not
fit, their tentative entries are discarded and the next batch retries the
whole original.
External pages preserve their own 64-record/256-KiB bound. Indexing reads at
most 16 MiB, including the actual inline bytes once. Fetch each non-inline
record that fits in one bounded journal read.
For a selected field, read only its record and require the exact cutoff in
the same epoch. Address the original item index, including gaps from
unexportable items. Transfer decoded strings into the index or selected
reply without collecting copies of neighboring fields. No surrounding
page or live peer state is needed.
Explicit oversized-record and text omissions advance
coverage without pretending the original was indexed. Only direct human text,
visible assistant prose and sanitized visible Tool text enter the index.
The Tool surface excludes serialized JSON objects and arrays, terminal controls
and hidden structured output. Reasoning, provider requests, permissions and
raw Tool arguments never enter the database. Navigation titles stay in memory.
After authorizing the page, a human search subscription reads the
[Navigation labels](../navigation/README.md) for the distinct native
matches, at most 64 IDs. Each label accompanies its first matching
excerpt. An absent owner leaves the label absent. History rechecks
execution and Session protection before publishing every frame, including
the terminal count. Ordinary lexical reads and Agent Tools make no
Navigation call.
When this export surface changes the derived database is rebuilt in place under
the same lease.
Malformed source bodies instead leave that source unavailable without advancing
its confirmed horizon; repairing durable truth belongs to the source owner.

The index has a 1 GiB page ceiling and bounded SQLite VM work. Its single
connection requests a 1 MiB SQLite page cache. It acquires exclusive locking
before opening the WAL and uses NORMAL synchronization. SQLite keeps the
WAL index in memory. Automatic checkpoints start at 1,024 pages of 4 KiB.
The 4 MiB journal size limit applies to reuse. An active transaction can
exceed it. A clean close checkpoints the remaining changes.
The compact two-table layout (`state(key, value)` STRICT WITHOUT
ROWID for generation/revision, catalog scopes and source coverage alongside the
`documents` FTS5 table, `user_version = 8`, 20 total SQLite columns including
FTS5 hidden and shadow tables) belongs to one writer. The directory admits no
other database.
The index stores each field once in the FTS body. Coverage and field metadata
share the same versioned source prefix. The writer appends each field's
record coordinate, observed cutoff, UTF-8 byte length and encoded original
size to that prefix. The reader compares borrowed identity fields with
the admitted source before copying it into a reply. Search and Query
construct a full-field selection for an admitted match. Fields up to 4096
bytes need no stored digest. The reader computes it
from the complete field. Larger fields carry their digest from indexing to
avoid repeatedly hashing up to 1 MiB per result. Query selects
up to 240 characters of plain text around the strongest phrase in the admitted
field and maps matched text to half-open UTF-16 offsets. FTS5 owns token
normalization for case and diacritic matches. An unfinished final search term
matches a token prefix. This applies only to user text. Source identities and
earlier terms stay exact. A literal multiword phrase
takes precedence over an isolated early term. A change to the excerpt does not change the coordinates
of the original. Each admitted row must still belong to the exact indexed Header
or external epoch. A database with the previous metadata layout is rebuilt on
open under the same exclusive lease.
Source identity participates in the FTS index, so narrow scoped searches (`<= 16`
admitted sources) and resets do not scan unrelated documents, while large-catalog
queries (`> 16` admitted sources) match `body` directly and filter admitted
sources in memory. Query keeps the catalog's source-key order through
admission. Look up candidate keys in that slice and ignore sources without
indexed coverage before decoding candidate metadata. At the 64-hit limit,
only another admitted, indexed source key warrants a continuation. Decode
that row on the next page. A workspace reset uses the
source identities resolved in its current admitted visibility page. One transaction
invalidates coverage for the selected sources and changes the cursor generation.
The worker then commits deletion in batches of at most 128 documents, each with its own VM
budget and cancellation check. Interrupted cleanup remains hidden and resumes
before the next indexing batch; it cannot publish old documents as new coverage.
Direct and discovery advances share one publication path under the exclusive
database lease. Each persisted position is read once per batch. Direct advance
requires the complete previous coverage. Discovery may have refreshed the
observed horizon and pending flag, so it compares the admitted source's indexed
position and omission count. No new coverage is published until cleanup for
restarted sources finishes. Only new coverage keys consume the 4096-source
capacity. Publishing new documents or coverage advances the content
revision within the current generation. Only reset and reconstruction
issue a new generation. An unchanged batch with no documents preserves
query cursors.
A malformed database or obsolete schema is rebuilt under the lease, with a new generation,
without touching source truth. Cache entries cannot authorize original reads or
supply frozen text. A validated original is always reread at its exact identity.

Every operation carries either the actual API origin or the current Agent caller.
Discovery continuations bind that principal; authenticated devices use their
canonical DeviceId, independent of diagnostic formatting.
Discovery derives the coordinate key once per distinct directory in a
scan. A protection token belongs only to an authorized protected source.
Freezing requires unprotected source and target Sessions.
Before source bodies or cache contents are accessed, the registered workspace's
execution location must admit that origin. Agent requests additionally match the
caller's exact coordinates and retain its current execution lease, never a Local
Service grant. The accepted finite worker retains the location permit through
actual source/cache settlement. A single request holds one scope per execution
location across discovery, indexing and publication, including a freeze whose
source and target share a location. Later accesses at a held location recheck
the live grant without taking another scope. The synchronous catalog pass
admits siblings at identical coordinates together after metadata reads.
Each protected source still requires its own view. Changing coordinates,
starting a new pass or publishing a frame requires fresh authority.
Cancellation is checked before metadata I/O and at least once per bounded
Store access batch in the in-memory pass. A full scope pool
can reject a new operation but cannot hide a sibling or prevent an already
admitted operation from publishing solely because the pool is full.
The [API admission rules](../history-api/README.md) apply equally to cold
discovery and a warm catalog, for native and observed sources. Enumeration
filters inaccessible protected Headers before reserving a location so they
cannot be inferred through Capacity.
Offline metadata authority suffices for API
history reads; searching never connects an SSH target. A stale cache or hit grants
no access after Use withdrawal. Freeze independently admits the source and actual
receiving Header through caller-scoped Session ingress. A typed in-process capture
context retains both permissions and binds their identities; capture follows
[References' protection rules](../../rsi-agent/references/README.md). References owns integrity and CAS; this product owns
grants. History checks the hit against the authorized source before reading it.
For native freezes it passes the indexed full length and selected byte range to
References without pre-reading the Fact. For observed freezes History checks the
actual record, horizon, encoded byte count and full length. References verifies
the full digest for both kinds of capture. Direct reads verify it here and
copy only the requested page of a borrowed field.
Session authentication refusals retain Unauthorized; unavailable Session identities
and backend reads surface Unavailable through the History API.

Native and observed discovery share one workspace lookup per coordinate in a
listing pass. Check each listed source against the requested range and location
before registration. Resolve each registered workspace once again when reading
the catalog. An observed listing supplies its own directory. Read the current
observed epoch and directory at visibility time, excluding sources that moved.
Read their visible tails in the same bounded metadata calls. A search
reports the last visible sequence even when the journal spans several
pages. A failed observation metadata read leaves the affected sources
invisible on that request. Report the metadata gap and incomplete
discovery on that reply. Retry on the next request without blocking
authorized native results. Only indexing and original reads need the
observation bodies.
For an exact native source the nonblank summary supplies both the Header
and its durable sequence.
Native discovery reads batched metadata-only Store source pages (`list_history_sources`
/ `history_sources_by_id`), memoizes
the metadata of non-blank native Headers, and loads known scopes and coverages
together. A typed listing page alone cannot express the caller's remaining
allowance or prove progress beyond the requested cursor. At that boundary
discovery checks the [Store's scan contract](../../rsi-agent/store-protocol/README.md)
once against the request before charging the page or admitting any entry.
Header decoding and field validation belong to the Store.
Advance by the last identity examined, including on a page of only blanks.
A failed or malformed page ends native listing for the pass with metadata
unavailable. The previous cursor and counts remain intact, and observed
sources can still proceed.
For known native sources, match each result to its requested ID before
caching it. A missing or blank Session leaves no visible source. A failed
or misidentified Header marks this read incomplete while preserving its
valid neighbors. A failed batch or a wrong number of results leaves that
selection unavailable. Other selections and observed sources remain eligible.
Filter by workspace and conversation before computing a Header
fingerprint or retaining source metadata. Build missing projections on the
current History worker outside the cache lock. Share the immutable identity,
coordinates and protection scope across reads. Derive the display label from
the current registered coordinates once per workspace in the request. A
cached horizon still needs a matching Store epoch or a fresh read. Neither
workspace registration nor grants are cached across requests. The exclusive
cache writer loads its generation and revision
when it opens the database. Only a successful SQLite commit publishes its
revision, generation and catalog changes. A loaded catalog keeps its
committed scope byte total. The 4,096-scope and 1 MiB compact JSON limits
apply to new registrations across the catalog. Registration extends it in
key order, consulting SQLite for any pre-existing position of a new scope.
When registration creates the database, the schema and first page of scopes
commit together. An aborted first page may leave the empty SQLite header,
with no schema, generation or registrations. The initial transaction starts
with no scopes or positions to read.
An oversized first page leaves a usable empty catalog. Later oversized pages
leave the committed catalog unchanged.
Duplicate scopes consume no extra space. Existing scopes and positions
need no further read or decode. Indexing and resetting update only affected positions.
A reset hides those positions before document cleanup starts.
Catalog readers load registered scopes in key order with their optional positions.
Each request can share the immutable keys, scopes and committed positions.
Refreshes replace only changed positions. An admitted reader keeps its own view
when another request publishes or resets progress. Current authorization,
availability and display labels remain request-local. Materialize owned
response rows only for the matches or progress page being returned.
The line format retains the same canonical decimal coordinates as the
[History API](../history-api/README.md). Decode them once when reading a
position. Horizon refreshes and indexing use integers.
Registration skips keys in this snapshot. Direct reads and index publication
reuse the same validated positions, including a registered scope with no
progress. Keys absent from the catalog still require a position lookup because
a position alone does not register a scope. Decode borrowed row values before
advancing the reader.
Discovery registers the page and reads the selected catalog in one worker
call. If registration reaches capacity, the entire page rolls back and
discovery still reads previously committed scopes and reports the limit.
Direct advance registers the scope and reads
its position in one worker call, sharing one key with publication. Reading or
freezing an original uses source authority directly without a catalog key.
Native indexing reads the authorized canonical interval through the same
[History windows](../../rsi-agent/store-protocol/README.md) for direct and multi-source
advances. An original read requests the exact canonical Fact. Neither uses
the execution proof cache.
Each [discovery step](../history-api/README.md) batches native Fact windows
under a shared encoded-byte limit and commits pending batches in one SQLite
transaction. The indexing worker builds documents in source order as it consumes
each window. Cancellation and the request deadline apply throughout the step.
For the same caller and scope, an unchanged [Store epoch](../../rsi-agent/store-protocol/README.md)
lets a continuation or query reuse individual native horizons already read
during the pass. A write invalidates older rows. A row subsequently read
at the new epoch can serve the following page. An unfinished native listing
continues at its exclusive cursor. A new `Request::DiscoverQuery` skips
enumeration only when the entire native listing completed at the current
epoch. Each request still checks workspace registration, execution
location admission and Session protection. Discovery still reads live external
ACP listings.
Take references to matching metadata in catalog order and release the metadata
lock before any workspace, source or grant call. Refresh stale or evicted
entries through the same ordered Store batch used by cold reads. Tag
the restored rows with the epoch admitted for this request. An unchanged
epoch permits their reuse on the next read. A later writer invalidates
that epoch and an unversioned read cannot establish one.
A visible row owns its validated identity through coverage. Reuse an indexed
native binding only when both the Session ID and Header fingerprint match.
The row supplies that same identity to indexing. Publication keeps one
representative coordinate for each admitted execution location and each
protected row's revocation token. Every request rechecks these permissions
before publishing its snapshot, including the terminal count. A reset also
checks them before deleting derived data.
The indexing batch skips sources whose refreshed horizon has no pending work.
It rotates among pending sources and skips failed sources until a fresh pass;
every request still refreshes horizons and checks current source authority.
A fresh discovery uses its cleared failure set immediately; continuation and
progress requests retain only the failure set of their applicable pass.
The service keeps scan positions, the typed caller and the exact query scope
in memory. It matches those values directly. The discovery reply reports
the pass it published. A pass retains a token only once it offers further
work. A later progress read can first offer that token when a source grows.
A capacity limit ends the pass without a token. Only a paginated query
crossing the API needs the caller and visibility digests. Computing coverage
totals does not hold the discovery lock.

The `history_search` Tool derives workspace and target from AgentCallerAuthority,
exposes discover/query/progress plus read/freeze/rebuild, and emits the
`rsi.history` version-3 typed output. Discover and DiscoverQuery alone advance
finite indexing; the model `history_search` Tool continues to expose
`discover/query/progress` plus `read/freeze/rebuild`, and Discover's
continuation is reused with discover. Tool arguments put operation,
conversation, query, after, hit and selection/window fields at the same level.
Read copies only matches[].hit and defaults offset to zero. Conversation optionally narrows the
first three operations and is required for the latter three. The model Tool does
not expose the separate human exact-source Advance/Search operations.
Its original-text window is capped at 32 KiB so worst-case JSON escaping remains
inside the Tools output bound; subsequent reads retain exact source coordinates.

Opening a fresh cache retains its directory lease. The first admitted cache
operation opens SQLite and creates the FTS database, schema and generation.
Closing an unused fresh cache leaves only the writer lock. Recovery at startup
admits the database and any SQLite rollback journal, WAL or shared-memory
file left by inspection under the same lease. Check their file identities
before SQLite opens the database. Rebuilding removes the derived database
and its side files together.
Routine cache opening validates the exact schema and bounded generation metadata;
it never scans document contents or runs FTS integrity checks. Only an obsolete
schema or confirmed malformed database triggers reconstruction. Resource limits,
SQLite interruption and I/O failures leave the existing cache in place. SQLite
disk/page exhaustion is reported as Capacity.

Search admits result coordinates by their stored encoded metadata lengths before
fetching that bounded set in one ordered query. JSON escaping is charged in these
lengths; an oversized aggregate page retains a continuation after its last hit.
Pagination binds the ordered visible scopes, source identities and reference
permissions. Only issuing or checking a continuation computes that digest.

The installed Agent contribution samples the
[`rsi.history.agent_search_enabled` flag](../../rsi-settings/protocol/README.md)
once at Step preparation. Disabled, unreconciled and retired registrations
exclude `history_search` from the Step's offered and callable Tools. Unrelated
Tools remain available. Already issued requests finish against their captured
set. The sidebar and manual search API stay available.
