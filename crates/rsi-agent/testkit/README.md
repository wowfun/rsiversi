# rsi-agent-testkit

Deterministic process-local Agent fixtures. The Memory Store implements the
same mechanical contract as SQLite: append admission preserves the indexed
turn lifecycle, and Fact pages stop before the aggregate encoded-byte bound.
Checkpoint reads share their immutable backing allocation and retain each
caller's exact byte admission through the last returned clone or slice.
It supports explicit append-failure injection. Its ordinary factory is for
lifecycle and composition tests only.
Its validation boundary checks Session existence: every stored value is already
typed and every mutation preserves the mechanical invariants under the same
lock. It has no raw-file corruption or disk-reopen boundary to revalidate.
An atomic Agent commit saves only the touched sessions and their mailbox and
activation rows. A failed graph, capacity or quiescence check restores them before
releasing the lock. Activity and recency indexes change only after acceptance.
Unrelated sessions, read diagnostics and CAS allocations stay in place.
Each session owns its mailbox, queue slots and ready positions. Cross-session
reads use the ordered ready index and the direct children of each parent.
Ready-root selection skips adjacent duplicates in index order and stops at
the first visible root beyond the page.
The child header owns its path and task name.

The reusable mechanical conformance harness runs unchanged against Memory and
SQLite. Backend-specific corruption, filesystem, reopen, and writer-lease
evidence remains with SQLite.

Native Fact/control CAS references must name an existing publication of the exact
length before either append path commits. Prepared CAS values retain their backing
allocation. Memory has no deletion/maintenance capability or Domain reference registry;
retirement, pure Domain codec coverage and filesystem ownership tests use SQLite.
