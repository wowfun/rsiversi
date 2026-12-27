# rsi-directory-picker

This ordinary Service plugin owns product directory browsing and single-level
creation. The [API contract](../directory-picker-api/README.md) owns its external
bounds. Composition supplies an optional Host home; activation does not inspect
ambient browser or worker paths. Local listing and creation hold a ConfigurationAccess lease because they expose
or modify Host filesystem state beyond registration. SSH requests instead resolve
one current caller ExecutionLease before any target I/O. A reserved immutable
`directory_picker` helper entry accepts only bounded list or single-level create
requests and returns validated replies. The Host checks the request before
launch. The native list and create operations check the decoded input once on
the target, using the same validation as direct local calls.
It uses the target account home and an empty child environment except that home;
no Service home, environment, credentials, Session or Agent state is transferred.
The fixed entry runs with explicit DangerFullAccess because picker authority covers
arbitrary selected directories, including filesystem roots. It accepts no program,
shell text or recursive creation command. This authority is distinct from workspace
registration and from a model Tool approval.

Unix resolves directory aliases to physical paths, then acquires retained
no-follow directory handles. Listings derive ordinary child paths from the
retained parent's physical path and the entry kind captured by enumeration.
Only a Unix symlink needs target resolution and a directory probe. Opening a
selected child acquires its own directory authority. Enumeration and single mkdir use the shared native
Files mechanics. Creating holds the parent handle and verifies its identity against
the returned physical path. Replacement after a successful mkdir reports an
unknown outcome; no rollback can safely delete that name. Entries with names or
resolved targets outside the [picker bounds](../directory-picker-api/README.md)
are skipped with a notice. Windows enumeration already checks the native
component length before it emits the UTF-8 name.
Windows uses [fixed local volumes](../../rsi-files/native-fs/README.md)
and no-reparse directory handles with volume and file identity checks before
and after enumeration or creation. A new folder inherits workspace permissions. Replies normalize drive
roots to uppercase and separators to forward slashes, removing trailing separators
except the drive root. UNC, device paths and
reparse entries are not selectable. This also applies when opening an existing
file with a local application. Windows classifies the final name through a
retained, no-follow parent handle before handing the path to the desktop.
Both platforms retain the same bounds, grant leases, cancellation and
unknown-mutation-outcome rules.

Enumeration retains a sorted window of selectable names. Ordinary children
use the already resolved parent and are materialized as absolute paths only
in the output window. Windows checks the native component independently.
Unix resolves links before selection so a broken link cannot displace a
valid directory. Only retained links need a separate physical target.
Apply the [encoded limit](../directory-picker-api/README.md) to this window.
Skip the counting writer while the string lengths prove the window fits.
If the proof runs out, measure the existing prefix once and count subsequent
rows up to the same encoded cutoff.
When a listing opens the captured
home itself, its home and current path use the same physical resolution.

At most two actual Local filesystem tasks or target helper exchanges run. Each caller waits at most five
seconds; dropping a caller or reaching its deadline stops scheduling new I/O.
Uninterruptible syscalls retain the actual task slot and grant lease until they
return. Retirement closes admission, cancels further I/O and waits for those
actual tasks, including release of their grant leases and capacity permits.
The tracking token is released last, after resource destructors finish. Target processes retain their lane through cancellation and native
settlement; a lost mutation reply is never retried. A read timeout is explicit; creation timeout is outcome unknown.
There is no automatic creation retry. Builds outside Unix and Windows register status and return
Unsupported without requiring a native implementation.

The factory's configuration echoes its captured `home` (including null) exactly.
The standard API fragment records this value so the frozen Service composition
identity changes with its default browse root. Profiles cannot silently substitute
an ambient home behind that identity.

Status reports `allowed: false` only for an authorization denial. Exhausted
configuration capacity and shutdown remain their explicit API errors, so a
temporary admission failure never masquerades as a missing durable grant.

The deadline regression starts real blocking work behind explicit entry/release
barriers, then advances the caller's Tokio clock. It does not depend on an OS
worker starting within a short wall-clock deadline.

Local `open-targets` and `settings-document` discovery, workspace `reveal`, `open-app` and `open-settings` share the
local-operator / managed local-web credential and desktop availability checks.
An inherited SSH launch disables all desktop operations. The Host verifies existing local
targets before launch and invokes verified executables via structured `argv`
with a scrubbed non-credential environment (zero shell interpolation).

The application catalog belongs to one activation. Cold discovery uses a
tracked blocking worker. Lists use the installed entries in menu order.
Search follows platform precedence. Windows probes its known installation
roots before searching PATH. Linux probes PATH before fixed install paths.
Within PATH, earlier directories win even over a preferred filename in a
later directory. Only known names are probed. A repeated search directory
uses its first position. On Linux each distinct path is opened once for
relative metadata lookups, including through symlinks. Handles are released
as the search advances.

Each resolved catalog entry owns its optional icon. The first request shares
the result, including absence, until that entry is replaced. Unknown IDs
leave no cache entries. Linux uses the XDG desktop roots in order and
ignores empty search entries. Icon data stays out of catalog replies.

If a launch reports a missing executable, only that application is looked
up again. The next catalog read reflects its replacement or removal. A
concurrent refresh cannot overwrite a newer resolution. Never retry after
an accepted launch, another process error or an uncertain outcome.

The Settings action checks for the active provider's optional
[Settings file](../../rsi-settings/protocol/README.md) without touching the
document or scanning for installed programs. A local edit request checks the
caller again and uses the current provider. Preparation and native launch
share one tracked work slot. Only the provider's path reaches the native
text opener. Windows and WSL use Explorer's file association, graphical Linux
uses the default desktop opener and macOS requests text editing. Failure
responses disclose neither paths nor provider details.
