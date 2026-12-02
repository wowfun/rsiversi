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
exact path bytes and captured length, with a 160 KiB encoded ceiling. Each metadata
token is released before opening the next file, so one invocation retains at most
one token while inspecting its declaration. It declares
current files; it neither snapshots contents nor grants later human access.

`file_read`, `directory_list`, `read`, `glob`, `grep`, `write`, and `edit` opt
into Local program calls. Program dispatch retains the same execution tuple and
sealed Tool admission as model calls.

`read` formats bounded line-numbered slices (`offset`, `limit`, up to 2,000 lines
and 50 KiB of UTF-8 output) while rejecting binary samples upfront. `glob` and
`grep` walk bounded workspace directory snapshots while skipping ignored build/VCS
directories. `write` and `edit` require `SandboxMode::WorkspaceWrite` or
`DangerFullAccess`, confine `WorkspaceWrite` targets to non-symlink paths inside
the pinned workspace root, preserve CRLF/LF line endings on `edit`, and commit
through temporary-file sync plus atomic rename.
