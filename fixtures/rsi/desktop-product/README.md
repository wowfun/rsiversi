# RSI desktop product fixture

The optional `--idle-memory` scenario samples the mounted, empty native workbench
with its workspace selected. It records the application and its descendant
WebView processes together with the separate resident Host. The fixture records
five Linux PSS or Windows private working set observations at 500 ms intervals.
The optional `--active-memory` scenario uses an isolated workspace, one settled
turn and a second reply held open by the fixture provider. The native window
opens the text preview, verifies its contents and samples while the reply is
still visible as streaming. It then releases the provider and observes settlement.
The provider must observe the two corpus prompts in order exactly once.
Ancillary requests such as generated titles do not count as conversation turns.

The Python fixtures require Python 3.11 or newer.
Use `PYTHONUTF8=1` for the helper suite. Its no-follow check needs permission
to create file symbolic links. Tests use platform-native paths and start
the simulated Host and driver with the running Python interpreter. They
need neither a live model nor a native WebView installation.
`python3 -m unittest discover -s fixtures/rsi/desktop-product -p 'test_*.py'`
checks readiness-before-input, no replay after ambiguous native input, and cleanup.
With the Web fixture's Playwright packages and engines installed,
`node --test fixtures/rsi/desktop-product/readiness.test.mjs` checks real DOM focus
and loaded assets across live read-polling gaps in Chromium and Firefox. These are
fixture readiness checks; actual native transport evidence comes from WebKit below.
External ACP scenarios also require `npm ci --ignore-scripts --prefix fixtures/rsi/acp`
from the checkout root before starting the native application.

