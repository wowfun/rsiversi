# rsi-cli

Headless JSONL stdout contains only its machine records. An explicit background
shell job follows the [Session lifecycle](../../crates/rsi-agent/docs/subsystems/turns-and-agent-trees.md)
and can outlive the launching `run` command. An embedded Service can
write the Executor's [checkpoint diagnostics](../../crates/rsi-agent/executor/README.md)
to stderr. The detached Service Host writes its
[listener diagnostics](../../crates/rsi/service-host/README.md) to its owner
log. The CLI supervises diagnostics alongside control signals until
the daemon drops its generation publisher, including on task failure.
Preset cleanup follows the final report and any pending reload cleanup.

Only the isolated `parity-counters` binary has a `+parity-counters` version
suffix and accepts `host parity-counters [--reset]`. It reads the already
running Host through [local management](../../crates/rsi/host-control/README.md).

Host status and restart use [one publication](../../crates/rsi/service-host/README.md)
for lifecycle identity and product compatibility. Restart and core maintenance stop only
the daemon they observed, even if a successor publishes before the stop.
Stop, restart and core updates show a read-only [active-work summary](../../crates/rsi/host-control/README.md)
when a compatible daemon reports running turns or jobs. A failed inspection
leaves the original stop authority intact.
A later start still checks for an active owner. A successful status exchange
establishes liveness. On failure the CLI checks again to distinguish a
stale record from a live, unresponsive daemon. Neither stop mode claims a
process was stopped if its generation was already gone.

Top-level help groups Usage, Applications, Commands, Global options and Examples.
Each public entry has one summary; application owners maintain detailed help.
Nested management help is recognized before home maintenance or path-value
admission, even when a preceding option lacks its value. Arguments after `--`
remain literal. Unknown command paths remain errors with the owning command help. Custom Profile help explains
invocation without loading the Profile. Internal protocol probes stay hidden.
Collect process arguments once. The installation probe and fixed helpers
inspect them by reference before launch options take ownership.
The launcher admits maintenance arguments before dispatch. An invalid
operation, option, Profile or addon identifier, empty addon manifest path,
edit argument or importer invocation cannot start an async runtime, open
the package store or trigger a reset.
Profile edits require a source path and commits take the lowercase SHA-256
digest from preview. Commands check the actual files, installed packages
and reviewed contents at execution.

`agent-preset default get|set|clear` reads or updates the Settings selection
without opening shipped preset files. A saved ID may name a future preset.
`clear` reports the deployment default it reinstated. Managers read their own
Settings snapshots. A stale default change fails without replacing the winning
selection, even after the other writer has released the document lock.
`agent-preset path` returns a usable directory for an installed preset.

