# rsi-sandbox-local

On Windows, absent a selected external wrapper, restricted pipes use native
Low-integrity tokens and ACL grants. These children retain host networking.
Activation creates no workspace grants or
probe processes. Native API failures occur at preparation and keep their API,
Win32 error and path; a failed preparation never yields an unconfined child.
Workspace and temporary grants use RSIversi's domain-separated capability SID
derivation (`rsi-workspace` and `rsi-temp`), and workspace grants remain standing.
An exact grant, ambient-delete deny and Low label skip tree propagation.
Workspace read/merge/write is serialized by a per-path OS file lock under
the `rsi-acl-locks` lock namespace. Exclusively owned private directories
need no persistent lock file. Only a caller-owned directory may receive
the owner's missing label-setting right; other ownership is not changed.

Both restricted modes own a distinct temporary directory outside the workspace,
under the optional absolute `temporary_root` (the OS temporary directory when
omitted). Wrapper staging uses the same parent. Standard product composition
supplies its frozen tmp home. The `rsi-acl-locks` ACL lock namespace continues
to use the shared OS temporary directory, independently of this scratch setting.
Each scratch directory has its own SID. Its TEMP/TMP selection is applied before freezing the execution
environment. The plan retains token and grants through child settlement;
releasing the final plan schedules blocking temp revocation and removal, owned
through completion even when its waiter is gone. Workspace grants are retained
for reuse; temporary grants are revoked. Read-only plans carry no workspace
write SID. Preparation can install a standing workspace grant before a child
is approved or started; only a token containing that capability can use it.
Native opt-in tests establish Windows behavior; ordinary tests
do not edit real workspace ACLs. See the [evidence contract](../core/README.md)
for the existing ambient grants that Windows tokens still admit.

Process-plan filesystem admission and effective cgroup reads run on blocking
workers, with at most four outstanding operations per service generation.
Admission is immediate and returns `SandboxError::Capacity` when full. A worker
owns its permit, generation and staged backend until actual completion, even if
its async waiter cancels or the published service is withdrawn. Filesystem calls
have no claimed hard deadline; cancellation does not free a still-running slot.

External-wrapper selection probes only explicit absolute candidate paths. A process request must also carry native absolute cwd and workspace paths before
filesystem canonicalization. Portable host-path DTOs may describe another
platform; those spellings do not grant this native effect boundary a relative path.
Program admission uses file metadata without canonicalizing the invocation.
Unix targets must be regular executable files. Windows also accepts native
application execution aliases by inspecting the directory entry itself;
ordinary symlinks still resolve to a file. The native launcher resolves the
accepted invocation, and launch failures remain ordinary Process errors. Multicall
executables such as rustup and BusyBox dispatch on argv[0]; replacing that path
with its canonical target would change the requested command.
A bubblewrap candidate must create the same namespace and read-only-root shape
used by restricted plans and propagate a reserved child exit code; an
executable that merely exits successfully is not enforcement evidence.
Landlock runners implement `--rsi-landlock-probe 23` and return exit code 23
only after their own enforcement probe succeeds. All executable behavior probes
in one activation share a cumulative two-second execution budget and do not
consult `PATH`. System probes use an empty environment: loader hooks,
credentials and helper watchdog/notification variables cannot enter the probe.
Candidate staging is separately byte-bounded and does not
consume that behavior budget; copying from a pinned regular-file handle is
blocking filesystem work and is not falsely described as having a hard
wall-clock deadline.

A probe spawn reporting an executable still open for writing is retried within
that same absolute two-second deadline. Concurrent native process creation can
briefly inherit a staging writer until exec closes it. Only this transient spawn
error is retried; an unsuccessful probe exit never establishes enforcement.

On hosts without the native Windows backend, optional factory activation
publishes a service even when no external backend passes;
restricted process calls then fail closed while `danger-full-access` remains an explicit
unconfined holder bypass. A factory constructed with required restricted
support instead fails activation before publishing the service. This
construction policy is deliberately outside serializable Profile configuration,
so a Profile replacement cannot disable a composition-owned readiness
requirement. A required activation distinguishes exhaustion of the shared
behavior-probe budget from ordinary candidate rejection in its failure.