`verify.py --binary /absolute/rsi-desktop --driver /absolute/WebKitWebDriver
--assets /absolute/bundle --report /absolute/new-directory` exercises the real
Linux Tauri window under `dbus-run-session -- xvfb-run -a`. It creates isolated
product homes with a deterministic provider and default model. WebDriver
registers the workspace, starts the conversation, enters the prompt and
submits it through the rendered controls. The top-frame Desktop bridge owns
the native Hello and close handshake.
Deterministic providers route on the first User message after the last completed
Assistant reply. Appended runtime contexts remain visible; Tool continuations
belong to the same round until an ordinary Assistant reply completes it.
Use a short report path on a native Unix filesystem: the Service Host socket is
under its isolated state home and must fit the platform's Unix socket path limit.
CI keeps every evidence root, including each mode in a loop, short enough for
that derived socket path and uploads those roots after failures.
Registered settings stay inside the Settings dialog and close with that dialog.
Button selection requires an enabled, visible control with an unobstructed center
hit, including when a closed menu retains a same-label descendant's layout box.
Queue actions scope repeated labels to the original slot and wait for its
replacement message identity before reading the edited content again.
Clicks relocate only after WebDriver explicitly reports a stale element
before dispatch; ambiguous click failures are never replayed.
Workflow resource controls must be visible and enabled before dispatch. A
completed run and a rendered result button can still coexist with a pending
detail read, which temporarily disables the control.
Input readiness includes enabled ancestors, visibility, an unobstructed hit point
and actual focus before any native keystroke. A readiness timeout dispatches none.
If WebDriver rejects a handle as stale while resolving focus, reading the
pre-input state or resolving a Send Keys target, readiness reacquires the current
input before dispatch. The WebDriver stale-element category establishes that
target resolution failed before key dispatch; other input errors never replay.
Directory selection waits for a completed listing or the known-path form; the
initial empty, non-busy render does not establish browsing readiness.
The ordinary conversation run also records the composer's native focus state,
trusted input receipt and computed outline before sending, with a focused
screenshot. Only trusted input events recorded after that fill began can satisfy
its receipt; an earlier input with the same length cannot. Its forced-colors media
state is reported without changing system settings. The composer has no inner
outline; the outer composer carries a visible 2px keyboard outline in ordinary
and forced colors modes.
WebKit may retain a computed outline width while its style is `none`; the ordinary
focus check uses the rendered outline style.
Replacing input uses native select-all/backspace keystrokes and waits for the
empty value before typing. Nonempty composer replacement also requires a trusted
deletion input event: WebKit's WebDriver `clear` changes the DOM without updating
the draft editor through its input listener.
Value reads resolve the current input after each native gesture, and typing
acquires focus again after deletion. A rendered replacement must not leave the
fixture polling an obsolete WebDriver handle; neither gesture is replayed.
Model selection waits for the completed setup action and the exact deployment's
enabled option; the earlier provider receipt alone does not finish its readback.
After scenarios close a dialog, the final composer geometry check waits for the
closed document view; native click delivery alone does not settle a Rust command.
Appearance checks use General settings and wait for the current read ticket and
enabled fields before editing. Saving waits for its replacement ticket; React may
retain the same field nodes across reads.
Viewport alignment waits for the requested inner width and the shared paint
barrier before issuing a native click. Settings closure is observed before
composer geometry is read; a missing command palette fails without replay.
Profile reopening waits for the requested root catalog before selecting a Profile;
the old leaf catalog can remain visible while the asynchronous read changes layout.
The transport probe observes the actual shared Worker with a WebDriver-installed
postMessage observer. Requests use a disjoint negative-ID namespace; replies and
frame acknowledgements are real. Deliberately withholding an ACK verifies Worker
failure, separately from the native close watchdog. Removed custom HTTP routes
are not used as transport; negative probes require their authentication rejection.
The fixture streams each executable once for its receipt check and artifact
report. The report identifies the resident core, the launched Desktop and the
selected Web metadata. Chooser failures are recorded in the export phase.
PTY side-effect checks wait for the exact bounded file bytes; file creation can
precede the shell's append. Extra or duplicated bytes never satisfy readiness.
Terminal reattachment checks a fresh visible marker written after geometry settles,
then verifies the [PTY viewport snapshot](../../../crates/rsi-pty/core/README.md)
after reopening.
Each
rejection checks its exact source-defined category and message.
The native window also reads and refreshes Plugins status, reads the separate
Exa credential status, and opens the typed retrieval Settings controls without
submitting a model request. Screenshots, capabilities, request summaries and
native cleanup logs are evidence.
Teardown attempts every owned process, stream and temporary-directory cleanup
even if another cleanup fails. Cleanup diagnostics attach to an active primary
failure; without one, cleanup failures make the run fail after all phases finish.
The WebKit runtime uses a private directory under the system temporary root.
If the driver exits before readiness, startup reports its exit immediately
and cleans up the companion Host.
Failures record their startup/product phase and child exit codes, and print at
most 64 KiB from the daemon and WebDriver logs after replacing the exact live key.
The final sweep redacts decoded JSON strings and literal or JSON-escaped key
occurrences in text, log and HTML evidence. It rejects symlinks without reading
or modifying their targets; it does not scrub images or arbitrary encodings. A detected key fails an
otherwise successful run; during failure it adds a note to the original exception.
CI independently runs
conversation, missing-ACK and document-close-deadline scenarios after the shared build.
The Tool-using task scenario additionally requires the native sandbox preflight;
missing-ACK and document-close-deadline do not depend on that preflight. CI attempts artifact upload even on failure. A scenario
that never starts cannot produce product evidence.
When a fixture distribution receipt is present, the fixture verifies both
executable hashes and its frozen input manifest. `--foreign-bundle` launches a
second independently built Desktop/Web bundle against the same resident core
and requires successful interface admission and an unchanged Host identity.
A different build family alone is compatible; internal Web bundle checks and
required wire descriptors retain their independent rejection coverage.
The `rsi` used by the fixture lives beside its Desktop executable.
By default the fixture does not access real user settings or credentials.
An explicit `--live-env-file /authorized/file --live-model model-id` enables
DeepSeek instead: it reads only that key into the isolated child environment,
checks actual tool-created file bytes and redacts evidence if the key appears.
Live mode requires explicit `DEEPSEEK_CONTEXT_WINDOW_TOKENS`,
`DEEPSEEK_DEFAULT_OUTPUT_RESERVE_TOKENS` and `DEEPSEEK_MAX_OUTPUT_RESERVE_TOKENS`.
The fixture writes those limits to the isolated DeepSeek deployment before
launch. It selects Chat Completions, submits through the native window, and
requires the assistant's completion marker, exact file bytes, and zero calls
to the deterministic provider. The maximum reserve must accommodate the default reserve.
The bounded credential file rejects empty or whitespace-only keys after unquoting.
`--window-close` exercises the platform window close request and retained drain.
`--restart` reopens the same private state and checks the submitted message.
Both native drivers check the restored assistant marker in live mode. Before
closing the first window they bind sidebar search to Ctrl+Alt+Y. After
reopening they use that shortcut and verify focus and pointer hits on the
search field. Both launches must have the same exact document Origin.

The WebView2 driver probes the loaded preview and plugin documents from
inside their sandboxed frames. It requires opaque origins, blocked parent
access and no application bridge. The top document separately requires an
explicit native refusal of hello without the document capability. A child
low-level Tauri call can remain unanswered when the frame cannot receive
IPC callbacks. Report that outcome separately from a rejection and fail on
any accepted call. Failure to load or run a child probe does not establish
refusal.

