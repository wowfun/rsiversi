# rsi-files-native-fs

Windows callers may validate the native absolute path grammar without I/O, and
verify an already acquired directory's private policy without creating a guard.

Unsafe code is confined to the Windows native syscall module, where each operation
documents its contract. Common code, the Unix implementation and the rest of the
Windows adapter retain the crate's unsafe-code denial.

This library owns directory-handle opens without following links.
Unix absolute root acquisition starts at `/`. On Linux, an existing root
needs only the returned descriptor when `openat2` can resolve the path in
one call with `RESOLVE_NO_SYMLINKS`. Missing directories, paths longer
than a single system call accepts and kernels without that operation use
the component walk. Relative directory and file opens descend from an
already owned opaque `Directory`. Root and parent
components cannot redirect an operation through a symlink. Parent traversal and
absolute paths are rejected at relative entry points. Empty relative directory
paths clone the supplied handle. Renaming the root leaves existing handles bound
to the original directory.
A direct child needs just the returned handle. Linux uses the same
single-descriptor rule for nested names that fit in one `openat2` call.
The kernel resolves them below the retained directory without following
links. Longer paths and kernels without that operation descend through
owned directories, borrowing the retained parent for the first component.
No nonempty descent duplicates the root or reopens its absolute path.
Single-child kind lookup uses the retained directory without enumeration or link
traversal. On Unix an operation taking one name accepts a nonempty component
other than `.` and `..`, with no NUL or slash, including a trailing slash.

An opened regular file's `FileStamp` supplies one opaque version for conditional
edits and watch notifications. It carries the file identity, byte length and
both native timestamps at full precision. Consumers compare stamps directly
in process and encode the version only where a text token is needed.
`Directory::stamp` observes the same native identity and timestamps on a
retained directory handle. A listing watch compares this value directly so
that replacing a directory while preserving its last-write time invalidates
the listing without opening children.

On Linux a consumer can arm a one-shot change signal on an already opened
regular file or directory. Each arm takes an optional clean descriptor and
returns the descriptor and watch identifier. Disarm and drain that pair
synchronously before reuse. The caller retains the descriptor and must
retire it if cleanup fails. The kernel follows the
retained descriptor through procfs. A readable signal is a hint to reacquire
and check the target under the original policy. It carries no path authority.
One notification descriptor can cover the distinct parent directories of
a set of relative inputs. This also observes creation of a missing leaf and
replacement by rename. Arming resolves parents beneath the retained root
without following links. If a parent cannot be watched the caller falls back
for the whole set.
Missing procfs or kernel watch capacity can prevent arming. An ancestor move or
a remote write can escape notification even when arming succeeds. A Linux caller
can also check the stamp of an absolute name with a metadata-only handle,
refusing links in any component. Failure requires the caller's normal resolution
path. A successful comparison conveys no authority to open the name.

Private staging creation, single-component hard-link publication and removal use
retained directory handles. Publication never replaces an existing destination;
callers own content verification, synchronization order and recovery. A lock file is one
regular, singly linked child opened read/write through the retained parent.
Opening creates a missing name without replacing or truncating an existing
one. Callers select the lock scope and keep that name stable while in use.
On Windows a private lock can itself keep its private directory nonempty.
The lock handle and the matching directory handle exclude deletion. Keep
both for the lease lifetime. The lock is opened or created in one relative
operation with a private creation descriptor. It grants read and lock
access plus DACL repair for a file owned by the current user. Ownership,
type, spelling and the single link are checked before any repair.
Windows private append handles use the same no-follow, single-link open
and creation policy. They require an exact private descriptor, grant
append access without overwrite rights, and never repair a DACL.
Windows also exposes explicit rename of a private regular file or private directory
through its retained parent. The caller selects replacement. The source handle
must match the requested type and private policy. The parent may have an
inherited ACL. The caller owns exclusive maintenance admission.
Windows namespace pins support the same operations without reopening absolute names.
Windows single-child operations admit one component of 1–255 UTF-16 units
without truncation. Hard links and renames supply its exact byte count,
even when a one-unit name needs trailing padding to fill the native
[link](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_link_information)
or [rename](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)
structure.
Windows can also privatize one owned child directory relative to a retained
parent. This explicit mutation returns the admitted child handle.
Single-component empty-directory removal also uses the retained parent and
refuses links and nonempty directories. Callers own traversal bounds and must
release a child's namespace pin before removing its permanent guard.
Explicit link removal opens the link itself through the retained parent and
checks its exact long-name spelling on Windows before marking it for deletion. It
verifies its reparse/link type before unlinking; it never opens the target.
On Windows, `remove_child_tree_no_follow` descends through retained directory
handles and deletes reparse entries as links. Removing an absent child succeeds.
On Unix, `remove_child_tree_no_follow` recursively removes a validated
single-component child relative to a borrowed parent descriptor without
following links: directories are opened with `O_NOFOLLOW`, traversed and
emptied before `unlinkat`, links and regular files are unlinked directly without
opening their targets, and an absent root child returns `Ok(())`.

