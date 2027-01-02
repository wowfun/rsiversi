---
name: Independent Session retirement and scoped image retrieval
---

## Problem

A fork may legitimately need part of a deleted ancestor. Waiting for the last fork
to finish a deletion leaves navigation and scheduled work pointing to a retired
Session. A similar distinction applies to media. Knowing an image digest does
not establish that a model saw the image in its current request.

## Proposal

Separate immutable purge receipts and tombstones from per-child inherited read
grants and mechanical reclamation obligations. Limit direct independent forks to
256 per parent. Preserve an intervening grant only for continuing All chains.
Authorize and fence the tree before stopping work. A three-second timeout releases
the fence and leaves stopped work stopped. Distinguish an unseen operation from
refusal, in-progress work, cleanup after retirement and completion. Record the
first Fact kind for cold import classification.

Ship the Store and navigation change independently of the Context and retrieval
change. Bind each Tool invocation to its claim and intent sequence. Offer only
media in the prepared request, share 64 MiB for image processing and replay
metadata offline. Keep unsaved text in a bounded application registry. Anchor
edits to the pre-edit caret so repeated lines retain their original terminators.
Retry a chunked write only with proof that it never reached dispatch.

## Alternatives considered

Copying fork histories multiplies storage. Embedding grants in cleanup records
couples authorization to maintenance timing. Inferring imports from the oldest
loaded page breaks on pagination. Fetching remote thumbnails during replay
discloses every visit. Treating all socket losses as retryable duplicates writes.

## Acceptance criteria

Verify both schema refusals, cold lineage reads and reclamation, multi-window
deletion recovery, stale Tool refusal, offline image cards, editor conflicts and
mixed line endings. Retain paired release evidence for all 36 surfaces and 22
workloads before moving this decision to implemented.

## Risks

Retained descendants delay whole-file reclamation. External filesystem writers
can still race a final version check. A crash can lose unsaved in-memory edits.