The WebView2 driver receives one per-window configuration on standard
input and returns its result to the parent for the scenario report. The
driver does not persist a second copy of either message. Both platforms
use the same workspace plugin probe for `--sandbox-slice`. It records
the outcome of each low-level operation separately. Both verify the
contents and isolation of the actual preview document before revoking
the changed plugin.

`--action-cards` adds a page proposal to the reply. The user creates it in
the native WebView. With `--restart`, reopening must offer the saved page
without recreating it, and undo must restore the proposal. Both drivers can
exercise this path with the isolated provider or in explicit live mode.
Every scenario starts an isolated resident Host and verifies that closing and
reopening Desktop preserves its PID and Host epoch. Compatibility follows required wire
interfaces; a different compiler/build family alone is not a rejection reason.
`--save-failure` injects an IndexedDB write failure, verifies input survives a
cancelled window close beyond its original deadline, then explicitly recovers.
`--ack-timeout` withholds a real Worker frame ACK, requires the Worker failure,
then closes the failed document through the native window manager (the connected
workbench controls are no longer visible). It verifies successful cleanup after
the failed document acknowledges the native close request.
`--close-timeout` blocks delivery of the native close event through WebDriver
in a fully admitted paired document, then closes twice. It requires one bounded
deadline, unsuccessful document-drain status and completed Runtime cleanup.
This scenario starts after document admission; it does not cover a close request
before the document installs its listener. That startup interval currently lacks
a dedicated product fixture.
`--refresh-during-click` forces a draft input refresh during native mouse down
on Send. It checks preserved glyph/label child identity, exactly one real click and the
resulting submission; this gates the WebKit draft-save/click interleaving.

`--tasks` additionally drives recorded inline patch evidence, Goal pause/resume/
cancel and a real background Bash job through the native window. Explicit
provider gates expose the claimed round and original Jobs scope for observation.
Resume waits for both the disarmed driver and the settled Paused projection,
whose creation control is visible only after settlement. Known Goal rejection
ends every Goal-state wait immediately. The fixture retains bounded control
inputs (ticket, request ID and displayed revision), matching native replies and
observed Goal feedback on both success and failure.
An unreported completed job must fail finalization after its readonly panel was
used. These deterministic screenshots and native clicks remain separate from
the opt-in live smoke; `--tasks` cannot be combined with live mode.
The inline screenshot scrolls the recorded diff into view and records its full
containment and center hit, so DOM text alone cannot stand in for visible evidence.

`performance.py --browser /absolute/MiniBrowser --driver DRIVER --documents DOCUMENTS --report REPORT` compares ten runs of 16/64/128-block scenes, including a near-1-MiB text scene, with actual WebDriver
input. Prepare the isolated document copies using the Web product fixture.
This isolated WebKitGTK benchmark loads instrumented documents through MiniBrowser.
It measures document rendering and persistence, excluding product startup, pairing,
Rust transport and Service Host costs. PSS includes MiniBrowser and its descendant
WebKit web/network processes;
all three settling samples are retained. `--smoke` checks harness admission only.
Input-to-paint uses two animation frames, not a claim about physical display scanout.

`--terminals` uses WebDriver keyboard input on the WebView's VT100 screen
and the command form. It checks exact file bytes, renames a running shell,
switches Session, reattaches read-only and verifies the original screen
before taking control. A second write uses state from that same shell.
After `exit 7`, the terminal must show the status and disable input.
The scenario must emit `terminal.json` and close the terminal. This checks
WebKitGTK and the local PTY. Input backpressure and receipt replay have
separate [PTY tests](../../../crates/rsi-pty/core/README.md).

`--external` additionally exercises the independent ACP SDK 1.4.0 Agent through
actual WebKitGTK controls and the native bridge before configuring a Native model.
It validates four-option permissions without a local always-grant, literal remote
text, cancellation, 1,200-record replay, bounded display and process reaping.
After delegation it reopens the original native Session by exact displayed identity
and waits for that attachment, so later draft/restart checks use the same Session.
Install `fixtures/rsi/acp` dependencies first; this scenario requires Node.


`--profiles --profile-probe /absolute/profile-leaf-probe` exercises the managed
Desktop Device principal, single-leaf preparation, reviewed source publication,
and current-source refresh through the shared Worker. It verifies the last change
result within the live document and rereads the disabled leaf after reopening
Settings, without treating that observation as a recovered completion receipt. It requires denied
source changes and no Local grant editor before the fixture's Local API probe
grants that exact Device, leaf and operation. Build the probe from the same source
checkout with `cargo build --locked -p rsi-cli --example profile-leaf-probe`, then
pass `target/debug/examples/profile-leaf-probe` as an absolute path.
Its editable user Profile is separate from the running service source.
`--attention` exercises exact native question and approval navigation, settlement,
and removal from Needs attention with a deterministic provider.

