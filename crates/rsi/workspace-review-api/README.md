# rsi-workspace-review-api

Review scopes use `WorkspaceKey` for complete execution coordinates, independently
of the current Workspace registration identity. The owner resolves and authorizes
the current registration before reviewing its source.

Authenticated clients list interval summaries for one exact native or observed
conversation in a registered workspace, then read one file diff from that interval.
The owner reauthorizes workspace and source for the actual API origin on every
request. Location admission covers the snapshot read or the complete diff operation. Offline
source metadata may be read with Use; a live connection is unnecessary for Local
scratch or live summaries. Lists return at most
32 summaries and 1 MiB; file pages at most 64 entries and 256 KiB. Diff pages carry
at most 64 KiB of valid UTF-8 text. IDs and sequence cursors are canonical
strings. File indexes and UTF-8 byte offsets are bounded JSON numbers.
A request for an evicted comparison returns
`Expired`. A running tool can expose a pending review. A retained comparison
returns its file list, including an empty first page when no changed file was
captured. Its summary distinguishes complete coverage from partial coverage and
reports a non-Git workspace as an omission. [Comparison retention](../workspace-review/README.md)
defines how long these outcomes remain available.
Reads confer no execution, rollback, staging or restore authority.

The `workspace_review/latest` read returns zero or one summary for the authorized
scope. When a Turn ID is supplied, it searches only that Turn. It uses the
source acceptance sequence, execution coordinate and start time to select the
newest matching comparison. Pending captures are visible after their
baseline is available. Its summaries reply has no continuation. The paged list
remains ordered by opaque interval ID.

Summary field limits keep a full 32-entry page within the wire limit. A diff
page fits even when every text byte needs JSON escaping. Changed-file pages
have variable-length names, including both names of a rename. The owner packs
up to 64 rows with at most 240 KiB of compact row bodies. The reader accepts
up to 256 KiB for the complete file reply. Only file pages whose path lengths
could exceed the limit need an exact size measurement.

Clients parse paged Unified Diff text with `StreamingDiffParser`, retaining only
the expected byte cursor, active hunk coordinates and at most one incomplete line
buffer capped at 256 KiB across 64 KiB pages. A single line exceeding 256 KiB
without a newline transitions the hunk to `LineTooLong` truncation without
growing the buffer further, resuming normal line framing after the next newline.
The workbench takes the decoded text of each page directly. Page boundaries
preserve whole Unicode scalars. A final CR counts toward the limit before
removal. For an oversized line the workbench shows the complete scalars in
the first 256 bytes followed by an ellipsis.
Inside the ranges declared by a hunk, the first character identifies an
addition, deletion or context line even when its remaining text resembles a
file header. A missing-newline marker consumes no line on either side.
