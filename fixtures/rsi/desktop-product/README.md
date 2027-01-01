# RSI desktop product fixture

The Windows driver supplies a private [personal home](../../../crates/rsi/core/docs/launch.md)
and an existing Documents directory to both the Host and the window.
The [Windows home setup](../windows-product-home.ps1) protects both the
isolated root and the [Settings parent](../../../crates/rsi-settings/local/README.md)
for the current user, SYSTEM and Administrators before seeding any files.
The workspace, scratch directories and Git cache inherit the user grant so
restricted tools can use them. The product owns its sandbox capability grants.
The first workspace must resolve inside that home before any conversation.
The Host and its tools use the fixture USERPROFILE. The window omits that
variable because overriding it can prevent WebView2 from opening its
automation port. Both receive temporary AppData paths and the WebView
profile lives under the private state directory.
The Linux driver uses the fixture's own HOME and XDG directory settings.

Windows workbench checks and the Linux `--presentation` scenario exercise
the application menu by keyboard. Windows also retains the selected composer
text when Edit opens and dismisses the native popup. These checks leave the
system clipboard untouched.

The isolated `--cold-workflow` scenario serves the
[paired Desktop benchmark](../parity-bench/README.md). After seeding the
active-workspace conversation and file, it closes the native window, stops
the resident Host and starts both again twice. The measured launch opens
the original session and finds it by title, holds a reply while checking
the file preview, and reports visible settlement and durable history.
The last launch reopens the original conversation with the complete turn.
A missing durable terminal, repeated prompt or changed session fails the
scenario. It uses the local provider only. For this timing comparison the
Linux driver selects the full text range of the search input or message
editor before inserting text in a single browser edit, matching Playwright's
`fill` in Electron. It checks that WebKit delivered one trusted input
event with the requested text. This applies to the real
window and the blank page. Pick the [matched title](../parity-bench/README.md)
in search before continuing with the next prompt. Separate keyboard and
IME scenarios exercise per-key input.
After the last shutdown, the window driver repeats the interaction sequence
once on the [benchmark's blank page](../parity-bench/README.md). Linux uses
WebKitWebDriver's built-in MiniBrowser. Windows installs the supplied
Desktop package into the isolated home before seeding, leases the same
export on all launches, and hands the blank ticket to `--frontend` over
standard input with the Host stopped. Both measured windows therefore
include WebView2, the native shell, package lease and CDP startup.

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
For both memory scenarios, close the product and stop its Host before opening
the [matching blank](../parity-bench/README.md) in the same engine. Linux
corrects for MiniBrowser's toolbar using the measured content viewport.
Windows uses the same managed export and frontend handoff as the cold workflow.
Keep the matching window capture and all five blank samples.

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
Linux Tauri window under `xvfb-run -a -s "-screen 0 2560x1440x24" dbus-run-session --`.
Keep the whole window on screen for XTest pointer input. Start Xvfb first
so the session bus activates accessibility services on the private display.
Otherwise concurrent runs can share an AT-SPI socket on the caller's display.
Native keyboard, pointer and close requests use the fixture-owned X display.
Focus targets a single visible top-level window with the expected title.
A close request requires a single matching application window.

The fixture creates isolated product homes with a deterministic provider and
default model. Scripted scenarios disable auxiliary title generation so each
provider call belongs to the scenario. WebDriver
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
The driver targets the editable `[data-composer-input]` and checks its plain
text through `value`, keeping chip labels out of message comparisons. Real
WebDriver keys enter the message outside the single-edit timing scenario
and activate the application shortcuts. It waits for the expected
rendered state after asynchronous actions and captures the painted document.
The Linux `--peer-run` scenario holds a separate headless client's model
reply on the borrowed Host until Desktop reports a clean exit. It releases
the stream only then, checking the completed answer, process exit and
unchanged Host epoch.

The restart scenario dismisses the filtered shortcut reference with one Escape
before closing the application.
Both drivers accept `--native-browser` with the isolated scripted provider.
Application and Edit menus are native. The desktop fixtures drive their
keyboard dismissal through platform input, wait for the matching expanded
state and check focus restoration.

The Browser scenario opens a fixture page with `X-Frame-Options: DENY` in native browser tabs, checks
the main bridge and mismatched protocol, tests direct Host and alias
refusal, and observes the guest's own account of its scripting environment
and private workspace storage. The guest supplies an inline icon so browser
navigation makes no incidental icon requests to the fixture server.
An attempted redirect into the Host listener
must leave the fixture in control. A guest redirect to the fixture's ready
page updates the workbench address even with focus in the field.
Denied Host and script popups must not be
forwarded. The third guest retires a hidden view and two same-workspace
guests see the same private marker. When two peers open together and
one immediately closes, its surviving peer must load in the fresh
partition. With another hidden workspace occupying a slot, a concurrent
pair must evict one hidden guest and complete the surviving navigation
exactly once. No external site or live key is used.
On Windows the fixture captures the guest separately from the workbench
and hit-tests the native window at the center of the browser viewport.
It checks the guest's position, size and stacking order, including hide
and restore across a workbench dialog. A loaded URL alone cannot show
which surface receives input.
On both engines, fragment visits, Back, Forward and a page's own history
edit must update the address and settle the loading state. Inserting
a new entry at the same URL retires Forward.
Replacing a pending navigation must not trigger a failure. On Windows,
the guest also cancels and replaces a load itself. A dropped
response and explicit retry must report the failed address both times
and withdraw the previous page until a successful navigation.
On Linux every guest must report a blocked fetch to the Host, including
the second tab in a shared workspace. The guest reports its own width
across a split and return so a clipped page with unchanged dimensions
fails the Linux check.
The composed Xvfb screenshot uses Pillow with XCB support.
A native pointer press in the workbench after opening the guest checks
that GTK window resizing still receives the expected widget hierarchy.
XTest focuses the actual guest and checks that only UI shortcuts reach
the workbench. Settings, address and plain keys stay in the guest. While
the guest holds focus, the workbench opens an overlay or closes that
guest without a native pointer event. Tab and Escape must reach the main
document immediately. This exercises native focus return independently of
the shortcut handler, which already transfers focus before forwarding.
On Windows, post mouse input to the hit-tested guest only. Verify native
focus with the fixture UI thread’s focused window before and after hiding
or closing the guest. The browser debugger can report both documents as
focused and cannot establish this handoff.
The retired `/_frame`, `/_ack` and `/_call/command` routes must reject a POST.
The fixture streams each executable once for its receipt check and artifact
report. The report identifies the resident core, the launched Desktop and the
selected Web metadata. Chooser failures are recorded in the export phase.
PTY side-effect checks wait for the exact bounded file bytes; file creation can
precede the shell's append. Extra or duplicated bytes never satisfy readiness.
Terminal reattachment checks a fresh visible marker written after geometry settles,
then verifies the [PTY viewport snapshot](../../../crates/rsi-pty/core/README.md)
after reopening.
Teardown attempts every owned process, stream and temporary-directory cleanup
even if another cleanup fails. Cleanup diagnostics attach to an active primary
failure; without one, cleanup failures make the run fail after all phases finish.
The report keeps test workspace artifacts, checks, screenshots and diagnostic
files. Both drivers put product homes in a temporary sibling of the report on
the same disk. The [fixture home](../product_home.py) keeps the path seen by
the product ordinary and gives Windows cleanup an extended path so deep spill
and WebView files remain reachable. After stopping the owned processes the
drivers remove the whole home, including the Session database and browser
profile, even on a failed run. WebView2 can briefly retain a cache handle
or write a final profile file after its window exits. Home removal retries
Windows sharing violations and directories that become nonempty during
removal. It waits 100 ms before the first retry and adds 100 ms per retry,
up to ten retries. Other errors fail immediately. A remaining failure still
fails teardown.
The WebKit runtime uses a private directory under the system temporary root.
If the driver exits before readiness, startup reports its exit immediately
and cleans up the companion Host.
Each run creates a fresh report directory. A failure records its phase and
child exit codes in a new file without overwriting an existing entry. It
prints at most 64 KiB from each daemon and WebDriver log. Both error messages
and log tails redact literal and JSON-escaped live keys.

The final sweep redacts decoded JSON strings and literal or JSON-escaped key
occurrences in text, log and HTML evidence. It rejects symlinks and Windows
[name surrogates](https://learn.microsoft.com/en-us/windows/win32/api/winnt/nf-winnt-isreparsetagnamesurrogate),
including junctions and WSL links, before traversal or extension filtering.
The sweep and log tails read only regular files with a single name. A linked
entry or hard link to text evidence fails the sweep without modifying that
file or preventing redaction of other files.
The sweep excludes images and arbitrary encodings.
A detected key or link fails an otherwise successful run. During failure it
adds a note to the original exception. The startup regression test drives
both a session failure and an early WebDriver exit with in-process child
handles and HTTP responses. It exercises the real log descriptors, primary
exception and home cleanup without spawning a long-running fixture.
CI exercises the native close deadline independently of the deterministic
conversation and sandbox scenarios. It attempts artifact upload even on failure.
A scenario that never starts cannot produce product evidence.
When a fixture distribution receipt is present, the fixture verifies both
executable hashes and its frozen input manifest. `--foreign-bundle` launches a
second independently built Desktop/Web bundle against the same resident core
and requires successful interface admission and an unchanged Host identity.
A different build family alone is compatible; internal Web bundle checks and
required wire descriptors retain their independent rejection coverage.
The `rsi` used by the fixture lives beside its Desktop executable.
By default the fixture does not access real user settings or credentials.
An explicit `--live-env-file /authorized/file --live-model model-id` enables
DeepSeek. Only the foreground Host receives the key from that file. The
driver and window launch without it. The fixture checks actual tool-created
file bytes and redacts evidence if the key appears.
Live mode requires explicit `DEEPSEEK_CONTEXT_WINDOW_TOKENS`,
`DEEPSEEK_DEFAULT_OUTPUT_RESERVE_TOKENS` and `DEEPSEEK_MAX_OUTPUT_RESERVE_TOKENS`.
The fixture writes those limits to the isolated DeepSeek deployment before
launch. It selects Chat Completions, submits through the native window, and
requires the assistant's completion marker and exact file bytes. Neither
native driver starts the deterministic HTTP provider or supplies its fixture
credential in live mode. The live receipt checks that there was no listener
and no fixture request. The maximum reserve must accommodate the default reserve.
The bounded credential file rejects empty or whitespace-only keys after unquoting.
`--window-close` exercises the platform window close request and retained drain.
`--restart` reopens the same private state and checks the submitted message,
loading earlier history when the latest page no longer contains it.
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
the changed plugin. Wait for the selected file's preview content. Plain
text deliberately omits the code language and wrap controls. Reopening
workspace plugin management scans the changed file once. Wait for its
approval action and verify that the existing plugin frame unmounts.

On Linux the same check gives the application window input focus after
the native directory chooser closes. With the document active, Tab from
the workspace name must reach Actions and then New Session on that row.
Both buttons need accessible names and reachable centers. An element can be the active element in an
inactive document while the row's keyboard controls are hidden.

`--action-cards` adds a page proposal to the reply. The user creates it in
the native WebView. With `--restart`, reopening must offer the saved page
without recreating it, and undo must restore the proposal. Both drivers can
exercise this path with the isolated provider or in explicit live mode.
Every scenario starts an isolated resident Host and verifies that closing and
reopening Desktop preserves its PID and Host epoch. Compatibility follows required wire
interfaces; a different compiler/build family alone is not a rejection reason.
`--close-veto` emulates a document refusing the first native window close.
It sends `ready: false` for that exact attempt and checks that the document
and unsent text survive the original deadline. The next close must complete.
This exercises the bridge acknowledgement, independently of storage.
`--close-timeout` blocks delivery of the native close event through WebDriver
in a fully admitted paired document, then closes twice. It requires one bounded
deadline, unsuccessful document-drain status and completed Runtime cleanup.
This scenario starts after document admission; it does not cover a close request
before the document installs its listener. That startup interval currently lacks
a dedicated product fixture.
`--refresh-during-click` forces a draft input refresh during native mouse down
on Send. It checks preserved glyph/label child identity, exactly one real click and the
resulting submission.

Scenarios that supply the first prompt select one deterministic response
sequence at a time. Both drivers accept `--tasks` for a deterministic native conversation. The
WebKitGTK run applies a real patch and opens its completed turn and edit
step. Its expanded inline diff must match
the file, fit inside the viewport and receive a center hit. WebView2
exercises the native Windows `write` tool and its receipt. The
[patch helper](../../../crates/rsi-apply-patch/core/README.md) requires Linux.
Both runs require identical output file bytes.
Start a Goal with a limit
of three rounds, pause it while the provider is streaming, resume after
settlement and clear it during the second round. The provider records which
rounds actually reached it. Keep the request bodies and capabilities out of
the receipt.

Use the session's Jobs button to inspect running output from Bash or
PowerShell. Arm and confirm Stop for one job from the panel and let a second one finish.
Inspect retained output and require one completion notice per job at the
provider. Reading the panel must leave both notices and their status intact.
This tests session-scoped jobs. Turn-scope unreported work has separate
[finalization tests](../../../crates/rsi-jobs/local/README.md).
Each transition uses provider gates and visible product state.
The same conversation hosts a manually configured reminder. Both native
drivers link an hourly reminder to that session, leave its title and
destination intact when editing the prompt, and pause it. With
`--restart` the new window must find that same reminder paused with its
scheduled time on the borrowed Host. In both windows find the paused task by
the original Session ID. The saved editor shows a conversation link in
place of the creation picker. Follow that link before restart and check
the selected Session. After restart, clear the search, resume and delete
the task with confirmation and check the unfiltered empty state. Capture
the editor and the resulting state. `tasks.json` records the Goal, file and job results.
This scenario runs separately from the opt-in live smoke.

`performance.py --browser /absolute/MiniBrowser --driver DRIVER --documents DOCUMENTS --report REPORT` compares ten runs of 16/64/128-block scenes, including a near-1-MiB text scene, with actual WebDriver
input. Prepare the isolated document copies using the Web product fixture.
This isolated WebKitGTK benchmark loads instrumented documents through MiniBrowser.
It measures document rendering and persistence, excluding product startup, pairing,
Rust transport and Service Host costs. PSS includes MiniBrowser and its descendant
WebKit web/network processes;
all three settling samples are retained. `--smoke` checks harness admission only.
Input-to-paint uses two animation frames, not a claim about physical display scanout.

`--terminals` uses WebDriver keyboard input on the WebView's VT100 screen
and its Dockkit tab. It checks exact file bytes, renames a running shell,
switches Session, reattaches read-only and verifies the saved title and
original screen before taking control. A second write uses state from that
same shell.
After `exit 7`, the terminal must show the status and disable input.
Closing the final tab dismisses the inspector. A remaining tab keeps it
open. The scenario must emit `terminal.json` and close the terminal. This checks
WebKitGTK and the local PTY. Input backpressure and receipt replay have
separate [PTY tests](../../../crates/rsi-pty/core/README.md).

`--external` starts a delegation through the native composer.
The recorded Tool result must identify the [independent ACP SDK Agent](../acp/README.md)
conversation. Permission, source, cancellation and 1,200-record replay checks
use the authenticated Desktop connection to the external conversation API.
Closing and reloading that peer keeps the original native Session. The fixture
requires Node and the installed dependencies in `fixtures/rsi/acp`.

With `--profiles --profile-probe /absolute/profile-leaf-probe` the managed
WebKitGTK Device opens Plugins and selects an editable Host Profile. The
checkbox starts disabled. A [Local probe](../profile-management/README.md)
grants only this Device the right to disable one leaf. Staging the change
leaves the source untouched and Save accessible while the list scrolls.
Saving must update both the source and the catalog. Its visible receipt
identifies the inactive Profile. After revocation the change remains visible and read-only when
the panel reopens and, with `--restart`, in a fresh window. The fixture
keeps the editable Profile separate from the running service and checks
the same published conversation across restart.

`--attention` exercises a real question and a shell approval through the
active Desktop composer with a deterministic provider on WebKitGTK and WebView2.
It checks the submitted answer, the exact Bash or PowerShell command in
the command preview independently of execution options, the output returned
to the provider, and removal of both settled cards.
The provider handles two calls and two replies. Desktop restart reopens the saved
conversation without another invocation.

`--typed-results` executes the real `host_profile` catalog Tool. The
authenticated Session API resolves its original `rsi.profile-leaves` version 2
declaration. On WebKitGTK and WebView2 the fixture follows Inspect into
Trajectory and opens the recorded result tree. It checks the response
again after a document refresh and, with `--restart`, after a native
restart. Inspection must never submit another invocation or require
approval. Separate fixtures exercise portable and independently linked
add-ons.

`--history` starts with a saved conversation and an unsent draft in a second
session. It checks keyboard dismissal and draft retention, then submits a
message search, opens the matching conversation, verifies its text and returns
to the draft. It uses a Chinese message fragment with the fixture provider.
Listing title matches alone does not count. Per-source coverage and indexing
are separate [History API](../../../crates/rsi/history-api/README.md) checks.

`--workspace-review` applies a native patch in a dirty Git workspace, opens the
Review pane in WebKitGTK and verifies the selected file and its removed and added
lines. Open file must show the exact current document in the same inspector.
It records `workspace-review.json` and screenshots of both views and requires
system Git.

`--language /absolute/rust-analyzer` runs a provider-free scenario. It opens a definition
in the native window through the authenticated Service extensions view, then
reads hover. The fixed server and project are owned by the [language fixture](../lsp/README.md).
It also pages a retained reference result after replacing the private source with
an oversized file, verifies that explicit Repeat query rejects that current file,
then restores the original and verifies Repeat query recovers.

The `--file-previews` scenario opens code, Markdown, SVG and HTML in the
workspace Files inspector through WebDriver. Each preview opens in its
own tab. It checks the main document bridge, a watched code refresh, CSS
syntax ranges inside the source where supported and wrap across live
theme and file changes. The Markdown check waits for the YAML field table and a
decoded local image. It verifies the exact source text and reuse of the
same image on returning to Rendered. The SVG check covers decode and zoom. The HTML tab opens a static, script-disabled child. Explicit
Preview loads the linked workspace stylesheet and classic script into a
fresh script-enabled, opaque child. Neither child nor its local viewer
can reach native operations. Source shows the original HTML and linked
sources. Closing the tab releases its reader and nested frames. The fixture records browser
violations for nested frames, objects, embeds and network access. The
`preview-policy.json` receipt keeps the local preview response policy with
the ephemeral ancestor replaced by a placeholder. It omits response bodies.

The separate opt-in `csp_engine.py --policy PATH --assets DIRECTORY --report PATH`
probe runs under Xvfb with system Python, PyGObject and WebKit2 4.1 GI.
It serves the same local viewer and recorded policy on loopback, rebinding the
ancestor to the test origin. It exercises a same-origin parent, a foreign parent
and a foreign parent with the ancestor restriction removed. A test-only WebKit
observer checks that the opaque child renders the exact probe text. These cases
measure engine enforcement independently of Tauri.

Native close scenarios send WM_DELETE_WINDOW on their isolated Xvfb display using
libX11, rather than granting the document a test-only Tauri capability. The normal
`--window-close` scenario also proves the Tauri close command is denied, then
observes Application cleanup after the native event.
The Linux bridge check clicks Application inside the draggable window bar,
checks its menu and dismisses it with Escape before testing file drop.
Before native close or keyboard input, the fixture verifies that DISPLAY belongs
to a same-user Xvfb spawned by an ancestor of this fixture process. Bare invocations
on an existing desktop display fail before sending events. Save-dialog input also
checks X input focus after raising the selected visible chooser and before keys.

`--export` opens Markdown export from the conversation menu, dismisses the
first native Save dialog, saves through the second and checks the submitted
text in the resulting file. The Linux driver uses libXtst on its private
Xvfb display. It focuses each named chooser once, before sending input.
Dismissal waits for the workbench to re-enable export. The directory checks
wait for the cancelled bridge result or the selected path. None of these
waits should refocus a closing dialog. The Windows driver targets only the launched Desktop process's
named dialog, verifies the destination in its file name control before
confirming and writes into the new fixture report directory.

WebKitGTK `--presentation` and WebView2 `--sandbox-slice` check the local
configuration file button in General settings. The handlers capture the
focused button without asking the operating system to open an editor.
An SSH launch cannot use this local action.

The Linux and Windows native folder checks first browse the fixture workspace
in Add workspace. Choosing a folder through the native dialog replaces the
path and clears the old directory choices.

On Windows `--sandbox-slice` exercises workspace plugin isolation, live
theme changes in the open file preview and native folder selection. Only `--clipboard` additionally replaces the Windows
clipboard with a test bitmap and verifies the returned PNG. Use this option
in an isolated Windows session.

`--plan-review` selects `/plan` through the native WebKitGTK composer and
waits for its plan indicator and empty input. The command makes no model
request. A deterministic provider then saves a plan and requests approval
for that exact revision. The inline card must render Markdown paragraphs,
keep embedded HTML literal and offer three choices and editable feedback.
On resizing to 390 px, the open Plan tab overlays the conversation. Closing
it must reveal the inline review aligned with the composer and preserve
the drafted feedback. Approving on the compact surface must dismiss the
card, leave plan mode and deliver the choice and feedback to the next
model request. The report keeps the observed checks and screenshots. It never
retains full provider requests.

`--presentation` changes the Profile theme and conversation font size through
Settings in WebKitGTK. At 390 × 844 it expands the font options by keyboard
and checks that the first focused editor fits within the visible panel.
It checks the rendered transcript size, resolved color
scheme, input text contrast against the painted composer card and keyboard
focus on the Settings launcher after dismissal. After two animation frames it reads the empty
input's first line with GdkPixbuf (Python GI), excluding the border,
focus ring and resize handle. The most frequent pixel gives the painted
background for both the computed input foreground and the highest-contrast
placeholder pixel. Both ratios must reach 4.5. WebKit can report the input's
own color for `::placeholder`.
`--system-theme light|dark` starts the isolated GTK application
with the corresponding Adwaita palette; the presentation check then requires
WebKit's system color-scheme query to match that native input. It changes no user
settings and does not claim native Windows or macOS behavior.

`--queue` holds the first provider reply open, queues another message through
the primary Send control and stops the current turn. The queued message must
stay pending with the draft intact. Submitting the draft wakes the queue.
The deterministic provider must receive the held, queued and waking messages
in order once each. The last two settle in the transcript in that order. The fixture also
expands the two-row queue, edits one pending slot inline, withdraws a
separate one and rereads the remaining message after document refresh
before waking it. No unclaimed message can
appear as a submitted transcript row.

On Windows, `--ime` checks the real WebView2 controls with the Chromium
input domain. It cancels one preedit, commits the next into a fresh
PowerShell tab and checks the resulting UTF-8 file and caret position.
With two live shells it moves the divider to 80%, checks direct access to
the secondary tab’s close button and opens and dismisses terminal Find.
The original PowerShell process must then receive text through the restored
input field and report a smaller console width over ConPTY.
It repeats the composition beside fifty inline mentions in a fourteen-line
draft, checking the text and selection before the normal scripted turn.
This isolates input to the launched window. It does not exercise Windows'
candidate popup or change the desktop input method.

On Linux, `--ibus-pinyin` exercises [inline composition](../../../apps/desktop/README.md)
in the blank workbench before opening a workspace or sending any message.
Start a private IBus daemon on the fixture's Xvfb
display with a fresh profile, select `libpinyin` and export its `IBUS_ADDRESS`.
The driver uses the existing engine and never changes it. Native keystrokes
must produce trusted preedit updates in the composer, Escape must clear
the pending text and Space must commit 你好 without submitting the draft.

`--ui-alignment` waits for the code block's copy confirmation before
pasting its text into the composer on a private Xvfb display. It also
opens a child of the isolated workspace in the
directory picker, and exercises seven viewport widths with all three theme
choices through Settings. The viewport, composer bounds and send hit target
are checked in each capture. The Xvfb screen must be at least 1920 pixels
wide. CI provides 2560×1440. Captures support manual comparison.

`--reload` refreshes the document through WebDriver and reselects the saved
conversation. Like restart it requires the same origin and submitted text.
It also checks that unsubmitted text remains local to the previous document,
as specified by [document persistence](../../../apps/web/docs/persistence.md).

`--dock --terminals` also exercises the inspector split, separator keyboard
controls, keyboard rename cancellation and focus return on the floating
title, floating header drag, docking and fullscreen on the same terminal.
XTest supplies native pointer input on the ancestry-verified private Xvfb
display. WebDriver waits for trusted pointer release before measuring the
final position. A second drag past the right edge checks resistance and
return to a fully reachable panel. It checks the down/up sequence,
bounds, fitted row count, terminal node and tab identity, the complete
previous command across the split and restore, and retained input authority.
The fixture writes `dock.json` and screenshots separately from Chromium
comparisons. A missing control or failed gesture fails this scenario.
In light and dark themes, `workbench-geometry.json` records the Settings
and terminal panes at 1440×900, 1024×768, 767×900 and 390×844. The native
window must reach each requested width, keep Settings and terminal actions
inside the viewport, fit whole VT100 rows with less than one row unused
and retain the same mounted terminal and live shell. Status and tab actions
keep 44 px targets on coarse pointers and at least 24 px on desktop pointers.
Below 768 pixels the inspector fills the viewport and keeps the selected
terminal tab in view. Floating requires desktop width. The fullscreen action
is available on desktop pointers and at desktop widths. Split requires both
desktop width and at least 560 pixels of panel content.

Single-tool scenarios open the collapsed turn, step and subcalls as needed,
once each, through the displayed controls. `--ptc --restart` requires explicit
`RSI_TEST_NODE=/absolute/node`. It enables the runtime in a private Host
and checks that the PTC preset shows the exact returned object from
`run_code` before and after restart with a deterministic local provider.
Windows passes the host SystemRoot to Node. Run each scenario in its own
private Desktop session.

`--automation-fixture ABSOLUTE_PRIVATE_SEED` enables the standing-rule
owner in the isolated Linux daemon. Prepare a fresh private copy of the seed
for each run using the Linux full test
`cargo test --locked -p rsi --features full --test session_service deploy_check::prepare_visual_fixture -- --ignored --exact`.
Set `RSI_TEST_AUTOMATION_VISUAL_ROOT` to a fresh absolute directory path,
`RSI_TEST_AUTOMATION_VISUAL_PNG` to a 1280-pixel-wide checker PNG and
`RSI_TEST_BROWSER_NODE`, `RSI_TEST_BROWSER_CHROMIUM` and
`RSI_TEST_BROWSER_USER_RUNTIME` to the Node executable, Chromium directory
and user runtime directory for the [private browser](../../../crates/rsi/browser/README.md).
Build the Local grant helper with
`cargo build --locked -p rsi-cli --features full --example desktop-automation-grant`
and pass its absolute path as `--automation-grant-probe`.

The authenticated caller initially sees no attempts. The helper grants the
actual Device view, cancel and resume on the exact `visual` source and rule over
the isolated Host's Local UDS API with policy revision checking. The WebView
then reads the failed assertion, decodes its PNG, requests one new attempt,
checks that the anonymous nonexistent fixture destination is policy blocked,
and rereads the unchanged original. Reusing the accepted request identity
must leave only two attempts. The JSON receipt records public Automation
API results. The conversation and restart pictures show the workbench.
They give no evidence of a deployment panel.

The ignored CLI PTY test
`tui::deploy_check::model_free_home_reads_automation_and_current_readiness`
in `rsi-cli`'s `service_host_cli` target uses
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

Both native drivers accept `--chat-import --restart`. A synthetic version 3
archive enters the import dialog's file input after workspace registration.
Each engine waits for the completed one-branch import before dismissing the
dialog and Settings, then finds the imported Session again after restart.
The ordinary fixture conversation is separate. No real chat export or
operating system file picker is needed.
