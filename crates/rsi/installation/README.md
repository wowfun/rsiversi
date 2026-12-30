# rsi-installation

This lightweight product library owns the fixed native installation layout,
bounded installation records, PATH receipts, recoverable installation updates
and offline removal policy. It does not compose applications, link `rsi-host`
or HTTP servers, or execute the installed program during removal. Applications
parse invocations; the maintenance owner presents the fixed plan and consent;
[`rsi-service-lifecycle`](../service-lifecycle/README.md) owns process
identity, startup/owner leases, endpoint cleanup and graceful stopping, while
[`rsi-host-paths`](../../rsi-host/paths/README.md) supplies `HostPaths`.

## Installation authority

The public executable is `bin/rsi` (`rsi.exe` on Windows). The default
installation prefix aligns across Linux/WSL and Windows to `<home>/.local`,
where `<home>` follows `$HOME` on Linux/WSL and Windows Known Folder
(`FOLDERID_Profile`, matching `dirs::home_dir()`) on Windows. Pre-release builds
do not probe or migrate older prefixes. Native macOS installation scripts remain
deferred until verified on macOS hardware. Private installation
files are `libexec/rsi/rsi-uninstall[.exe]`, the platform's `uninstall.sh` or
`uninstall.ps1`, and `libexec/rsi/install.json`. Record format 1 is at most 64 KiB,
rejects unknown fields, and records an installation id, canonical prefix, fixed
artifact digests, phase and exact PATH additions. A record never supplies an
arbitrary deletion path. A process claiming the recorded installation must
match the core digest at its own fixed executable path. The [Service
Host](../service-host/README.md) resolves this once when publishing ownership.
Missing provenance leaves the Host usable without an installation claim.
Publication stages verified bytes in each destination
directory and never replaces an existing installation. Incomplete installs and
removals retain recoverable intent and the uninstaller whenever possible.

Protocol 1 is explicit between scripts and the native tool. Unsupported versions
fail before mutation. Installation and upgrade probes are bounded and share an environment limited to
OS loader, executable search and temporary-directory variables. They do not
inherit homes, product options, credentials or shell injection variables. Existing
unrecorded installations remain unrecorded; an explicitly confirmed `--force`
removal authorizes only fixed installation files, not inferred PATH ownership.
Force never overrides a maintenance lease, pending transaction, unknown live
process, failed stop or path safety check.

## Maintenance transactions

Host startup coordination precedes installation leases. Directory leases use
canonical path order (`bin` before `libexec/rsi` in the fixed layout). Recorded installations use upgrade journal format 4
for the executable, uninstaller, launcher and record. Participants are fixed
roles under the two installation directories. Each rename is same-volume;
journaling provides recoverable consistency, not a cross-directory atomic rename.
Recovery validates every participant before restoring old bytes. Unrecorded installations use format 3 single-file upgrades. Older journal
formats are refused; they do not bind the current three-root home authority.
Completed-receipt collection uses the same format 3/4 dispatch and requires
absolute config, data and state authorities in both receipt shapes.
Recorded installations reject packages without compatible uninstall artifacts.
Before stopping a running Host or executing any candidate binary bytes,
`rsi core upgrade` compares the running executable's in-process compiled edition
and capability set against the admitted candidate's manifest metadata
(`edition` and `capabilities`, authenticated under the repository signature for
signed installs). Either edition refuses a capability drop before Host stop
or candidate probing. A default build requires `program` and a full build
also requires its platform enhancements. The diagnostic names the missing
capabilities. Use a candidate that includes them or explicitly pass
`--allow-capability-drop`.
The installation library dispatches journal versions through one upgrade API;
all formats share the pending filename and empty-file maintenance lease. Protocol
1 requires the exact supported record/transaction capabilities; a capability bump
needs an explicit migration path, not an implicitly accepted downgrade.

Windows upgrade requires private directories; offline removal uses retained
no-follow directory authority and does not change inherited parent ACLs. Empty
coordination locks and namespace guards remain after removal to avoid splitting
concurrent leases. Actual removal can create those coordination anchors in existing
homes even when their payloads are preserved. They are not an installed product.

Installation renames on Windows retry a sharing violation at most eight times,
waiting 20 ms initially and at most 200 ms per retry (1.1 seconds total). The
same retained directory, source and destination remain selected under the
maintenance lease. Other errors and post-rename synchronization failures return
immediately. Persistent interference preserves the journal and previous bytes
for explicit recovery.

