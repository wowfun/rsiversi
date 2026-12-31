---
name: Zstandard session log, slim catalog index and non-blocking workspace review
---

## Problem

Schema 62 of [`rsi-agent-store-sqlite`](../../../../crates/rsi-agent/store-sqlite/README.md)
stored individual `SessionFact` and `AgentControlRecord` rows across 23 SQLite
tables and 31 secondary indexes with `page_size = 1024` and
`PRAGMA synchronous = FULL`. Small records (`< 256 B`) remained uncompressed and
larger records compressed as isolated single-row Zstandard frames unable to
share an LZ77 window across repeated JSON keys, bloating a 45-turn conversation
to ~710 KB of SQLite state (versus ~93 KB in DeepSeek Harness) and issuing 5–6
synchronous filesystem flushes per turn. Cold activity-cut batches also replayed
full canonical histories across up to 64 validation jobs.

Separately, [`rsi-agent-executor`](../../../../crates/rsi-agent/executor/README.md)
synchronously awaited [`rsi-workspace-review`](../../../../crates/rsi/workspace-review/README.md)
turn-start capture before dispatching the model request, spawning sandboxed
`git` subprocesses on every turn even in non-Git directories and on pure chat
turns that invoked zero tools. [`rsi-api-http`](../../../../crates/rsi-api/http/README.md)
also omitted `TCP_NODELAY` and forced `Connection: close` on every HTTP/1.1
response because handshake permits were held for the full connection lifetime.

## Decision

Advance the Agent Store to schema 64 with a hybrid layout inside
`rsi-agent-store-sqlite`:

1. **Concatenated checksummed Zstandard per-session logs**
   (`sessions/<shard>/<sha256(session_id)>.log.zst`): Frame 0 stores the
   immutable `SessionHeader`; live intra-turn steps stage small records in a
   crash-safe compressed `tail_frame` inside SQLite WAL and seal multi-record
   checksummed Zstandard frames (around `32 KiB` uncompressed, or during
   explicit compaction and targeted purge) into
   `.log.zst`, syncing file data and newly created shard directories before
   publishing byte watermarks in SQLite and reconciling uncommitted suffixes via
   transaction rollback and `sessions/staging` on exclusive reopen.
2. **Generation-numbered single-frame Context checkpoints**
   (`sessions/<shard>/<sha256(session_id)>.<gen>.ckpt.zst`): Only the latest
   validated `StoredContextCheckpoint` is retained per session, with retired log
   and checkpoint files tracked in `pending_file_reclamations` behind a synced
   catalog transition and reader snapshot epoch fence.
3. **Slim `512 B`-page WAL SQLite catalog** (`sessions.sqlite3` with
   `PRAGMA synchronous = NORMAL` during live steps and a WAL truncate
   barrier on close and maintenance): Retains cross-session
   ordering/activity scalars, active scheduling state, domain heads, bounded compressed `session_index`
   metadata spilling immutable historical prefixes into `session_index_pages`,
   reference/purge tombstones and CAS metadata, eliminating per-fact/per-control
   SQLite B-tree tables and empty root-page bloat.

New catalogs keep the Session key in a separate SQLite primary index.
In a `WITHOUT ROWID` table SQLite compares index cells that include the
compressed tail. A key lookup can traverse every overflow page of several
unrelated Sessions, including the separators in internal B-tree nodes.
A rowid table keeps those separators small. Both physical layouts implement
the same logical schema. A Store opens each layout in place and keeps its
one reader and writer path.

The WAL checkpoint covers each committed inline tail. Closing preserves those
tails so that shutdown work follows pending writes and retirements. Recompressing
all tails on exit would read every Session index, sync potentially thousands of
small log files and prevent subsequent appends from sharing the open frame.
Replacing an inline tail also leaves the previous SQLite overflow chain on the
free list. The last writer can release a bounded number of these pages before
its existing checkpoint without enumerating Sessions. A large backlog remains
work for explicit compaction. Purge receipts report the physical free list at
the time of the read, independently of the durable deletion counts.

Choose the [automatic checkpoint interval](../../../../crates/rsi-agent/store-sqlite/README.md)
by page bytes. During a conversation, frequent checkpoints copy successive
versions of the same overflow chain and extend the main file in small pieces.
On ext4 the extra block that describes those extents can survive truncation
at close. A larger interval trades more live WAL space and potentially longer
intervals between syncs for fewer writes. Keep the close barrier and the
operations that explicitly require full synchronization independent of this
interval.

The scheduler needs a per-root ordering distinct from the mailbox's queue slot
when a completion or program notice is promoted. Keeping that cursor on its
pending message lets SQLite maintain the ready subset as part of the same row
write. A second table duplicated the root, session and message keys and required
a join to recover the message source.

A 512-byte index page can spill a short mailbox record to an overflow page.
In the retained writer cases, suppressing delivery and options defaults alone
left the repeated keys and original slot above that threshold. SQLite can
index the two parts of the primary key directly. A successor needs its
inherited slot because the replacement has a new identity. Ordinary messages
already identify their slot. Command inputs likewise carry the invocation
digest in their canonical message ID. Keeping the request separate preserves
its full identifier range and still distinguishes invocations of that request.

A settled lookup needs an identity and positions. It already reads the
acceptance to return the message. Duplicating acceptance metadata on each
settlement increases index decoding and rewriting as the tail grows. Keep
the state that subsequent controls can change, including the resolved target
and inherited successor slot. Keep the discard reason so a discarded message
needs only the acceptance read. Claims still select the exact claim control.

In `rsi-workspace-review` and `rsi-agent-executor`, probe local workspace
ancestors for `.git` before spawning `git` and start turn-baseline capture
asynchronously in the background without blocking model dispatch, awaiting
baseline settlement only before the first tool execution (`first_tool`). In
`rsi-api-http`, enable `TCP_NODELAY` on accepted TCP sockets and acquire
unclassified request permits per HTTP/1.1 exchange so persistent keep-alive
connections reuse sockets safely.

## Alternatives considered

Larger pages reduce the number of reads per overflow chain while still
copying the payload and increasing the size of sparse tables. Mapping the
database can avoid reads from the main file. Key comparisons still walk
the chains, and the mapping leaves WAL reads unchanged. Explicitly
splitting the tail into another table would add a join and a second owner
for the Session row.

Compressing rows below 256 bytes inside the existing 23-table `1 KiB`-page
SQLite layout recovered less than 10% of the storage gap in offline testing
because B-tree leaf, index and per-frame header overhead dominated. Skipping
workspace-review capture altogether until tool call start would miss baseline
state if an external writer or first tool raced turn start; asynchronous
turn-start capture awaited at `first_tool` preserves exact before-tool state
with zero pre-model latency on chat turns.

## Consequences

The compact primary index costs one root page and a key and rowid per
Session. With 1,500 representative short Sessions on 512-byte pages the
catalog grew by 47 KiB. On bundled SQLite, 384 mixed-key existence probes
then needed four reads after warmup, down from 53,512.

Single-session persisted bytes on a 45-turn workload drop from ~710 KB (+430 KB
browser IndexedDB) to <= 80 KB (`<=` DeepSeek Harness's ~93 KB), per-turn disk
flushes drop from 5–6 synchronous commits to buffered append + turn-frame
compaction, non-Git workspaces spawn zero repeated `git` checks across turns,
and HTTP/1.1 loopback clients reuse keep-alive connections without Nagle delay.
Pre-63 Store directories fail closed with `StoreError::SchemaMismatch`.
