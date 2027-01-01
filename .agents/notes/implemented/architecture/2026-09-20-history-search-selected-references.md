---
name: Rebuildable product history search and exact selected references
---

## Problem

Navigation searches bounded Session metadata, while references capture only the
latest bounded suffix. Neither can retrieve and freeze an older precise hit.
External observations have a different identity and replay epoch from native
Facts. A normal Fact page may materialize a 36 MiB record before a product can
apply its smaller scan budget.

## Decision

Keep metadata navigation distinct from a product-owned `ProductHistorySearch`.
Use an independently leased SQLite FTS5 cache outside the Agent Store root, with
native Header/cursor and external observation epoch/cursor checkpoints. Index
only direct human text, visible assistant text and explicitly exported Tool text;
exclude reasoning and provider request data. Treat FTS results as candidate source
coordinates. Defer the selection digest for fields that fit one SQLite page.
That keeps a page of matches cheap to reconstruct while avoiding repeated
multi-megabyte hashing for long results. The authoritative reread checks the
entire selected field regardless of the excerpt. Check workspace scope separately
for searching, reading and freezing a reference. Never manufacture native Facts
from external observations.

An index can contain private conversation text. SQLite opens paths and creates
its own journals. An exclusive writer lock alone cannot keep the Windows
directory in place. Use the existing lock as the pin for a private parent so
the path stays valid without a second guard file. Refuse an unprotected
pre-existing parent before touching its contents. A configured directory may
belong to another application.

Use WAL with NORMAL synchronization for the derived search index. The single
owner can keep SQLite's WAL index in memory. A 4 MiB checkpoint interval
amortizes syncs across bounded cleanup batches and coverage publications.
This introduces a live journal and can move some work to close. A power
failure can lose recent index updates. Each lost position is recoverable from
the authoritative source. Scope checks and original reads remain mandatory.

A native message hit can be older than the loaded sidebar directory.
Storing its title in FTS would require updating that cache on every rename.
Waiting for a second client request rendered a raw ID until another network
response arrived. The human search stream instead reads current labels in
the committed Navigation document for already authorized native matches.
Only missing saved titles need a first-prompt lookup. Hydrating full
directory summaries would also read access, workspace and schedule data
that the search never uses. Revocation still stops publication and
unavailable metadata leaves the authorized hit usable.

Give History a read-only view of the ACP journal. A live peer's pending
permission requests have no role in identifying a searchable source. Reading
a page to infer its extent would decode text before deciding whether to
index it and could report only the end of the first page. Use the last
sequence of the visible epoch. A global sequence can also include a staged
or discarded replay.

Discovery enumerates saved native and external metadata directly. Workspace
authority is checked for each source rather than through a discarded preliminary
registry sweep. The one indexing slot selects pending work from freshly observed
horizons; it does not revisit complete sources merely to advance its rotation.

Introduce mechanical forward Store windows with pre-body byte admission. Index
batches inspect at most 256 records and 16 MiB; oversized rows are recorded as
coverage omissions, not silently skipped. Query pages retain at most 64 hits and
256 KiB. Two retained workers, a 1 GiB index ceiling, bounded SQL work and explicit
coverage/rebuild state keep a damaged or lagging cache from becoming authority.
Derived documents also stop before the next original at 8,192 fields or 64 MiB,
preventing short text fields from amplifying unbounded metadata. Retirement drains
dispatched operations before releasing the directory lease. Host startup awaits
enabled history and API owners before publishing a fixed capability snapshot;
otherwise a cache rebuild could permanently hide operations on that connection.

Reference envelope version 2 distinguishes native and observed source identities,
exact record/content kind and UTF-8 selection ranges, source cutoff and full-field
digest. The source owner rereads the selected original before freezing it into
immutable CAS. Preserve the existing two-worker/30-second reference budget,
1 MiB text and 64 KiB read windows. An old hit need not occur within the latest
1,024 Facts. Session format 17 and Store schema 23 reject their exact predecessors
without migration or modification of old database bytes.

## Alternatives considered

Putting FTS tables in the Agent Store would mix rebuildable product views with
durable execution authority and external protocol data. A second database under
the same Store root would obscure its exclusive lease. Reusing suffix capture
would silently replace the selected old hit with recent text. Trusting indexed
snippets would turn a corrupt or stale cache into user input authority. Generic
provider request indexing would expose reasoning and data outside the visible
conversation contract.
Caching authorization across requests would make stale permissions authoritative.
Increasing the discarded workspace sweep's limit would retain work with no
consumer and couple discovery to an unrelated registry capacity.

## Validation

Tests exercise pre-body materialization bounds on Memory and SQLite, old selected hits,
source growth, changed source identities and external replay epochs, corrupt-index
rebuild, incomplete coverage, cancellation retaining worker admission, and rejected
cross-workspace reads/references. Exact old Session and SQLite schemas must fail
without byte changes. Actual terminal, browser and Linux desktop interactions
search, open the original, choose a range and freeze it into a native draft.

## Consequences

Unicode lexical tokenization is not semantic search; the UI must state coverage
and show exact original text before selection. Large excluded records and cache
quota can leave permanent coverage gaps until the operator changes their inputs.
Source capture may become unavailable after external replay replaces an epoch;
already frozen references remain immutable and readable through their CAS owner.
