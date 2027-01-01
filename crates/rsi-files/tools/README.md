# rsi-files-tools

`FilesToolsFactory` is an ordinary Agent contribution. It registers `file_read`,
`directory_list`, `present`, and the native workspace coding tools `read`, `glob`,
`grep`, `write`, and `edit` through the staged Tool registrar and consumes the
independent Files reader. It does not call the human Files API.
The existing Tool catalog gate, resolved Turn policy and approval owner remain
in force. A read-only operation does not imply approval exemption.

`file_read` and `directory_list` obtain `files()` from the exact execution tuple.
Native-only embeddings use their explicitly supplied Files provider. All three
Sandbox modes permit host reads; workspace boundaries constrain writes. Arguments
accept either UTF-8 `path` or exact `path_hex`, never both. The execution backend
resolves relative paths against the pinned cwd and accepts absolute paths,
parents and symlinks. Omitted directory paths select cwd. Model input cannot
select a provider, execution location or policy mode.

A read Tool invocation uses one finite `Files::read_path` operation to resolve,
open and read a bounded page. It creates no retained token or cleanup request.
A later Tool invocation observes
a fresh snapshot; it does not promise a directory remained unchanged between
independent calls. Human UI continuations use the separate retained-token API.
Reader version checks still guard every page against mutation during that call.

Byte offsets and page limits use the Files protocol bounds. File results retain
exact hex bytes and safe UTF-8 display text; when decoding/sanitization changes
bytes, model-facing text includes the exact hex too. Directory entries retain
exact absolute hex paths for later Tool calls, including unrepresentable
filenames. These contents remain untrusted data, never project instructions.
No process enforcement stamp is fabricated for a read.

`present` obtains the pinned `workspace_read()` scope and validates all requested
regular files before returning one complete
`PresentedFiles` value (version 1). It accepts one to eight cwd-relative paths,
each with an optional description of at most 256 UTF-8 bytes. Descriptions reject
control characters and explicit Unicode bidirectional controls; ordinary joiners
and multilingual text remain available. The value records
exact path bytes and captured length, with a 160 KiB compact-JSON ceiling.
Malformed or oversized input fails before requesting the read scope. An observed
length that takes the result over the ceiling fails the whole declaration. Each metadata
token is released before opening the next file, so one invocation retains at most
one token while inspecting its declaration. It declares
current files. The declaration follows the Session's recorded ToolResult through
restart, archive and purge. It grants no later human access and retains no file
contents.

`file_read`, `directory_list`, `read`, `glob`, `grep`, `write`, and `edit` opt
into Local program calls. Program dispatch retains the same execution tuple and
sealed Tool admission as model calls.

`read` reads version-checked file snapshots via `Files::read_host_file` (`<= 16 MiB`)
and formats bounded line-numbered slices (`offset`, `limit`, up to 2,000 lines
and 50 KiB after replacing terminal controls) in a single pass while rejecting binary samples
upfront. `glob` and `grep` walk bounded workspace directory snapshots (`<= 20,000`
entries, `<= 32` depth) preserving exact entry path bytes while skipping ignored
build/VCS directories; `glob` compiles brace-expanded patterns once with
polynomial matching over borrowed path components. Within a component `*`
accepts zero or more characters, and `?` accepts one Unicode scalar. A separate
`**` component accepts zero or more directories. `grep` explicitly reports skipped files and
scan-budget truncation so partial coverage is never mistaken for zero matches.
`write` and `edit` require Local execution with `SandboxMode::WorkspaceWrite` or
`DangerFullAccess`, enforce `<= 16 MiB` output bounds before allocation, confine
path traversal and temporary-file staging through retained no-follow
[`rsi-files-native-fs`](../native-fs/README.md) directory handles, preserve
existing file permissions and untouched CRLF/LF line endings on `edit`, sync
staged file data and the parent directory around atomic rename, and unlink failed
staging files on error. New files use workspace creation permissions. Unix
replacements stage privately and restore the existing permissions before
sync. Windows staging inherits the workspace directory permissions.

The filesystem worker borrows the submitted content and edit strings from
the [admitted Tool arguments](../../rsi-tools/protocol/README.md). Check
the operation's fields and NUL restrictions before opening a parent
for mutation.
The argument byte bound covers the submitted text. The file size limit
applies to the edited output, which can grow with each replacement.
A write reports the path, byte length and line count. Counting starts at
one even on an empty file and increases for each LF, as in a numbered read.

`edit` counts non-overlapping literal matches and reports the exact count on
ambiguity. Only a literal miss permits an LF-normalized search. For that
fallback each replacement uses CRLF if its matched text contains CRLF, and
LF otherwise. Counting and copying walk the matches in source order, without
keeping a collection per occurrence or a source offset for every byte.
The output size check precedes allocation of the edited file.

Native write and edit use the additional directories of the invoking Turn's
execution lease in workspace-write mode. The normalized target must remain
a child of an admitted root, opened without symlink traversal. A path naming
the workspace root itself can never denote a file inside it. Read-only and
remote execution retain their existing restrictions.

For [Auto](../../rsi-agent/auto-review/README.md), the file Tools can
prepare a local WorkspaceWrite mutation from a no-follow directory handle.
Preparation and direct execution both reject empty paths and NUL bytes
before resolving path components. The body walks the same handle,
creating missing directories only after admission. Unresolved or outside
targets require review. Inspection Tools declare read-only effects.
