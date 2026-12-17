---
name: Session-local Store validation and read snapshots
comment: Separate fast availability from explicit whole-database audit
---

## Problem

Opening the SQLite Agent Store ran physical and logical scans over every Fact
ever retained even though startup recovery selects only open sessions. One
mutex-protected connection also serialized independent reads with writes.
Durable history grows per model event, so availability and read concurrency
scaled with unrelated dormant history.

## Decision

The metadata-first-access portion of this decision is superseded by
[explicit validation and bounded metadata snapshots](2026-09-05-agent-metadata-and-admitted-work.md).
The mechanical proof, cache, WAL snapshot, and offline-audit rationale below
continues to apply to execution and indexed history access. The
[canonical page decision](2026-11-08-canonical-pages-and-execution-proofs.md)
supersedes implicit Session validation for contiguous canonical history reads.

Open retains the exclusive writer lease, owned-root checks, and exact schema
validation but does not scan session contents. An existing nonempty database is
first opened through the retained read-only foreground connection. Exact schema
acceptance precedes writer PRAGMAs, writer recovery and CAS staging cleanup:
rejecting a version after enabling WAL would already change the old database.
The exclusive writer lease keeps that schema proof stable until writer admission.
The preflight reader includes committed WAL state, so a current uncheckpointed
Store remains recoverable without mutating a rejected old main database or WAL.
First access to an existing
session validates its bounded Header, watermark, digest shape, Fact/turn
relationships, and canonical Agent-control projections in one deferred read
transaction. Shared control replay compares its final digest with the stored
append-chain seed. Checking that value only during offline audit would let cold
online access authorize a damaged seed despite correctly replaying the controls.
One async single-flight gate
and a 256-entry recency cache reuse that proof; new sessions enter the cache
only after their creation transaction commits.

The adapter shares one writer and read-only, no-create, query-only readers under
one Store owner; the later validation-lane decision linked above separates
foreground and cold-validation admission. After the last Store clone and in-flight
operation release that owner, clean shutdown closes the readers before the
writer so SQLite checkpoints the WAL into the main database. A nonempty
pre-existing database is never treated as an uninitialized Store.
Multi-statement reads use one deferred snapshot. `SqliteStore::verify` acquires
the writer lease, opens only an existing Store, and performs exact schema,
physical integrity, foreign-key, and complete logical checks without creating
database or CAS paths. It decodes every bounded Header and Fact and recomputes
each canonical Fact-prefix digest in addition to applying the same watermark
and turn-index invariants as lazy validation. The full audit also groups the
Agent lineage index by root and reasserts the 256-Session tree bound; insert-time
admission is not treated as proof after durable bytes may have been corrupted.
Because its immutable read-only
connection cannot inspect a WAL, verification refuses any nonempty WAL instead
of auditing a stale main database or mutating the Store by checkpointing it.
Mailbox payload and metadata-only summary reads use the same first-access
Session validation gate. SQLite projects the encoded length before returning a
Header, Fact, control, mailbox message, or mailbox lifecycle body, and omits an
oversized value rather than materializing it in Rust.
Mailbox bodies come from their canonical acceptance controls through one indexed
join. The mailbox table retains routing and lifecycle projections, not another
encoded message. The decoder moves the validated message out of its control and
counts compact JSON bytes without allocating another encoded copy. Metadata-only
queue reads still avoid bodies. Queued claim bodies use the same acceptance
owner, with their physical encoding kept inside the Store. The
[Store contract](../../../../crates/rsi-agent/store-sqlite/README.md) owns schema
admission and logical reconstruction; earlier encodings are rejected before a
writer opens them.
The Store interface also provides one exact indexed
turn-boundary read while Kernel retains outcome interpretation.
Atomic appends without a new Header require an existing Session and return
`NotFound` before comparing absent Fact/control tails. The in-memory Store
fixture carries the same ordering so it cannot hide backend-specific branches.

## Alternatives considered