`Directory`, `DirectoryEntries` and `DirectoryEntry` own the native handles and
enumeration lifetime. No public signature or dereference exposes cap-std's
path-based directory operations. An entry exposes its name and closed kind
classification, not an absolute path or an independently acquired authority.
Windows enumeration retains the original UTF-16 name. Callers can check
whether it is a valid child component under the native open grammar without
revalidating the parent. Names outside that grammar remain observable.
Only requesting the name converts its native units to an OS string.
Unix consumers may explicitly borrow its file descriptor or consume it as a
standard file for their own handle-based operations; this never reopens a path.
They may also transfer an already opened file into `Directory::from_opened_file`.
It verifies the retained object's directory type and adopts that same handle,
without resolving a name. The caller owns the original acquisition policy.
Directory metadata inspection uses the retained file without cloning a handle.

On Unix, `create_absolute_directory_no_follow` acquires the same authority while creating
missing components with owner-only directory permissions (0700, reduced by the
process umask). It preserves permissions on existing directories and validates
all components before mutation. Each mkdir and subsequent no-follow open uses
the retained parent handle. An I/O failure can leave earlier newly created
parents; the helper does not remove pre-existing or partially created trees.
Embedded NUL bytes are rejected during root preflight, before creating a parent.

On both Unix and Windows, `create_absolute_directory_and_sync_no_follow` uses
the same no-follow acquisition and additionally syncs each directory it creates
and the retained parent whose namespace changed. It preserves existing permissions
and does not reopen absolute paths for synchronization. A sync failure propagates
and may leave a created prefix; unchanged directories and later child publication
remain the caller's responsibility.

On Unix, `Directory::sync_parent_entries` flushes the directories containing
the opened directory and its ancestors through the filesystem root. It walks
up from the handle, even after a rename. No parent handle escapes. The caller
separately synchronizes the opened directory's own contents. An error prevents
acknowledgment and a later attempt repeats the walk.

The Unix `sync_directory_ancestors` helper synchronizes a caller-selected directory
and every ancestor, including pre-existing ones left by an interrupted creation.
It propagates the first failure. This path-based publication helper follows the
caller's existing directory aliases; it does not acquire no-follow directory
authority or replace the retained-handle synchronization above.

An explicit `resolve_absolute_root_alias` path operation canonicalizes only the
first component below `/` and preserves the untouched suffix. Callers choose
whether an absent first component may remain unresolved for later creation.
This supports a caller-authorized OS alias such as `/var` on macOS; it neither
opens the final root nor grants directory authority. The caller still acquires
the returned path through the no-follow helpers. Relative paths, traversal and
NUL are rejected before alias resolution. Root acquisition itself never opts into
alias resolution implicitly.

File opens are read-only, close-on-exec and nonblocking. They return a native
file handle; callers must check the opened handle's type before reading content.
Opening a FIFO cannot wait for a writer. File helpers do not read file bodies
or allocate background work. `file_stamp` captures the portable opened-handle
metadata identity (`len`, modified/changed timestamps, and OS file identifier)
for regular files without reopening paths. Callers own input length,
read bounds, cancellation, authorization and directory-handle lifetime.

