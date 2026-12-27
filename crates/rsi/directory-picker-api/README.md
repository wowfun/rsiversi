# rsi-directory-picker-api

The Host desktop operations use the actual authenticated credential. The local
operator and the Host's managed local-web credential can query verified local
launchers (`directory/open-targets/2` Read), read a bounded cached launcher icon
(`app-icon` v1 Read, resolved in-process from XDG desktop/icon files on Linux
without subprocesses and capped at 128 KiB), open an existing local workspace
directory or file in a verified launcher (`open-app` v1 Mutation, including
`system-default`), reveal an existing local directory (`reveal` v1 Mutation),
invoke the Host's native OS folder picker when available (`pick-native` v1
Mutation, returning an optional validated physical directory path or `null` on
cancellation) or ask the Host to open its editable Settings file
(`open-settings` v1 Mutation). The separate `settings-document` v1
Read returns a boolean. It never discovers applications. Both reads and the
Settings handoff take JSON null. The handoff returns null on acceptance. It takes no
path and exposes no file contents. Acceptance says nothing about a later
edit or a live configuration change. An uncertain handoff is never retried.

One null request returns a single activation-scoped catalog of at most
64 entries. It includes the system default opener and file manager when
the local desktop supports native handoffs. Directory controls omit
`system_default`. File controls omit terminals and treat the file manager
as Reveal. Discovery does not examine a user path. Existing path validation
and desktop authorization take place at launch.
The icon lookup returns `null` for a valid ID outside this catalog or an
entry without artwork. Read only regular icon and desktop-entry files up
to 128 KiB each. An unavailable or oversized file leaves the launcher usable.

An ordinary paired device keeps browsing under the picker grants below.
It receives an empty catalog, `null` for
`app-icon`, a false `settings-document` and `native_pick` flag and
`ApiError::Unauthorized` on all desktop mutations including `pick-native`. When
the Host's inherited launch environment carries a non-empty `SSH_CONNECTION` or
`SSH_TTY`, reads likewise return an empty list, `null` or false. Mutations
return `DesktopUnavailable`.
Clients offer workspace reveal when the catalog contains a file manager.
Installed applications (file managers, VS Code, Cursor, Zed, JetBrains IDEs, and
system terminals) are resolved lazily in-process via filesystem and `PATH` stat
without spawning registry or shell probes, and `open-app` executes strictly via
structured `Command::new(bin).args(...)` with a credential-scrubbed environment.
It produces no durable record. If a verified executable disappears before
launch, the Host may retry once with a new resolution of that application.
A subsequent catalog read omits an application that no longer resolves.
Windows and WSL use Explorer, including WSL services that inherit no interactive
shell variables. On graphical Linux, reveal opens the parent directory.
Opening a directory with the file manager opens the directory itself.
Explorer receives the target alone for this action. Only a reveal or a file
selected in its containing directory uses the selection switch.

The standard product's directory picker uses authenticated version-2 `status`,
`list` and `create` operations. Its ordinary client plugin is shared by Worker
and native GUI transports. Status reports platform support and grant availability;
it discloses no filesystem paths. Every request explicitly selects an execution location. Local browse and creation
require ConfigurationAccess; SSH browse and creation require the caller's current
Use grant for that exact target. The caller is the device behind the browser
cookie, independent of any shared conversation principal. Status tests admission without connecting or
disclosing target paths. A known workspace path can still be registered independently.

List accepts an optional absolute UTF-8 path in the selected location, at most 16 KiB. Omission selects
the Local home captured by composition, or the target account home resolved by the helper. The result names physical path, physical home,
path-component breadcrumbs, directory entries and explicit truncation and skipped
name or target indicators. It is one sorted window, not a paginated catalog: at most
1,000 entries and 2 MiB encoded, ordered by UTF-8 name bytes. Hidden entries remain
marked so display filtering does not imply an exhaustive visible directory.
Each entry has a physical absolute target path, name and symlink/hidden flags.
For listing and creation the target parent determines the component limit.
Unix names allow up to 255 UTF-8 bytes. Local drive names allow up to 255 UTF-16
code units, including both units of a supplementary character. The full path
and reply still use UTF-8 byte limits.
Broken/cyclic links and nondirectories are not selectable. A user may enter a
deeper path directly when a list is truncated.
Paths may use Unix roots or Windows local drive roots. Windows physical replies
use `C:/` roots and forward slashes; breadcrumbs exclude the root. Validation is
independent of the client platform. Reply validation compares borrowed path
components and enforces the encoded size limit without buffering a second copy.
For bounded paths, breadcrumbs and row counts, the request path and entry
string lengths can prove the entire listing fits even with maximal JSON escaping.
This sufficient bound is shared with the producer. Crossing it triggers
exact measurement and does not itself reject or truncate a listing.
UNC and device namespaces are outside this
contract. The native owner also validates its platform grammar and filesystem.

Create accepts a parent and a single nonempty name within that component limit,
rejecting separators, NUL, dot and dot-dot, and rejects existing targets. It neither
recursively creates parents nor overwrites. The result is a physical directory
path suitable for Workspace registration. Unknown creation outcomes require
explicit readback and must not be retried automatically.

Hosts outside Unix and Windows expose Unsupported through the same capability, allowing manual
path registration without failing required client activation. Clients validate
closed replies, input/output bounds and request identity before presentation.