`--typed-results` executes the real `host_profile` catalog Tool and opens its
recorded `rsi.profile-leaves` version 2 result through the native bridge. Portable
addon execution and the independently linked addon are covered by their own
fixtures; this scenario establishes the desktop recorded-contract presentation.

`--history` starts with a saved conversation and an unsent draft in a second
session. It checks keyboard dismissal and draft retention, then submits a
message search, opens the matching conversation, verifies its text and returns
to the draft. It uses a Chinese message fragment with the fixture provider.
Listing title matches alone does not count. Per-source coverage and indexing
are separate [History API](../../../crates/rsi/history-api/README.md) checks.

`--workspace-review` applies a native patch in a dirty Git workspace, opens the
Review pane in WebKitGTK and verifies the selected file and its removed and added
lines. It records `workspace-review.json` and a screenshot and requires system Git.

`--language /absolute/rust-analyzer` additionally queries and opens a definition
through Service extensions and the native bridge, then reads hover. The fixed
server and project are owned by the [language fixture](../lsp/README.md).
It also pages a retained reference result after replacing the private source with
an oversized file, verifies that explicit Repeat query rejects that current file,
then restores the original and verifies Repeat query recovers.

The `--file-previews` scenario opens code, Markdown, SVG and HTML in the
workspace Files inspector through WebDriver. It checks the main document bridge,
a watched code refresh, wrap, rendered Markdown and exact source, SVG decode and
zoom, static HTML, source and disposal. The opaque child must lack native
access and fail to reach the parent's bridge. The fixture records browser
violations for nested frames, objects, embeds and network access. The
`preview-policy.json` receipt keeps the local preview response policy with
the ephemeral ancestor replaced by a placeholder. It omits response bodies.

The separate opt-in `csp_engine.py --policy PATH --assets DIRECTORY --report PATH`
probe runs under Xvfb with system Python, PyGObject and WebKit2 4.1 GI.
It serves the same local viewer and recorded policy on loopback, rebinding the
ancestor to the test origin. It exercises a same-origin parent, a foreign parent
and a foreign parent with the ancestor restriction removed. It uses the actual
paint signal to distinguish a running viewer from a refused frame. These cases
measure engine enforcement independently of Tauri.

Native close scenarios send WM_DELETE_WINDOW on their isolated Xvfb display using
libX11, rather than granting the document a test-only Tauri capability. The normal
`--window-close` scenario also proves the Tauri close command is denied, then
observes Application cleanup after the native event.
Before native close or keyboard input, the fixture verifies that DISPLAY belongs
to a same-user Xvfb spawned by an ancestor of this fixture process. Bare invocations
on an existing desktop display fail before sending events. Save-dialog input also
checks X input focus after raising the selected visible chooser and before keys.

`--export` opens Markdown export from the conversation menu, dismisses the
first native Save dialog, saves through the second and checks the submitted
text in the resulting file. The Linux driver uses libXtst on its private
Xvfb display. The Windows driver targets only the launched Desktop process's
named dialog, verifies the destination in its file name control before
confirming and writes into the new fixture report directory.

On Windows `--sandbox-slice` exercises workspace plugin isolation and native
folder selection. Only `--clipboard` additionally replaces the Windows
clipboard with a test bitmap and verifies the returned PNG. Use this option
in an isolated Windows session.

`--plan-review` adds an actual native WebKit closed-plan review using a
deterministic provider. It checks literal plan text, three choices, native
feedback input and that the next model request observes the committed mode exit.
After committing the plan-mode command, it waits for the Main message composer
to clear before typing the next prompt; the hidden device-receipt field cannot
establish composer readiness.
The screenshots and requests are native Desktop evidence, separate from live
model or browser-only checks.

The Linux desktop CI mode loop includes `--plan-review`, collecting its native
WebKitGTK acceptance evidence alongside the other isolated modes.

`--presentation` changes the Profile theme and conversation font size through
Settings in WebKitGTK. It checks the rendered transcript size, resolved color
scheme, composer text contrast and keyboard focus after dismissal. It measures
placeholder contrast in the captured text area using GdkPixbuf (Python GI)
after two animation frames. WebKit can report the input's own color for
`::placeholder`.
`--system-theme light|dark` starts the isolated GTK application
with the corresponding Adwaita palette; the presentation check then requires
WebKit's system color-scheme query to match that native input. It changes no user
settings and does not claim native Windows or macOS behavior.

