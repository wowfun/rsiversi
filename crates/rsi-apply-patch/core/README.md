# rsi-apply-patch

This package is the ordinary Linux apply-patch plugin. `ApplyPatchToolFactory`
owns the canonical helper executable path. Preparation requires only the
Tool registrar and Process, with no per-attempt state for that path.
The factory registers only the
`apply_patch` definition through `ToolRegistrarContract`. Tool execution
preflights the bounded patch before confinement, invokes the helper through
Process with the exact sole marker `--rsi-run-as-apply-patch`, joins it even
after cooperative cancellation, and accepts exactly one bounded JSON line with
internally consistent status/effect metadata.
Preparation and execution borrow patch text from the same admitted
[Tool arguments](../../rsi-tools/protocol/README.md).
Only a patch admitted for size and control characters gets a prepared
process. The Tool reports invalid text without starting a helper. The
helper checks its own input independently before parsing.
Helper input uses a bounded version-2 JSON header followed by the raw patch;
the header carries a host-supplied optional-evidence allowance. Model arguments
cannot set it. Results retain version-1 `evidence` alongside the complete effect
ledger. Only committed file effects receive diffs, computed from the actual
preflight bytes; move destination writes and source deletes remain separate.
Diffs use a complete replacement hunk with three unchanged context lines at
each edge. Invalid UTF-8, display-unsafe controls or oversized hunks omit the
body explicitly; no file is reread to reconstruct historical changes.

Optional evidence occupies at most 32 KiB of canonical JSON per call and 8 KiB
per operation, including metadata and escaping. A trusted `ToolEvidenceBudget`
extension may lower the call allowance to zero. Allocation follows effect
order; an oversized body is skipped and later effects remain eligible. The
complete ledger and a global omission flag survive even when the allowance
cannot hold the evidence envelope. Preflight reserves the maximum optional
evidence overhead in its worst-case partial-response check before mutation.
Every result has nonempty model-facing text: the ledger excludes diff bodies,
so Context's empty-content fallback cannot send evidence back to the model.
After helper start, unsuccessful exit, lost or malformed output, and wait/read
failures have unknown effects just like cancellation; none permits replay.
Once the helper has started, cancellation may race a committed filesystem
prefix before the helper can emit its sole effect ledger. After terminating and
reaping that helper, the Tool returns the family's
[`OutcomeUnknown` failure](../README.md); no ordinary model-facing result is published.

The private patch engine owns no-follow, descriptor-relative filesystem
resolution, complete preflight, bounded fuzzy-match audits, and exact partial
effect reporting. Preflight reserves file effects before discovering missing
directories and admits each distinct directory before retaining its text.
Operations share directory strings. The 768-effect and 16 KiB path bounds limit
retained directory text to 12 MiB; the response has its own encoded-byte budget.
Fuzzy audits are bounded during discovery. Only
directories absent during preflight are prospective `mkdir` effects; commit
must not create an unplanned directory if the tree changes before mutation. A
new regular file is created with exclusive no-follow openat and mode
`0644` subject to umask. Updates and moves stage with mode `0600` and
restore the preflighted source mode before sync. Each update lazily derives its rstrip, trim, and Unicode
source views at most once, so additional hunks do not repeatedly normalize the
whole target file. A mutating helper invocation is never replayed automatically.
Source line text borrows the preflight buffer; rendering writes unchanged spans
and replacement lines directly into the result. The first single-line exact
search scans only as far as its match; subsequent searches share an occurrence
index and seek from the current source position. Multi-line searches
retain KMP. All exact matches still take precedence over every fuzzy match;
this optimization does not select a nearer fuzzy edit over a later exact edit.
Descriptor-relative revalidation narrows, but cannot remove, the final
same-host race between validation and `renameat`/`unlinkat`; exact partial
effects remain the recovery authority if a concurrent actor mutates the same
directory at that boundary.
The public helper dispatcher borrows the caller's arguments after `argv[0]`
and reads stdin only for the exact sole marker. Other arguments stay available
for normal dispatch without copying them. Both activation and
helper execution fail closed outside Linux until equivalent filesystem
semantics exist.
Patch framing normalizes CRLF delimiters but preserves a lone carriage return
inside an added line. A pure-addition update with an `@@ context` marker inserts
after that exact anchor; without an anchor it appends.
Unchanged lines retain their original endings; a final line without an ending,
inserted lines and changed lines use the source's first observed ending.
Nonempty output has a trailing ending. An
`*** End of File` hunk is anchored to the final matching block. If its expected
lines do not end the source, preflight rejects the patch instead of silently
applying the hunk to an earlier occurrence.
`delta_exact` means the returned filesystem effect ledger has exact before/after
byte counts; fuzzy source matching is reported independently in
`fuzzy_matches` and does not make that ledger inexact.

An SSH Tool resolves the reserved `apply_patch` selector during preparation
and retains the opaque target plan through Approval. Local execution seals the
contribution's configured helper and empty environment through its native lease. The SSH distribution exposes
the same patch engine's exact marker in its immutable helper image. Ordinary
helper lifecycle environment never enters the patch child. Native-only embeddings
retain their explicitly supplied helper and empty environment.

Private parser properties generate 512 valid Unicode add/update documents from a
fixed seed, check exact content and line-ending preservation, then mutate framing
and path boundaries. Failures report the reproducible case number and document;
these tests need no filesystem effects. The opt-in `test-support` feature exposes
parser-only admission with the production byte, UTF-8 and control-character
checks before grammar parsing, returning the production rejection code. Corpus
tests assert acceptance and rejection reasons; the seam never mutates files.

A read-only review projection extracts affected paths through the same parser,
including move destinations. The linear bounded unified diff formatter is
shared by patch evidence and file Tool review outside Git coverage.