Recorded core installations use the
[installation owner's transaction](../../crates/rsi/installation/README.md);
legacy unrecorded executables retain the single-file transaction.
Package downloads stage under the canonical native temporary directory before
the package owner's no-follow admission, including macOS aliases and Windows
verbatim paths.

On Windows, persistent-Host integration tests must execute outside a child Job
that forbids breakaway. Compile with `cargo test --no-run --message-format=json`,
then execute the reported artifacts from an unrestricted native caller. CI uses
the [bounded task helper](../../.github/scripts/README.md) for CLI and catalog
targets because its runner also owns a Job. A failed launch reports the OS
error. Only a Windows access denial suggests checking Job breakaway. Other
permissions can also deny access. The product never substitutes a transient
embedded service.

For artifact acceptance, set `RSI_TEST_PRODUCT_BINARY` to the absolute installed
`rsi` path when running `service_host_cli`, `windows_acp`, `resident_listeners`,
`core_upgrade` or `addon_cli`. These fixtures retain their isolated homes and deterministic
providers while exercising those exact product bytes. Without the opt-in they
use Cargo's binary; paired-Web cases still require their own complete publication.
Setup fixtures select their Service explicitly; missing-route cases must name an
unavailable model in that Service rather than depend on a different launcher default.

The native RSI launcher owns command parsing, process control and Tokio setup. It
uses the explicit application catalog for native clients and daemon startup.
Parse the command before starting Tokio. Help, version, argument errors,
configuration and import run synchronously. Async commands start a runtime
with at most two worker threads by default, or one when only
one CPU is available or CPU availability cannot be determined. Set
`TOKIO_WORKER_THREADS` before launching the process to override this default;
Tokio owns parsing and validation of that value. Optimized builds reserve
512 KiB per thread. Debug builds use Tokio’s default stack to accommodate
unoptimized futures on the HTTP and WebSocket paths. The blocking pool remains
independent. Linux limits glibc arena fan-out before creating worker
threads. Once a Host or application publishes its service, the next
retiring runtime worker releases cold startup memory. Short-lived commands
cancel any pending release before runtime shutdown. The worker releases
idle SQLite caches before [reclaiming startup pages](../../crates/rsi/service-host/README.md).
Idle listeners run no background sampler.
Restart an existing resident Host to apply a different worker count.
Resident launch follows the [executable and generation lease contract](../../crates/rsi/core/docs/launch.md).
Windows batch commands dispatch through the invoking CLI executable. Each
managed CLI process holds its generation lease while dispatching the command.
`cargo run --locked -p rsi-cli -- --help` does not activate a backend.
The native executable always includes the linked application catalog. Web and
Desktop are installed independently with `rsi plugin install`; application
selection uses `rsi web`, `rsi desktop` or `rsi run NAME`.
The launcher resolves the OS browser and collects the allowed desktop
environment only during an automatic [local Web handoff](../serve/README.md#local-web-launch).
Other applications and `web --no-open` skip browser discovery.

For a manual native build, run from the repository root:

```bash
cargo build --locked -p rsi-cli
target/debug/rsi --help
```

The native executable includes all of its linked backends. Application Profile
selection changes runtime composition, not the executable's Cargo dependency
graph. The [development guide](../../docs/development.md) starts the standard
debug product with caller-selected state; [source installation](../../docs/user/source-install.md) owns
minimal installation and independent optional package builds.

Product Web integration tests are opt-in: build a complete paired publication,
then run `RSI_PAIRED_BUNDLE="$(cargo run --quiet --locked -p rsi-app-tools -- fixture-path web)" cargo test --locked -p
rsi-cli --features paired-web-tests --test service_host_cli web::`. The directory
must contain its paired `rsi`, `assets/` and receipt. Missing inputs fail explicitly;
these tests never fall back to an ordinary Cargo executable and arbitrary assets.

Headless task tests compare the local provider's echo with the exact submitted
text. This covers arguments after `--`, resumed input and standard input.
Terminal tests switch sessions through the named action after the source
turn settles. They wait for the new composer to replace the transcript
before interacting with the next session. A dialog heading can arrive in
an earlier PTY read than its focused input, so check the completed focus
transfer before inspecting geometry.
Headless process tests synchronize the phase they exercise before sending a
signal. PTY, headless and core upgrade fixtures use their private
[personal home](../../crates/rsi/core/docs/launch.md) along with their product
homes, including when the parent has its own override.
CLI tests stop any Host they start before removing its isolated home.
Cleanup of a detached test daemon uses its recorded lifecycle identity directly
so an unavailable test executable cannot strand it. Explicit CLI stop cases
continue to exercise the launcher.
Windows ACP integration exercises the built native binary with isolated
XDG paths and a loopback model fixture, including model/effort selection, cold
resume and stdio EOF. Linux MCP fixtures remain Linux-only. Tests of unavailable
capabilities continue to assert refusal before effects.
The scripted provider in `service_host_cli` handles conversation requests.
Its private Settings disable auxiliary title requests. Changing approval,
preset or model selection keeps that choice so the provider's first
scripted response belongs to the requested conversation.
Provider entry establishes execution readiness. The cancellation-output
test also waits for the complete JSONL Turn record. These bounded waits retain
captured output on failure and reap the child. Reporting a missing terminal
frame leaves the PTY reader free to capture the remaining output. The
[terminal contract](../terminal/README.md) owns interruption and output deadlines.
The login PTY fixture retries a malformed credential file with read-only
permissions, waits for the distinct permissions diagnostic, then repairs the
file. Each retry must return before the next key is sent.
Workspace-review PTY acceptance observes Pending in the latest comparison
while the provider is held, checks that saved turns are still empty,
then waits for the interval's completed-state field before opening files.
Explanatory prose can mention completion while capture remains pending.
A menu choice establishes action admission. PTY fixtures wait for the requested
readback before issuing its next control. The request menu must display
its sections before accepting a section selection. A failed turn must
finish rendering before its final reasoning marker is clicked.
A conversation-scoped history query can return the first indexed match in
one step. Check its source coverage independently of the match.
Closing a menu does not establish that an asynchronous reference or
workspace read has finished. A frozen reference is
ready when the detail panel reports the capture metadata. Its text may already
be on screen in the transcript or search results.
Composer resize tests wait for the new marker and caret four rows from the
bottom together with both physical footer rows in one parsed screen. PTY reads
may split the input from the footer. The effort picker checks its single caret,
conversation context and back action against that same screen.
Native presentation fixtures build beneath the selected `CARGO_TARGET_DIR` (or
the workspace target directory), reuse dependency artifacts across feature
revisions, and retain a private copy of each built library before rebuilding.

Debug and release use the same launch parser, final home selection and resident
Host path. With `--watch` the launcher holds configuration and source leases.
It waits for a usable generation of each requested package, then reads
publications directly from those connections. Partially read updates stay
with the connection across application restarts. Replacing the recipes
closes the old connections before requesting new leases. Ordinary launches
open no build streams. Vite and Desktop startup use bounded private pipes
owned by ordinary Application plugins.
There is no debug-only launch grammar or source-tree UI selector.
The [launch maintenance contract](../../crates/rsi/core/docs/launch.md) owns
global config/state resets, explicit import and recoverable core replacement.
Application help is resolved before home initialization or maintenance.
Host Profile preview includes the product's resident listener factories. Its
launch key includes the exact coding-helper executable path; previewing the
running executable reproduces the daemon's key.
The product launcher returns the owner it negotiated under startup coordination
to the [attaching client](../../crates/rsi/core/README.md). For ordinary Linux
launches a private socket on the detached child's standard input supplies EOF
from launch. The child closes its write direction after publishing the owner.
That event or child exit wakes the parent to check the process identity and
negotiate the endpoint. Windows and core replacement use bounded discovery.
Replacement retains the activation lease on stdin and checks the frozen
Lifecycle interface without interpreting the new product's metadata.

`rsi agent-store verify` audits an existing, cleanly closed Store without creating it.
`rsi agent-store compact` obtains the exclusive Store writer lease, refuses pending
Session/CAS retirements, and performs SQLite VACUUM. Stop the Host first. It changes
the database file layout, preserves logical records, and reports database bytes
before and after; it does not collect CAS. Both commands accept an absolute `--root`
and `--output text|json`. JSON uses version 1, a command-specific `type`, `status`
and `root`; compact additionally reports `before_bytes` and `after_bytes`.

The `core_upgrade` integration target also requires a prebuilt `rsi-uninstall`
(next to the test product binary or selected with `RSI_TEST_UNINSTALLER`). Windows
Host tests run their compiled test executable outside the Cargo Job.
Interrupted-upgrade fixtures construct a reachable transaction phase under the
installation owner's coordinator contract: retain prior Host activity, verify
its exit before promotion, then release setup leases before invoking CLI recovery.

Core upgrade and recovery emit one JSON receipt on stdout; Host progress goes to
stderr. `host stop` reports stale metadata without claiming it stopped a dead PID,
and graceful failure also names its explicit `--force` escape hatch.

The single-executable upgrade fixture declares the integration target's
compiled edition and capabilities, including on invalid replacement bytes,
so the CLI reaches executable validation. The managed upgrade fixture uses
Node to assemble a complete devtools package from the selected artifacts.

`rsi plugin install --importer PACKAGE/EXPORT --program ABSOLUTE_EXE SPEC...`
executes an installed importer in a short-lived generic Host containing only
Process, unconfined Sandbox and the process extension connection. The selected
exact package closure stays leased through process shutdown and package admission.
The importer receives a fresh staging/home/cache directory, the explicit source
working directory and specifications. No Session, credentials, settings or
reverse-call capabilities are supplied. Essential platform environment variables
are explicit; user package-manager configuration is not inherited. Imported code
has native-equivalent trust and network access; this is not an OS sandbox.
The import call has a ten-minute deadline and Ctrl-C cancellation. Process drain
precedes normal no-follow PackageStore admission with local provenance; failed or
cancelled import leaves the previous resolution selected. Staging is removed only
after the process is confirmed stopped. The importer owns ecosystem parsing and
dependency policy; the CLI contains no language-specific package behavior.