Windows read-only and non-private workspace acquisition accepts any fixed local
drive (`DRIVE_FIXED`), with exact long-name spelling for every existing
component. Read volume capabilities once on the acquired drive root with
`GetVolumeInformationByHandleW`. Clones and relative descendants retain that
result because handle-relative descent rejects all reparse points, including
volume mount points. A fresh absolute acquisition or a standalone file supplied
for private verification queries its own handle. Never cache by drive letter.
Private creation, private-file opens and publication, ACL privatization,
descriptor verification and `NamespaceLease` pinning require
`FILE_PERSISTENT_ACLS` (`0x0000_0008`),
admitting NTFS and persistent-ACL ReFS/Dev Drive while failing closed with
`io::ErrorKind::Unsupported` before mutating volumes lacking persistent ACLs
(such as `exFAT`). Object identity, type and private descriptor checks still
use the current handles. Windows rejects UNC/device/verbatim input, traversal, ADS, DOS
device names, trailing dots or ASCII spaces, and all reparse points. Native I/O
adds the verbatim prefix only for the drive-root open. Subsequent `NtCreateFile`
calls are relative to the retained parent, with non-inheritable handles and
read/write/delete sharing.
[`OBJ_DONT_REPARSE`](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_object_attributes)
rejects reparse traversal during name parsing;
[`FILE_OPEN_REPARSE_POINT`](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntcreatefile)
bypasses final-component reparse processing. Every successful open checks
`FileAttributeTagInfo` on the returned handle and rejects a reparse attribute,
the wrong directory/file type, or a mismatched long name before returning it.
The long-name query uses a small stack buffer for ordinary paths. Longer
volume-relative names use a bounded retry on the same handle. The comparison
uses the returned UTF-16 extent, including on the retry.
Native UTF-16 names, including unpaired surrogates, remain lossless
`OsString` values inside this package; this does not define a wire path encoding.
Windows `resolve_absolute_root_alias` only validates the admitted spelling; it
does not resolve aliases or test existence, so `allow_missing` has no effect
there. Existence and filesystem admission belong to subsequent handle acquisition.

Windows enumeration reopens the retained directory through an empty relative
native name, verifies its volume/FileID, and owns a separate enumeration cursor.
`NtQueryDirectoryFileEx` fills one reusable, aligned 64 KiB buffer owned by the
iterator. Entries are exposed one at a time from that bounded batch; a new query
occurs only after the batch is consumed. Every record header, next-record offset,
8-byte alignment and UTF-16 name extent is checked before exposing an entry.
Iteration remains lazy and caller-cancellable between entries, with at most one
buffer prefetched. Enumeration does not provide a snapshot of concurrent changes.
Reparse entries
are classified as links, without opening or following their targets. No operation
reopens an absolute path after root admission.

