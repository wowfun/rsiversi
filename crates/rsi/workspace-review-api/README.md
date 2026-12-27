# rsi-workspace-review-api

Review scopes use `WorkspaceKey` for complete execution coordinates, independently
of the current Workspace registration identity. The owner resolves and authorizes
the current registration before reviewing its source.

Authenticated clients list interval summaries for one exact native or observed
conversation in a registered workspace, then read one file diff from that interval.
The owner reauthorizes workspace and source for the actual API origin on every
request. Location admission covers the snapshot read or the complete diff operation. Offline
source metadata may be read with Use. A live connection is unnecessary for
stored patches or live summaries. Lists return at most
32 summaries and 1 MiB; file pages at most 64 entries and 256 KiB. Diff pages carry
at most 64 KiB of valid UTF-8 text. IDs and sequence cursors are canonical
strings. File indexes and UTF-8 byte offsets are bounded JSON numbers.
A request without a retained comparison returns `Expired`. A running tool can expose a pending review. A retained comparison
returns its file list, including an empty first page when no changed file was
captured. Its summary distinguishes complete coverage from partial coverage and
reports a non-Git omission when a Tool could mutate paths outside the captured targets. [Comparison retention](../workspace-review/README.md)
defines how long these outcomes remain available.
Reads confer no execution, rollback, staging or restore authority.

`workspace_review/latest/1` returns zero or one summary for the authorized
scope, optionally limited to one Turn. `workspace_review/list/2` pages up to
32 summaries with an exclusive opaque cursor, newest committed changes first.
Files and Diff resolve the exact comparison ID.
For a native Turn, `workspace_review/preview/1` takes the same scope, the
Turn and one literal path. It resolves the latest retained comparison in
one read and returns its first file page and the first 64 KiB of that
path's patch. A preview with no matching comparison or file carries no
patch. The preview never opens or refreshes a working file. Each bundle admits at most
64 files and 2 MiB. An unavailable or partial comparison never implies
unchanged contents.
