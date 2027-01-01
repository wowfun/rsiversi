# rsi-shell-native

Where the Host supplies `rsi.shell`, each command reads its live defaults
once at preparation. `timeout_ms` defaults to 120,000 and supplies the
foreground wait when the caller omits `foreground_wait_ms`. The existing range is 1 to 570,000 ms.
`output_bytes` sets the retained tail per stream for both foreground and
background commands. Its default is 64,000 bytes. The range is 1 to 262,144
bytes so the escaped output of both streams and the status fields fit the
Tool result. Each nonempty stream uses best-effort full-output capture
when its tail overflows, when [Job Tools](../../rsi-jobs/core/README.md)
would shorten it, or when [Tool text](../../rsi-tools/protocol/README.md)
cannot represent the bytes unchanged. Clean text that fits inline needs no
separate cache file or retrieval notice.
Changes leave running commands alone. An independent shell without this
namespace keeps the same built-in defaults.

This ordinary provider composes Bash or PowerShell on native Linux and Windows.
`ShellKind` selects the real command syntax and identity: `bash` with producer
`rsi.coding.bash`, or `pwsh` with producer `rsi.coding.pwsh`. Neither kind invokes
an intermediate shell or a WSL launcher.

`ShellJobProducerFactory` and `ShellToolFactory` have separate leases. The
producer can be published before a Tool catalog stage, and retiring a catalog
does not retire already-owned Jobs. Both kinds share preparation, approval,
foreground/background dispatch, timeout, cancellation, capture and settlement.
The dialect owns command arguments, encoding and model instructions.
The shell borrows the admitted command and description. Only native argv and
the Job fields that outlive the call need owned strings. A schema mismatch
returns an `invalid_arguments` result without echoing arbitrary input or
launching a process.

The factory owns the invocation path and environment. Construction applies
the [Process bounds](../../rsi-process/core/README.md) to the path and
the resulting child environment. Plugin preparation declares dependencies
without allocating per-attempt state or charging the frozen inputs again.
No factory discovers executables or captures ambient environment at activation.
Sandbox admits the actual executable at preparation, preserving multicall
argv[0] and Windows application execution aliases. The environment is scrubbed
and its noninteractive defaults frozen once. RSI names, loader and shell hooks,
secret-shaped names and credential-bearing proxy URLs are removed. Non-UTF-8
names and proxy values are dropped; ordinary values remain byte-exact. Windows
drive-directory entries such as `=D:` are excluded, and Windows case-insensitive
aliases inherited from POSIX-style shells (such as `PATH` and `Path` under
MSYS2/Git Bash) are coalesced first-wins using the Windows process API's ordinal
name identity before sorting. Source builds and local frontend launchers
check their frozen entries in place using this same policy. A forbidden entry
rejects the recipe without constructing another environment.

Bash receives `--noprofile --norc -c <command>`. PowerShell receives
`-NoLogo -NoProfile -NonInteractive -Command <command>` with an explicit UTF-8 output
preamble. The exact Sandbox plan is used for every process. A Local lease seals
that explicit invocation and environment before approval; a target lease resolves
the selected shell's selector on the target. The single-use plan moves into
the producer through the [Jobs request](../../rsi-jobs/core/README.md).
Execution never substitutes its program or environment after approval.

The approval card discloses the optional one-line `description`, the resolved
`foreground_wait_ms` and the independent `hard_execution_limit_ms`. A null
hard limit allows a Session command to run until exit or cancellation.
`run_in_background` starts a command without a foreground wait.
Direct model calls and admitted Program subcalls start in the authenticated
Session scope. Fast commands return only their normal Tool result. At the
wait deadline a still-running command moves to the background roster with
the same Job ID, captured output and single process owner. Stopping a Turn
cancels an attached command.
Only the Session owner or the hard limit can stop a promoted command after that.
Explicit background and promoted commands outlive a returning program.
Embedded callers without a Session owner keep their own Jobs scope or run
unscoped.
Display labels bound and sanitize the command. The process receives it intact.
Windows owns descendants through a Job Object and force-terminates them rather
than using Unix signals.

Foreground model text includes status, exit code and signal, marks truncated
prefixes and replaces terminal control characters with U+FFFD. Structured stream
bytes and offsets remain authoritative. Nonzero exit is a normal command outcome
the model can correct. Both tools are Local-program Callable.
Default tests exercise sealed Tool Runtime behavior. Native restricted-token
acceptance is opt-in.