## Removal and data

Ordinary removal deletes only installation files and verified completed upgrade
artifacts. Homes are per user, not per installation: shared packages and runtime
copies remain and are reported with their sizes. Purge requires explicit consent
after displaying the final homes and their shared impact. Noninteractive consent
uses `--yes`. Dry-run creates no directories, locks, guards or PATH changes.

Purge removes saved credentials (including any orphaned legacy `rsi.automation`
entries), sessions, media, deploy-check state (and any legacy `automation` state
residue), databases, WebView
storage, package/trust state, idle Host artifacts/logs and generated history,
spill, workspace-review, native application/addon and system-preset
caches. It preserves launch/settings documents, AGENTS.md, skills, agents,
Profiles, custom presets, addon sources, external references and unknown files.
Valid reset/import receipts authorize removal of data backups; names alone do
not. Receipts needed by retained user-authored backups remain. Unverified
potentially sensitive residues prevent reporting complete purge success.
The receipt owner defines explicit reset-config, import-config and state entry
sets consumed by both archive producers and purge; list ordering has no meaning.
Home overlap checks compare the complete managed path, including entry names,
with Windows case folding on Windows.
Scratch is also a protected home: no managed deletion target may contain it.
Disposable subtrees must not overlap authored configuration subtrees, even when
their home roots alias. Independent shared parents remain valid. Selected home
overrides are resolved before defaults; unused environment defaults cannot reject
an explicit root. Both selected defaults and explicit paths are lexically normalized
before native layout admission, including OS scratch paths with trailing separators.
Default roots must already be absolute.
Reset/import receipt format 2 binds config, data and state authorities and records
the owning home of every entry. Reset-state also archives data/media, preserving
data/credentials and data/packages. Every distinct authority records the intent
before any payload rename; archives remain on each entry's own volume. Recovery
provides consistency across volumes, not a cross-volume atomic transaction.
Completion markers protect interrupted finalization until every authority has
its archived receipt. Successful finalization removes those markers; purge also
recognizes retained markers through the same validated reset receipt contract.

Windows prefixes normalize drive and existing component spelling before admission;
normalization never follows a link or junction. Roots cannot redirect through links. Descendant links are never traversed.
Read-only installation and upgrade source files resolve caller-supplied source and ancestor links before non-blocking regular-file verification, while managed prefixes, homes, installed executable origin checks, and retained stages never follow links.
Neither an entire prefix nor an entire home is a recursive deletion target.
Pending maintenance must be recovered first. Actual execution repeats preflight
under leases, stops the selected eligible Host gracefully, and holds all three home
authorities and package-use exclusion during purge. Package traversal preflight
completes before removing the core executable. Partial failure reports completed
and remaining work and preserves retry capability. Size previews stop
after at most 1,024 entries and report a lower bound; they never gate deletion. Removal
streams entries with bounded depth and per-pass work, so a large tree can make
progress on retry. Depth/type failures identify the exact retained path and manual
remediation. Unknown special files are reported in preview and retained.

## PATH receipts

Only confirmed, exact additions are removable. Windows preserves raw registry
text and its original value type, including REG_EXPAND_SZ. POSIX uses a unique
installation marker block and leaves linked or read-only startup files intact.
The intent precedes the PATH write; completion follows it. PATH failure does not
destroy a usable installation. Modified entries, uncertain receipts and PATH
entries serving other programs remain. `--no-path` skips PATH changes.
Removal reports an ambiguous or edited entry that it leaves intact. Linked or
read-only POSIX startup files are preserved with manual PATH-removal guidance.
Windows raw registry writes notify the shell with WM_SETTINGCHANGE (Environment),
using a bounded wait per recipient. Notification failure retains the applied
receipt and explains how to refresh the session. The installation owner confines
the Win32 notification call to a documented native boundary; tests use an isolated
registry key and injected notifier, never the real user PATH.

Run this package's deterministic unit/integration tests for changes to these
boundaries. Tests use isolated prefixes, homes and process identities.

The running executable identifies the installation directory used by
Workspace admission and Linux runtime mounts. Only a recognized layout
supplies a canonical installation root. A loose executable conveys no
authority to expose its parent or unrelated temporary files.
