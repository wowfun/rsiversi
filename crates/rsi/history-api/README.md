# rsi-history-api

Workspace scopes carry `WorkspaceKey`, the complete coordinate key, independently
of a directory's registration lifetime. The owner resolves the current registry
record before authorizing a source; registration IDs are not history scope keys.

Progress reports `metadata_unavailable` when a metadata family or source Header
cannot be enumerated in this pass. Other families and known sources still advance;
the failed family is retried by a fresh discovery pass. A partial scan never claims
`discovery_complete`.

Per-source `Coverage` carries `indexed_through`, `observed_through` and
`omissions` as canonical unsigned decimal strings in JSON. Decode these
as `u64` at the boundary. A JSON number, sign, redundant leading zero or
value beyond `u64::MAX` is invalid. The indexed position cannot exceed
the observed horizon. An unindexed tail requires `has_more`.

This wasm-safe contract exposes lexical history separately from
navigation's metadata search. Queries select Conversation, Workspace or
AccessibleHost: currently authorized registrations and locally saved history
on this Host, including offline SSH and disconnected ACP journals. Searching
never connects targets, starts peers, scans directories or registers workspaces.
Models derive their workspace and target from the actual Agent caller; the global
human API is not a model or Program tool. Hits carry precise source scope and
remain candidates.
Read and freeze reread the original through its source owner and reject a changed
Header, observed epoch, text digest, content coordinate or byte length.

The human `history/search-stream/2` subscription accepts
`{scope,query,after?,continuation?}`. An initial call or a discovery
continuation advances the disposable index. A query cursor reads already
indexed results. Callers supply at most one continuation kind. Zero or more
`{type:"matches",matches,labels}` frames of up to eight candidates precede a single
`{type:"done",progress,next}` frame. A stale query cursor yields a terminal
`{type:"stale",reason}`. No candidate, count or continuation may be emitted
after origin, protected Session or execution location authority is revoked.
`labels` maps native Session IDs in the same frame to their current
`{title,archived}` from Navigation. A nullable title follows Navigation's
256-byte title contract. The first match for a Session carries its label
when authorized and available. Missing labels do not suppress matches.
An external conversation never supplies or consumes a native label.
Match `highlights` are ordered, non-overlapping half-open UTF-16 code-unit
ranges in `hit.preview`. They carry no original-selection authority.

Query reads the existing index. Discover scans saved metadata and advances a
bounded batch of pending sources; DiscoverQuery (`discover_query`, mutation)
advances one discovery and indexing step and immediately executes the lexical
Query on the resulting authorized snapshot, returning Matches in a single IPC
round-trip. Progress reads authorized coverage. A discovery pass consumes at
most 4096 native/ACP metadata items. Workspace registration is checked for each
source; discovery does not enumerate unrelated registered directories.
Discover handles up to 512 metadata items and one window for each of up to
256 pending sources per step. DiscoverQuery handles up to 4096 metadata items
and 4096 indexing windows. It reserves one window per pending source and can
use spare windows for longer native conversations before returning results.
External journals advance one page per source. Both operations read 256-item
native Store pages and 64-item external pages, stop at 8 MiB of estimated
metadata and yield after 16 MiB of derived documents between windows.
Use the returned continuation for remaining work. Machine speed does not select the indexed prefix.
Retained identities and continuations fit 2 MiB. Admitted work retains its permit through actual settlement
under the 30-second request deadline. End-of-scan is not an atomic Host snapshot.
Coverage separates discovery progress and limits from source indexed/observed
horizons, omissions and remaining work. Refresh starts another finite pass.
Rebuild deletes selected source entries; Reset accepts a Workspace range and rebuilds at most 64 admitted sources per
step, returning the next exclusive source key for interruptible progress. Query cursors bind query, scope, actual caller, authorized
source set, cache generation and content revision; changes require a fresh search
with Stale. A Conversation range selects an exact source on the same query path. Discovery
continuations are opaque owner-retained tokens bound to the caller and range.
Resuming a pass replaces its continuation. Reusing the old token or changing
caller or range yields Stale without advancing the original pass.
Unauthorized sources contribute no identity, preview or count. An exhausted
execution pool returns Capacity. The caller can retry the same discovery
continuation. An execution resolver reporting shutdown stops the request.
Results contain at most 64 hits and
256 KiB, queries at most 256 bytes, and original reads at most 64 KiB of UTF-8.
The untrusted preview is a query-dependent excerpt of at most 2,048 UTF-8
bytes. Its offsets do not identify a selection. Read or freeze uses the
original coordinates and digest, independently of the preview.
Freeze binds the selected original to an independently authorized actual target
Session Header through caller-scoped admission. Authorized humans may read
protected history; capture follows [References' protection rules](../../rsi-agent/references/README.md). Human
selection transfers immutable data, never source authority.