Workspace read scopes use one fresh opaque identity per activated service and
preserve the request's exact native paths. All existing modes support this
workspace-only read capability even when an optional service has no process
backend. Actual file opens and symlink confinement belong to the file provider;
the read scope never claims a process backend or its enforcement stamp.

When an external wrapper is selected, it is frozen for the generation. Restricted requests produce
wrapper argv and a matching stamp; absence fails closed. The durable stamp
identifies the staged wrapper bytes by SHA-256 rather than its temporary path.
The Landlock backend is an external safe runner; the library uses no Unix
pre-exec hooks. Its narrowly scoped Windows module owns documented native FFI.

Each candidate is read once into generation-owned immutable bytes, computing its
enforcement SHA-256 digest from those exact bytes. Candidate behavior probing
writes those bytes into an ephemeral temporary directory under `temporary_root`
(or the OS temporary directory when omitted) and removes that probe directory as
soon as the probe completes, leaving zero staged wrapper files on disk while the
service is idle. The first confined process plan in that generation lazily
materializes the pinned wrapper bytes into a generation-private temporary
directory (executable mode `0o500` on Unix). Workers share the selection.
A failed staging attempt leaves the pinned bytes available for retry. Successful
staging releases them. Later plans reuse the published wrapper without taking
the staging lock. Replacing the configured source pathname during or after
probing cannot change the selected wrapper. Wrapper argv uses native
`OsString` values so valid non-UTF-8 Unix program, cwd, and workspace paths are
preserved rather than rewritten.
Staged wrappers are deliberately non-privileged. A bubblewrap installation
that requires a setuid executable is rejected rather than copying elevated
mode bits into application-owned storage.

Bubblewrap restricted plans create a private tmpfs `/tmp` before rebinding the
canonical workspace read-only or writable according to the requested mode. A
workspace whose live canonical identity is the system temporary root or
filesystem root is invalid for every restricted
backend; root authority is outside a workspace-scoped sandbox contract, and a
Bubblewrap root rebind would additionally hide its private scratch and device
mounts. A canonical descendant
such as `/tmp/work` is rebound after tmpfs creation in either restricted mode.
Root admission follows the canonical workspace's native filesystem root,
including Windows drive roots; it does not resolve a POSIX root on Windows.
After private scratch and before workspace binds, restore the running
executable and a direct program file outside writable roots under `/tmp`
read-only. Restore a directory there only for a canonical installation
root or a verified FUSE or squashfs mount that contains the running
executable. Each restored object must belong to the effective user or
root. Shared ownership alone never exposes sibling directories.
Landlock plans retain host scratch and therefore do not claim Bubblewrap's
private-scratch evidence.

The separate source-reader method accepts only ReadOnly pipes and verified
Bubblewrap. It retains the initial read-only host root without masking `/tmp`,
omits `--share-net`, and records Host scratch plus Isolated network. Source
consumers select a fixed reader; this method is not a change to ordinary Tool
confinement. Unsupported source readers fail closed without a Landlock fallback.

Default tests inject the probe and inspect plans without changing host policy.
On Linux, a composition that selects required restricted support must provide a
working configured backend such as `/usr/bin/bwrap` with usable user namespaces;
activation intentionally fails before publication when that prerequisite is
absent.
On a Linux host with `/usr/bin/bwrap` and user-namespace support, the ignored
`native_bubblewrap_enforces_read_only_and_workspace_write_plans` test may be
run explicitly; it executes generated plans and proves the workspace write
boundary, zero effective capabilities, a minimal `/dev`, host-path write
denial, and a fresh PID-namespace `/proc`. Explicitly selecting this ignored
test requires its native dependencies; missing prerequisites fail the gate.
It does not claim network isolation, Landlock, Windows, or macOS.

PTY protected-root identity checks skip absent optional roots; permission and
other metadata failures remain errors. The pinned workspace is still checked
against every existing protected root.

For additional roots the Bubblewrap plan retains native directory descriptors
until process settlement. A symlink swap cannot retarget a prepared mount.