`--queue` uses a held deterministic response to exercise replacement and pending-only
withdrawal through the shared Worker. Inputs freeze their explicit access policy,
so the fixture requires the steering conversion to be unavailable. It checks a
prepared user block only after the surviving input enters a Turn, replacement
content read back through the queue editor, stable slot identity, retained composer text and a surviving
queued Turn after Stop. This mode is separate from live-provider scenarios.

`--ui-alignment` copies a code block and pastes its text into the composer on
a private Xvfb display, opens a child of the isolated workspace in the
directory picker, and exercises seven viewport widths with all three theme
choices through Settings. The viewport, composer bounds and send hit target
are checked in each capture. The Xvfb screen must be at least 1920 pixels
wide. CI provides 2560×1440. Captures support manual comparison.

`--reload` performs an
actual WebDriver document refresh after the owning DraftStore confirms the exact
text for the captured Session. A passive edit observer retains the actual writer,
including its authenticated Device namespace; Host metadata does not select it.
It waits for the reselected Session's identity after native click delivery, then verifies
its saved draft survives observer replacement. Like restart, it does not assume
the new Pane retains its previous in-memory selection. Document-local transport
and trusted-input probes are reattached before later native gestures. This is distinct from
application restart and a synthetic view refresh.

`--dock --terminals` also exercises the inspector split, separator keyboard
controls, floating header drag, docking and fullscreen on the same terminal.
XTest supplies native pointer input on the ancestry-verified private Xvfb
display. WebDriver checks trusted events, measured bounds, the fitted row
count, terminal node and tab identity, and retained input authority.
The fixture writes `dock.json` and screenshots separately from Chromium
comparisons. A missing control or failed gesture fails this scenario.
In light and dark themes, `workbench-geometry.json` records the Settings
and terminal panes at 1440×900, 1024×768, 767×900 and 390×844. The native
window must reach each requested width, keep Settings and terminal actions
inside the viewport, fit whole VT100 rows with less than one row unused
and retain the same live shell. The rename and close buttons keep a
40 px touch target at drawer widths. Below 768 pixels the inspector fills
the viewport, shows all four built-in tabs and omits the desktop-only
layout toggles. Split is available from 560 pixels of panel content.
Switching to a drawer width closes the inspector and requires reopening
it through the conversation menu.

`--workflows` requires explicit `RSI_TEST_NODE=/absolute/node`. It enables the
shipped Runtime leaf in the private Host, selects the built-in Workflow preset
and verifies an actual Node result plus frozen script through native WebKit input.
Its provider remains deterministic and keyless.
`python3 fixtures/rsi/desktop-product/test_workflow.py` checks the isolated Host
profile edit, including whitespace around an empty steps array, without WebKit.

`--automation-fixture ABSOLUTE_PRIVATE_SEED` enables the standing-rule
owner in the isolated daemon and reads the actual Automation API through the
paired native bootstrap and Worker. The seed is prepared with the opt-in core
`automation::prepare_visual_fixture` test and a canonical checker PNG. The
managed Desktop Device initially sees no attempts. Build the fixture's Local
grant helper with `cargo build --locked -p rsi-cli --example desktop-automation-grant`
and pass its absolute path as `--automation-grant-probe`. The scenario reads the
Device identity from the Profile UI, then the helper uses the isolated Host's
public UDS Automation API to grant that Device view/cancel/resume for the exact
`visual` source and rule. It preserves the policy revision check and does not
edit live policy storage.
The scenario verifies the fixed failed predicate, screenshot and manual new-attempt
identity. It uses anonymous nonexistent fixture destinations for the new check;
its policy-blocked result is separate from the original assertion failure.
The JSON report derives verdicts and mutation identity from observed native
frames, screenshot dimensions from the decoded image, and transport evidence
from actual native route responses. It also rereads the original Attempt.

The ignored CLI PTY test
`tui::automation::model_free_home_reads_automation_and_current_readiness` uses
`RSI_TEST_AUTOMATION_BINARY`, `RSI_TEST_AUTOMATION_SEED` and
`RSI_TUI_PTY_REPORT` to check the paired native binary from model-free Home.
It uses isolated Host paths and real UDS API negotiation. ANSI, terminal cells
and text captures retain projection evidence separately from provider results.

`--host-loss --restart` kills only the fixture-owned Host with an unsent edit
in the composer. Listener EOF must trigger Desktop cleanup with a failure
status without waiting for the watchdog. The driver starts a new Host
generation on the same private roots and checks the original Origin, saved
conversation and shortcut. The unsent edit belongs to the old document and
must be absent from the reopened composer and transcript.
