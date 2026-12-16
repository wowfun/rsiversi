# rsi-acp-journal

`position` reads one exact visible epoch's highest observation sequence without
materializing payloads. Replay publication fences the epoch; an obsolete epoch
returns `Stale` and cannot be mistaken for a reading position in the new history.

A History metadata read admits up to 64 identities together. It returns
each saved directory and visible epoch with the last sequence in that epoch
or zero for an empty epoch. Use the epoch index and read no record bodies.
Missing identities contribute no result.

This store owns locally observed external ACP conversation history. It never
opens the Agent Store or writes native Agent Facts. The product supplies its
dedicated `state/acp` directory. Schema 1 is exact: unknown versions and unrelated
databases fail without migration, reset or replacement. One exclusive file lease
covers all admitted operations, including work whose caller has disappeared.
A fresh journal creates its private SQLite file on the first mutation.
Listing returns an empty page and reads of an unknown conversation return
`NotFound`. Existing journals validate and recover before publication.
An ordered list reads at most 64 complete snapshots directly from its query.
Listing and exact lookup apply the same stored size, identity, generation and
epoch checks. Within the exclusive open journal, history and position reads
use the indexed session and epoch columns without decoding settlement data.
A position still requires the current visible epoch. Reading an exact saved
record or byte window retains the requested epoch.

The owner admits two blocking jobs. Each append batch retains at most 64 records
and 1 MiB of encoded payload total. Build a nonempty batch from borrowed
values. Each record is encoded once. A record that would cross either
batch limit starts the next batch with its existing encoding. Reject any
individual record exceeding the byte limit. Admit the complete batch against the current
generation and both quotas in one read. Insert in order with a single statement
and advance the session sequence and charges once in the same transaction.
Return the inclusive sequence range only after commit. Discarding a staged
replay refunds its bytes without reusing its sequence numbers.

History pages contain at most 64 records and 256 KiB. A client reads a
record too large for the remaining page through 64 KiB byte windows.
A Host-only original read admits one record within the 1 MiB frame limit,
checking its exact sequence and the cutoff in the requested epoch in
the same query. Decode only the selected payload.
The length scan selects complete payloads before decoding them and gives
the Host its inline total without another traversal. A populated page
already identifies its session through the validated foreign key. Only
an empty page needs to distinguish a missing session. Adjacent selected rows
are read together in sequence order within the requested epoch. A skipped
payload does not prevent a later smaller record from fitting. Records retain
exact local sequence and replay epoch; a replay is staged in a new epoch and
becomes the visible projection only after the remote load response succeeds.
Binding while Loading atomically publishes that epoch with the confirmed remote
identity, capabilities and Ready status; a failed binding publishes none of them.
Failed replay never masquerades as a complete replacement.

The journal limits observed data to 64 MiB per conversation and 1 GiB per owner,
including metadata reservations for at most 4,096 saved conversations. It reserves
16 KiB per conversation for settlement metadata before admitting observations.
Creation and observation admission use the session count and retained bytes
of the open journal. The startup check seeds those temporary totals. SQLite
updates them in the same transaction as the corresponding rows, including
a refund when an unpublished replay is discarded. Inserting a duplicate ID
reserves nothing. No extra accounting table is persisted.
SQLite also has a page-count limit; quota exhaustion is explicit. Terminal status
updates do not consume the observation quota. A crashed Ready/Running/Starting/Loading
conversation reopens as Unknown, retaining its last confirmed remote identity.
Startup recovery commits all conversation resets and unpublished replay cleanup
in one transaction; rejecting a later corrupt snapshot cannot partially recover
earlier conversations. Recovery reads snapshots in ordered pages. Only a
staged replay needs observation cleanup or a refund. Only an interrupted
conversation needs a new status. Reopening settled histories performs no
writes to their rows.
Opening validates the stored accounting against record lengths before accepting
new writes. This scans the bounded journal metadata; it is not constant-time
startup. The database page ceiling reserves room for the rollback image and its
overhead, so physical storage can exhaust before the logical payload limit.
Schema 1 opens only with the exact named table and index definitions used
for creation. Compare them directly against the stored SQL in any order,
ignoring SQLite's implicit indexes. Reject an extra, missing or altered
definition before recovery. Schema 1 requires 4,096-byte pages. Opening rejects other geometry and an existing
database whose allocated pages or file bytes exceed one third of the owner limit,
including freelist pages. It verifies SQLite accepted the exact page cap before
any startup rewrite; it never vacuums or migrates a rejected database.
The connection uses fail-fast lock handling before any schema or page probe.

The journal stores endpoint IDs, workspace directories, negotiated capabilities,
user input, received updates and categorical settlement with the exact stable
prompt stop reason. Discarded means local cancellation before wire admission;
Cancelled requires an actual peer prompt response. It never stores endpoint
commands, environment credentials or an assertion of remote durable acceptance.
Successful local writes prove only that these observations were stored locally.

Explicit retirement closes admission and retains an owned cleanup task until all
admitted blocking work returns. It then closes SQLite and releases the lease even
if an obsolete service handle remains retained. Dropping the retirement waiter
does not cancel that cleanup. Old handles cannot read or write after retirement.

Reads use immediate admission to the two blocking workers. Durable mutations
reserve one of 32 bounded waiter slots before awaiting a worker, so eight resident
peers can settle concurrently without losing their final observation to ordinary
worker contention. Excess mutations return Busy. Retirement rejects queued work
that has not acquired a worker; admitted blocking work retains its worker and lease.

Failed or interrupted replay removes its unpublished epoch and refunds its quota
atomically; sequence numbers and epoch counters are never reused. Startup accepts
sequence gaps left by discarded replay. Adjacent incoming updates may commit in
batches of at most 64 records and 1 MiB encoded payload, without crossing permission
requests or completion horizons. Owner accounting is initialized once from validated
rows and maintained transactionally for the lifetime of the connection.
Append checks the generation alongside sequence, epoch and accounting columns;
it does not decode the unchanged settlement metadata for each streamed record.