Delete sharing permits renames supported by the filesystem; it does not promise
that NTFS permits an ancestor rename while descendant handles are open. Windows
directory creation sets an explicit TokenUser owner and protected DACL atomically
in `NtCreateFile(FILE_CREATE)`: the user, SYSTEM and Administrators receive full
control with child inheritance. The actual created handle's owner and DACL are
checked before returning its authority. Single-level creation refuses an existing
target; absolute creation preserves existing objects and creates only missing
components. A concurrent creation collision acquires the current component by
the same no-follow open: this operation created no object and has no earlier
identity receipt to compare. A replaced directory may be admitted as an existing
directory; a reparse point or wrong type is refused. It does not validate an
existing object's private-data policy or repair permissions. Callers must still
enforce their own admission policy.
Private-descriptor verification compares the native canonical SDDL of the expected
and observed protected owner/DACL, including ACE order and well-known SID aliases;
the informational `AI`
DACL flag added by Windows during a later protected-DACL assignment is ignored.
Inherited ACE flags and every actual ACE remain exact. It fails closed rather
than accepting every semantically equivalent ACL. Parent inheritance cannot add
ACEs to this protected DACL.
Privatizing an existing TokenUser-owned file requires metadata and DACL authority,
not write access to its contents. A reader or running executable may deny content
writes while still permitting this permission change and a same-volume rename.
Windows writable private-file acquisition uses the same retained parent and
no-reparse checks. Creation applies a protected TokenUser/SYSTEM/Administrators
descriptor atomically and verifies it on the returned handle; an existing file
must already have that exact private descriptor. Existing private directories may
have their DACL replaced only after their owner matches TokenUser. This never
changes an ancestor's permissions. Writable directory reopen remains relative to
the retained handle, verifies FileID, and propagates `FlushFileBuffers` failures.
File versions expose FileID, attributes, length, native link count, last-write and
change times from the same retained native handle. Owners that need only
length and hard link count use one standard information query on that handle.
Credentials and Spill require a single link. Files permits CAS hard links. Callers own mutation admission and durability
receipts. A failed private-file creation may leave its created name.
Private file handles share reads/writes while excluding name deletion/replacement
until their owner drops them. Regular-file DACLs contain no directory inheritance
flags; directory DACLs retain child inheritance.
File replacement uses `FileRenameInformationEx` with replace and POSIX semantics:
delete-sharing readers retain the old object while new opens observe the published
file. Handles that exclude delete sharing still prevent replacement. Directory
publication and non-replacing publication retain their ordinary rename semantics.
Windows directory creation does not mutate existing higher ancestors or reopen
them for write access.
`NamespaceLease` requires the exact private TokenUser policy and pins a writable
directory handle and a private regular child without delete sharing. An owner
with a required existing child can pin that child without creating any file.
Otherwise the lease creates or admits the empty private `.rsi-namespace-pin`. The
directory cannot become empty while the lease is live, so NTFS refuses conversion
to a directory reparse point. Child publication can still obtain directory write
access. The guard is persistent owner state, contains no data, and is never
silently replaced or repaired.
It prevents another opener from changing the directory into a reparse point or
renaming/removing it while path-based native consumers are active. Its flush uses
that same handle. Consumers retain the lease through their last actual I/O.
The lease can lend the same directory to relative file operations without
opening another path or duplicating the handle. Its explicit child-publication
operation admits one source name, destination
name, regular-file or directory kind, and replacement policy. It checks both
entries without following reparses and renames through the retained writable
parent and exact source handle. Callers own mutation authorization and directory
durability; the lease does not enforce a process sandbox.
Default guard pins of the same volume/FileID share one native owner within a process, so
independent connections retain the protection until their last actual I/O ends.
The weak registry prunes expired owners and admits at most 4096 live pinned
directories. Independent processes retain their own pins; consumer locks own
writer serialization.
Directory flushes can use that process-owned pin after revalidating its exact
private policy and retained identity; they do not reopen the pinned directory for
write or silently discard a synchronization failure.
Other platforms have no implementation. Consumers with a separate fallback must
describe its guarantees. This library does not supply a process sandbox
enforcement stamp or decide which sources become model context.

`Directory::entries` enumerates an already retained directory. Unix single-level
`create_directory_no_follow` accepts exactly one nonempty normal name, rejects an
existing target and opens the result without following a symlink. It never creates
parents. Callers own enumeration bounds and must retain their own cancellation,
authorization and absolute-path identity checks.

Use `create_workspace_directory_no_follow` for a user-selected workspace
folder and `create_relative_workspace_file_no_follow` for an ordinary workspace
file. On Windows both inherit workspace permissions and work without the
persistent ACL capability. Private state uses `create_directory_no_follow`.
Unix keeps owner-only directory creation and creates ordinary files with exclusive
no-follow openat and mode `0644` subject to the process umask. Both directory creation operations take one component,
refuse replacement and distinguish failure after creation from refusal.
`Directory::move_workspace_child` provides atomic same-parent or cross-parent
moves with explicit replacement control. One destination lookup enforces
link refusal, no-replace and matching file or directory types immediately
before the native move. A regular-file move returns its
retained source handle for the version receipt. Callers inspect its metadata
after the rename and release it before notifying readers. Directory moves
return no file. All operations stay relative to retained handles without
symlink or reparse traversal. Linux uses a metadata-only file descriptor.
Windows reuses the source handle held for the native move.

Run `cargo test -p rsi-files-native-fs` on the native host. Windows tests use
isolated fixed-NTFS temporary roots and create their own junctions without a
symlink privilege or changes to system policy. Unix tests retain their original
symlink and FIFO fixtures.