A clean-close bit that skips validation was rejected because nominal shutdown
cannot prove an uncorrupted Store. A WAL-presence check is used only to reject an
incomplete offline-audit input; it never substitutes for the full validation.
A configurable pool was rejected because one writer plus one snapshot reader
provides the required concurrency without tuning policy. Full validation
at open was rejected because dormant history would remain an availability gate.
Keeping a second mailbox payload makes writes and retained disk usage scale twice
with accepted message size. Looking up each canonical control in a separate query
would exchange that storage saving for extra query dispatch; the indexed join
keeps one body-selection query. It still requires decoding the control envelope,
so reduced bytes alone are not a claim of reduced read CPU or device RAM.

Activation lineage is derived from immutable Headers at control admission and
offline audit. A settled child no longer has an active row. Comparing only the
final row would miss a missing completion sink. Apply the same transitions at
both boundaries and keep the projection local to each Session append. Only
other Sessions consume a child's reservation count, so publishing that row
before the next Session preserves order without rewriting it for each claim. Control replay verifies sequence continuity and terminal markers. First access checks
the active index's parent against the Header. The durable parent identity and terminal
marker locate the selected control interval even when later controls are appended.

## Consequences

Dormant corruption no longer blocks open or unrelated valid sessions; first
access to the bad session and explicit offline verify both fail. Cache eviction
causes revalidation and concurrent first access runs one validation. Readers
observe either a complete pre-commit or post-commit WAL snapshot. Outcome
lookup uses accepted and terminal primary-key rows rather than scanning middle
Facts. After clean shutdown, `sessions.sqlite3` is a complete standalone
database; while the Store is open, backup tooling must snapshot the live SQLite
database and its WAL consistently rather than copying one file.

Cancelled asynchronous readers may leave admitted blocking work holding the
Store's final lease. Joining the Kernel worker that cancelled that read is not
proof that the database has closed. The owning testing guide therefore permits
bounded waiting for this specific lease before offline verification, while
verification failures other than a still-held writer lock remain immediate.

Physical corruption in an untouched page is detected only when SQLite reads
that page or an operator runs `rsi agent-store verify`. This is the intentional
availability tradeoff and open is not represented as a full durability audit.
The same startup boundary excludes a complete CAS-directory scan. Staging files
are bounded and removed only after a compatible schema is accepted on reopen, but a crash after a digest file is published
and before its metadata insert commits can leave an unreachable complete file.
Eliminating that residue requires a recoverable filesystem/SQLite publication
protocol or an explicit bounded maintenance operation, not eager whole-CAS
validation in ordinary open.

Explicit offline CAS inspection shares verification's exclusive lease and
immutable database opening, but streams bounded observations independently of
lightweight SQLite verification. Full mode reuses canonical replay for native
Program and frozen-reference addresses; opaque domain JSON remains uninterpreted.
Metadata ownership includes abandoned captures, so lack of a current reference
cannot authorize deletion. Inspection preserves every file and can restart after
cancellation, without claiming a portable directory-resume cursor.

CAS publication cannot recover a failed synchronization from visible readback.
An existing target is verified and synchronized through the same handle before
its namespace is synchronized. Filesystem publication and metadata commit remain
separate: process failure can retain a complete unregistered object, and a retry
must re-establish durability before admitting metadata. Unix file and directory
synchronization failures prevent acknowledgement; visible bytes alone do not
establish the required durability.

The [Windows admission decision](../bug-fix/2026-10-11-windows-compile-admission.md)
gates non-Unix Store acquisition and offline operations on native filesystem
protection, including internal CAS opens and directory inspection. Native
directory mechanics alone do not admit a Windows Store.

A digest-only process-local publication set is not a durability proof for a
later filesystem observation: the name can refer to another inode after the
recorded success. A committed metadata row has the same limitation. Repeated
puts therefore retain verification and synchronization under the CAS permit.
Avoiding those barriers would require bounded file-identity and invalidation
ownership, whose latency benefit must justify its retained resources and trust
contract.
