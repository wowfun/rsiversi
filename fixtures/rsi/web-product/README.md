# Web Product Verification

The synthetic workbench and sandbox browser tests serve compiled document
assets from memory. Locales share the same immutable build in a test
process. Each case owns its origin, browser, storage and protocol fixtures.
The workbench case lets pages in the same browser context reuse the
immutable module graph and styles. Every navigation still gets a fresh
document and controller. Intercepted requests use Playwright's network
routing so delayed and failed module loads remain observable.
Wait for the workbench fixture module to finish mounting the initial Session
before driving its controller. Page load alone can precede that selection.
Use numbered facts for settled rows whose controls must survive switching
views. Test the [viewer kind](../../../apps/web/docs/renderers.md) shared
by text and source files with a plain-text path. At responsive breakpoints
wait for the owning drawer, rail or panel to change before measuring its
controls. Verify search interaction against the visible results, field and
sticky selector inside the scrollable directory. Include the Navigation
revision and archive permission on every search page, including empty pages
that arrive after message matches. Check the active terminal
input across keyboard navigation, screen updates and resizes. After typing
into a short viewport, let the focused composer complete its resize before
scrolling the queue into view. Install a simulated clock only in the owning
scenario's browser context. Fresh navigations need the browser's navigation
timing entry to distinguish a new fixture from a layout reload.
Create agent terminal tabs through the Session surface stream. Repeated
notices attach the same shell once. Switching between a custom pane and
the native terminal must reuse that attachment without a catalog read.
The Start chooser test dismisses an in-flight Workspace read, then delivers
the old reply after reopening. Switching Workspaces and signing out
invalidate stale choices. The real terminal fixture checks that browsing
the shell list on a private draft makes just one discovery request, preserves
the input and offers the same choices as the Session on that target.
The sandbox test applies its own response policy. Packaged product checks
use the paired release on disk.

With a paired build and a fresh `RSI_WEB_REPORT`, run
`node attention-verify.mjs` for shared reading positions. This test uses
full Chromium with focus emulation disabled so the background reader has
real focus loss. It scrolls the [conversation viewport](../../../apps/web/docs/runtime.md#shared-reading-positions)
from the start to the end and requires exactly one automatic mark by the
focused reader. It observes Mux traffic from two tabs, checks stale and
future marks against the Host, and interrupts one reply before delivery.
Only the provider and that transport fault are synthetic.

With the same inputs, `node markdown-verify.mjs` follows real replies
through the installed launcher. The blank workbench leaves the Markdown
parser unloaded. The first formatted reply decodes named references
without a second render. Ordinary Markdown incurs no formula module
request. Settled formulas share one local module and render accessible
MathML. The check also covers CJK emphasis, task lists, diff highlighting,
inert HTML and workspace links. It moves away from a linked line with
Find, visits a different file and reopens the original link. The first
preview must reveal the requested line again without fetching the source
twice. Appending a source comment keeps the active wrap setting and the
position reached by Find. An illustrated Markdown link opens at the requested source line
without reading any linked image. Rendered reads one local image for
two aliases, reuses it across mode switches and replaces it after a
workspace revision without returning to the old source line. The fixture seeds a saved answer judgment directly
on the Host, activates the cold rating once and verifies the retraction
without a dialog or a second read. The same session records feedback from
the slash menu. Read the plugin segment back, compare the exact note and
category and verify the conversation gains no human message. The header
also opens the form without disturbing the draft.

This fixture suite exercises the shipped zero-WASM static launcher (`/`),
the repository-owned Web workbench (`/document/` over `WebModuleGraph`),
and authenticated public RSI protocols (`/api/v2/*` and `/api/v2/mux`) against
isolated temporary Service Host homes. Single-browser `*-verify.mjs`
commands using `RSI_WEB_REPORT` default to Chromium. Select Firefox
with `RSI_WEB_BROWSER=firefox` and
use a matching executable if overriding Playwright's executable path.
Their JSON results record the running browser's `engine` and `browser`
version. Archive, browser pairing and marketplace cases are in `results`. Commands that
run a browser matrix retain their own defaults. Child processes use the
[personal home override](../../../crates/rsi/core/docs/launch.md) with their
own Documents directory, even if a scenario replaces the complete Host Profile.
On Windows the [shared home setup](../windows-product-home.ps1) creates the
[private Settings parent](../../../crates/rsi-settings/local/README.md) before
the fixture writes the Profile or starts a Service.
The first workspace, personal Agent and Skill discovery and directory picker
must stay in the fixture home on both Windows and Linux. The live GUI
checks the selected first workspace against that root before sending a prompt.
Scenarios can stage files directly in the first workspace with `defaultWorkspace`.
Local Web scenarios that set `cleanHome` start without a Host profile,
`rsi.toml` or a settings document. The owner configures the provider in Models.
`auto-review-verify.mjs <binary> <assets> <report>` exercises the owner
switches, the visibility of enabled Session search after reopening Plugins,
Agent Mode, the explanation on the current Turn's shield, Escape and focus
return, and disabling Auto in a live Session. The workbench test checks
mouse and touch targets in both languages, including hover while a menu
is open, and keeps the Tool disclosure unchanged across activation.
The isolated provider approves or denies a response or returns an unusable
answer twice to reach the one-shot approval. With `--live`, use the
DeepSeek environment below and a clean home. Require actual usage, a
workspace read, a matching shield after reload and zero fixture-provider
requests. No key is loaded in the default scenario.
`agent-settings-verify.mjs` takes the same paths and checks the effective
catalog on each side of a settings change, the coordinator's REPL
instructions on the provider request, child-model policy and the direct
read-only Plan catalog. The system prompt describes results when the
coordinator is selected and adds a text example for the read binding.
The Plan scenario forces program and write attempts and requires zero starts
for both.
Single-workspace composer scenarios use the selected default without
a second registration or a reload. File checks and release signals must
target the same directory as the conversation. Tests that exercise adding
or switching workspaces keep a separate directory for explicit registration.
Both paths return the [registry record](../../../crates/rsi-workspace/protocol/README.md).
Re-registering a directory resolves its current registration. An unsuccessful
mutation fails the check even if an older record is still readable. Only
requests that require a Workspace key derive it from the canonical path.
Only the process responsible for launching or embedding the Host receives
an explicitly supplied provider key. Control commands, device registration
and probes use the keyless fixture environment.
The foreground launcher waits for its own Host PID in the atomically published
owner record. A leftover file after a crash is not readiness. The application
itself negotiates the service connection.

## Architecture & Invariants

- Click a dock reading twice and reactivate a Turn reading by keyboard.
  Check that the second activation closes the breakdown. Switching directly
  between readings must move focus to the new Close control.
  Keep each usage breakdown open while resizing the workbench. Verify its
  window clearance, close target and exact readings, including after scrolling
  the message out of view and reaching the last reading. Replacing an unrelated
  dock control must leave the breakdown open. Replacing its opener must
  dismiss it and make the old control inert. Let the Session panel close and
  dock again before measuring the reads caused by the next completed turn.
  Select a value in a Session breakdown and verify that a new Turn can
  change other readings without disturbing the selection.
  Check the first and last values are visible on opening, before resizing
  the window or scrolling the breakdown. Scroll far enough to unmount an
  open Turn reading. Its breakdown must close and clear without bringing the row back into view. Focus moves from the
  dialog to the transcript. A single jump to the end must leave the last row
  visible after layout, before any focus or action could bring it into view.
  Scrolling back allows the reading to open again.
  Trace Chromium style resolution during a same-layout window resize and a
  multiline edit. Neither operation should resolve styles in settled message
  rows. Mutating one of the rows must produce a trace event for that row.
  Verify the distinct activity and token controls on narrow screens. They
  keep their click targets, icons and activation handlers across updates.
  With two completed turns, check the most recent input against the context
  window and the cumulative counts under Session usage. Compare model attempts
  independently of turns, and distinguish an unknown cache rate from 0%.
  After a live turn, verify these scopes and the accessible context reading
  across restart.
- After selecting the workspace, the Web smoke test creates a Session and
  waits for its conversation actions before testing permissions or attachments.
  Width and target measurements follow the workbench's switch between the
  narrow drawer and the wide sidebar. Both the smoke test and the draft
  isolation check open the file chooser through the composer’s `/file`
  action for each upload. At 390 px the smoke test checks that three pending
  images fit side by side with independent preview and removal targets, and
  that closing a preview returns focus to its button. Preview visibility
  can precede publication. The test compares duplicate names and content
  only after all three receipts arrive, then sends and reopens the conversation. It checks the exact preview order and verifies that
  typing a filename in brackets does not display a previous upload.

- The workbench interaction fixture checks that duplicates share one
  readable draft image URL until the last removal. Its simulated paste
  supplies a DataTransfer directly to the composer listener. The desktop
  fixture owns native clipboard verification.

- The reminders workspace test checks keyboard and pointer access to manual
  setup, the selected target, preservation of the original schedule on a
  text-only edit, and Session command identity across a lost acknowledgement.
  A lost Workspace creation acknowledgement offers All tasks while preserving
  the draft without issuing a second creation. The fixture checks independent
  header and detail exits, clearing the query by button and Escape,
  unchanged result announcements while typing, and picker hit areas at
  280 CSS pixels wide. It also checks draft ownership
  on row changes through delayed saves and
  failures, reuse of the form across both save and catalog arrival orders,
  unchanged catalog echoes after creation and deletion,
  keyboard focus and unsaved edits through execution and archive updates,
  clearing Workspace details when owner access ends, restoring the
  original values, Run now becoming available
  in an open menu and retaining the list and detail while disconnected.
  Filtering and catalog removal leave retired task and template controls
  inert. Returning to the empty view reuses the same localized cards.

- `plugin-settings-verify.mjs` exercises clearing unsaved credentials across
  disclosure, tab and page boundaries while retaining ordinary fields.
  It covers all ten Installed shortcuts, including stale drafts, live
  scope reads, explicit HTTP MCP refresh and in-memory diagnostics.
  Verify that the list divider tracks a single pointer through release or
  loss of capture and that dragging keeps drafts intact.
  Submit a Shell value outside the Host range, correct the rejected
  draft in place and check that a revision conflict blocks both Save
  and Reset until Reload.
  Check that Session titles stays in Built-in, the three experimental
  task selectors remain searchable by keyboard and Connectors is visible
  on a phone before scrolling. Tap the Session titles chevron on a phone,
  check the detail and return to its row. Opening Enhancements on a phone
  must preserve the width of the Installed list and its other detail pages.
  Verify that the focused Back control shows its whole outline at desktop
  and phone widths.
  Check the separate Experimental disclosure, including its count,
  search, focus on return and current item after collapsing. A direct
  navigation request can reach Timeline reports with the group collapsed.
  The browser regression reaches Host profile from a filtered Enhancements
  view, then returns to the profile row with the keyboard.
  With Connectors enabled and Experimental expanded, Tab moves from
  Session titles to Add MCP server and from Timeline reports to Translation.
  Set a shared model and effort in Models. Exercise all four task overrides,
  return each to inheritance, and confirm title generation and the shared
  choice survive the other edits in both languages. Check that the
  inherited effort fits beside the Installed list at tablet width.
  The browser regression changes write access during a save and a reload.
  Check the current access notice, confirmed save and restored selections.
  Set a default Subagent model and an explicit allowlist. Check that the
  chosen option stays mounted through the save, that changing the model
  policy warns before clearing a saved list and that both settings can
  return to inheritance together in one revision after reopening the page.
  Clear the default while changing a limit. Check that the two edits
  share one revision and preserve the other limit and the saved allowlist.
  Reset one limit and check that the two numeric fields still line up
  with a help disclosure open or closed.
  Widen the Installed list, switch to a phone viewport and back, and
  check that the list width and unsaved Shell wait both survive. Check
  the hint for direct commands and program calls at the wait deadline.
  Make a distinct concurrent edit to the output limit in each language.
  Check that its associated hint describes the returned tail and the
  optional file containing the full output.
  Reload the newer value before saving the timeout against it.
  Verify keyboard focus after refusal, reload, save and field reset. A
  delayed save must respect focus moved to Back to plugins.
  After resizing, wait for the workbench to switch between a navigation
  pane and a drawer before checking hit targets. Test the edges and centers
  of field, Help, Reset and selector touch targets in both languages.
  Tap the adjoining edges of a help button and its numeric input
  separately. Tap the edge of a retrieval provider
  selector to open its native picker. Escape closes just the picker and
  leaves focus on the selector.
  The MCP shortcut and Connectors must share the same server editor.
  Cancel and then confirm a pending local command retry. Check that only
  confirmation sends the reviewed registration and revision. Replacing that
  command in another window must offer a read of the new settings without
  starting the replacement or replaying the request.
  Keep the previous server row across a settings save. Activating its
  retired controls must preserve the new draft and the stored version.
  Check the Installed search label and Add MCP server touch targets, then
  open the empty editor from the Connectors group on a phone.
  Verify that disabled connectors do not suppress the empty-filter message.
  Open a collapsed official connector from search, clear the query and collapse
  the list. The same connector must remain current and regain focus on Back.
  Opening a custom server from its overview must mark its rail row current.
  The Host status disclosure must be visible, tappable across the full phone
  row and leave the bottom plugin row tappable. Tab and filter submission
  follow the visible list order.
  Verify a readable summary on keyboard focus and focus restoration when
  the selected entry is filtered out.
  Check enable switches without hover and in forced colors. On desktop
  and phone, cancel a command launch and verify focus and saved state.
  Changing a saved HTTP server from the list must leave edited server fields
  and a new server draft intact.
  Import synthetic Codex and Claude Code files there. Verify local review,
  retained choices across tab switches, cancellation, existing names, mutually exclusive selections, stale saves
  and the saved HTTP fields without triggering server discovery.
  Check direct Add, draft continuity across tabs and keyboard focus
  after save, cancel, refresh and removal in both locales. Select the
  DeepSeek Search and Fetch APIs, check the disclosures about cost and data,
  then reopen the saved choices without sending a provider request. Save
  distinct synthetic keys and verify that removing Exa leaves DeepSeek intact.
  Exercise each full-height credential disclosure and keyboard access.
  A connector status for another server or credential must offer only a
  retry. A retry reads the original target without initiating authorization.
  Check the accessible Shell wait label and hint in both languages. The
  default wait must explain when a command continues in the background
  and when it stops inside `run_code`. Check Shell artwork at both list and
  detail size, that the credential hit area leaves the search
  explanation readable, and that Back is visible and clear of the detail
  header at tablet width. Disabling search retains the saved key.
  An unsaved selection survives opening and
  closing the compact navigation drawer. Its isolated loopback server advertises a tool
  without receiving model or application credentials.
  The browser interaction test checks that Host plugin inventory is requested
  when the status disclosure opens. Opening it from the header must make a
  single request even on immediate failure. With a detail selected, check
  the Refresh label and keep keyboard focus when collapsing and reopening
  Host plugin status. Check busy state and distinct touch targets for
  Refresh and both Add actions.
  Exercise explicit refresh and paging
  from the keyboard, retained rows after a failed read or malformed reply,
  duplicate activation during a read and focus when a response arrives
  after switching tabs. It also retries a failed first Discover read and checks
  that focus reaches the source disclosure. The live fixture expands the
  same Host disclosure before paging.
  The browser test opens a new Session in a nested working directory. Its
  topbar launches that directory with the shared local application catalog
  before any reload. Settings checks document availability separately.
  General also reopens while a theme save is pending. Its default permission
  must reflect the Agent settings, including after a model-only edit.
  Verify a keyboard handoff with no path, uncertain outcomes, single
  dispatch, focus and retirement of the old button.

- Browser pairing uses fresh, isolated browser contexts and the running
  Host. A private clipboard substitute checks the copied Web origin both
  before and during an invitation. The compact settings check keeps the
  standard labels and Plugins in view at 390 CSS pixels. It checks that
  Copy address and Create QR code retain separate touch targets below the
  origin and that the device list has an accessible name. An emulated iPhone
  user agent checks the local browser and platform labels. The local owner
  has no revoke action. Revocation outside the active form restores focus
  from a removed row to the section heading. A scanned fragment
  is scrubbed before a deliberate claim. Two
  claimants compete for one offer. The winner compares its number, waits
  for an explicit owner decision and receives only the browser cookie.
  The paired session has no native IPC and cannot approve another browser,
  reveal a directory, launch an application or open Host Settings.
  The owner can cancel a
  pending request and revoke a completed registration. Evidence excludes
  live invitation numbers, QR images, recovery keys and credentials.

- After the client exits, fixture teardown checks for a published owner in
  its private state home. An absent owner requires no CLI invocation. For a
  published owner, teardown lets `rsi host stop` govern its own graceful drain and
  process exit within the common subprocess deadline. An unsuccessful stop
  still fails verification even when forced cleanup succeeds. Publication
  rejection and local restarts use the same private owner check. They wait
  for the Host to stop before removing its home and retain the probe error
  if teardown also fails. Startup diagnostics stay in the bounded error
  path. Reports retain shutdown results without raw Service or Host logs.

- **Paired Publication Admission (`pairing.mjs`, `paired-bundle.mjs`, `generation-lease.mjs`)**:
  Verifies that `rsi web` and `rsi serve --assets` admit verified launcher and
  open `/document/` workbench assets (`document/` directory or package
  `workbench` `web_assets` export) before binding a listener or announcing
  readiness. A standalone launcher can be supplied without a receipt. Missing
  entry documents and invalid optional receipts must still fail startup.
  When a launcher includes a receipt, the fixture also checks its family
  format and the integrity of its declared files. The fixture reads the
  executable for SHA-256 only when the receipt declares its digest or an
  evidence report records it. Both consumers share one calculation.
  A marked publication holds its generation lease through verification and
  child restarts. Caller-owned build directories run without a lease helper.
- `queue-verify.mjs` opens a second workbench against a pending input on
  an isolated Host. It checks inline editing, keyboard focus, draft rescue
  after peer replacement or withdrawal, narrow touch layout, Stop, Host restart,
  Resume queue, settled Turn outcomes and actual provider delivery order. Narrow hit tests require the navigation to
  report its collapsed state after the viewport changes. In this solo
  Session the model selector displays either its model caption or the
  compact icon at each width. Measure the caption separately from any
  teamwork indicator. The standard running actions fit one row down to
  320 px without overlapping or shrinking their touch targets. Keep the
  [editor focus gap](../../../apps/web/docs/presentation.md) between groups.
- `composer-modes-verify.mjs` exercises the owner composer against an isolated
  native Host using the selected `RSI_WEB_BROWSER` and reports the engine
  and browser version. It enters and leaves Plan mode in a draft, then checks the
  published mode across reload and exits at the observed revision. Reopening
  a saved conversation expands its registered workspace in the sidebar when
  collapsed and selects the original Session ID, including from the mobile
  navigation drawer. Its receipt
  records the model request count and the draft and published transitions.
  It also starts a Goal, pauses an admitted automatic turn, reloads its state,
  edits the objective and clears the Goal from the composer. An unavailable
  Tool request then exercises the failure explanation before and after reload
  at phone width. The recorded provider diagnostic must stay out of Chat.
  A second conversation captures the first through the mention menu. The
  local provider must receive its frozen text exactly once. The receipt omits
  both conversations' contents.
- **Local Launch & Recovery (`local-launch.mjs`)**:
  Exercises `rsi web --port 0 --no-open`, `#rsi-launch` single-use ticket exchange,
  fragment stripping before in-place workbench mount at `/`, `HttpOnly` cookie session reuse
  (including direct authenticated `GET /` with zero pre-mux discovery POSTs),
  actionable `#session-recovery` / `#login-panel` guidance on `401` / `409` / `429`, and device-receipt
  fallback login (`POST /api/v2/login`). The probe verifies the registration command shown
  on the page and signs in with its receipt, including the device identity
  on the login request. In a short viewport the launch explanation,
  reconnect failures and incomplete receipt guidance stay visible with
  their respective focus targets.
  A rejected launch waits for an
  explicit keyboard action. The probe counts zero workbench script and stylesheet
  requests on login and recovery screens and one of each from the authenticated
  document on successful entry. An anonymous request cannot retrieve the
  workbench through the public launcher or the document.
  Failing either asset leaves the launcher in charge of keyboard recovery
  without mounting sign-in controls.
  A simulated Desktop bridge in the boot test records one greeting per
  document and one close reply from the current owner, including when
  activation fails. Reusing the authenticated root costs no recovery
  request. In a fresh context the rejected link and an explicit reconnect
  each make one request. The reconnect message must report the missing
  session in the selected launcher language. A public tab can reconnect
  after another tab signs in. Delayed receipt and reconnect requests check
  keyboard activation, disabled competing actions and focus on retry.
  Login probes continue when the workbench
  document has committed and its root has mounted, including while images load.
The isolated deterministic provider can bind a single tool to a specified
user prompt. Other prompts keep their normal responses. The tool result
triggers the completion for that turn. A request observer receives the
original body and the provider's current turn record. A returned tool
message can describe a failure, so checks that require a workspace edit
verify the file contents. This exercises the Host's tool and
session paths in the [paired visual and operation checks](../parity-bench/README.md).

- **Authenticated TLS/HTTP2 Workbench (`verify.mjs`, `workbench-browser.mjs`)**:
  The browser API helper uses the same [connection and retry rules](../../../apps/web/docs/runtime.md)
  as the workbench. Explicit epoch overrides are sent once.
  Each request uses one same-origin fetch in the authenticated browser.
  The driver encodes its JSON payload and decodes the returned text
  outside the measured document. It retains the original response text,
  returns null for an empty body and preserves non-JSON responses as text.
  Exercises device-receipt login on a TLS listener, responsive desktop (`1440×900`)
  and mobile (`390×844`) geometry, deterministic model turns, Markdown script isolation,
  successful and failed image loads without referrers, a read-only sandbox
  label for a paired device, selective fork lineage (`atSeq` preserving `parentSessionId`), and a file
  upload that reaches the Host after the user switches to another conversation.
  A paired device answers a two-part question with a suggestion and free
  text. Check the waiting disclosure while the card is active, then match
  each reply with its prompt after settlement and after reopening the
  original Session. The next model request receives both answers in order.
  Staged transcript quotes follow the original draft through the switch and
  remain individually removable.
  With an unsent draft, Escape or Cancel keeps focus on Sign Out without
  calling the listener. A refused or interrupted logout keeps the draft
  visible and confirmation is required again on retry. A successful
  retry returns to the launcher and loses access to the protected workbench.
- The opt-in `live.mjs` scenario registers an isolated workspace in the sidebar,
  configures the DeepSeek deployment in Settings and submits through the
  mounted composer. It waits for the saved default model and checks that live
  model observation delivers packed conversation records in JSON, including
  text deltas and the first page's accepted Fact head, without a binary
  attachment. It reports aggregate counts only. It checks that the generated Session title replaces the prompt label in the
  sidebar, heading and the authorized Navigation result. It follows the subscription's mux
  ID so unrelated traffic cannot satisfy the check. Socket probes read
  [server envelopes](../../../crates/rsi-api/protocol/README.md) from Text
  frames. Binary server messages carry attachment chunks only.
  It binds the displayed answer to its settled Turn and effect, then
  reads feedback by the exact Fact sequence. When the Host renames and
  pins the Session during [sidebar search](../../../apps/web/docs/presentation.md),
  the search result and conversation heading show the new title. After
  Escape restores the directory, the selected row must identify the same
  Session with that title and a pin. The scenario also verifies the file
  bytes, assistant response, absence of fixture-provider traffic and sign-out.
- The opt-in `live-action-cards.mjs` scenario requests a small Markdown
  page from the configured model. It checks the original answer text, a
  user-selected placement, a stale second client, restart and undo. The
  default browser checks exercise profile recommendations without changing
  any installed plugin. They copy the original fenced answer from the
  [settled Turn footer](../../../apps/web/docs/presentation.md) following the card.
- The opt-in `live-session-panel.mjs` scenario sends one arithmetic question
  through the composer, checks the settled answer, and reopens that same
  conversation after restarting the Host. It checks docked and narrow overlay
  presentation, the independent context meter with estimated composition,
  the folder disclosure and the stored docking preference. Escape
  keeps focus on the meter outside the overlay. From inside the overlay it
  returns focus to the toggle, following the [Session panel contract](../../../apps/web/docs/presentation.md). The fixture also
  saves both views. The meter, Turn and Session token details, output speed
  and cache ratio must agree with the public metrics after settlement and
  after restart. The standard Linux and Windows Hosts must publish MCP status and the summary
  must match the isolated configuration. Windows exposes the read independently
  of Unix-only management operations.
  Supply the paired Web binary and assets, `RSI_LIVE_ENV_FILE`,
  `RSI_LIVE_MODEL`, the three DeepSeek token limits, and a fresh `RSI_WEB_REPORT`
  directory as for the other live scenarios.
- **Domain Acceptance Probes**:
  - `agent-team-verify.mjs` checks the root Team setting, actual shared tasks, on-demand descriptions and ownership, keyboard control, compact layout, Host restart and disable confirmation. Activation targets the visible Team pane once the root projection arrives. Its isolated provider drives a multi-call task batch. Explicit `--live` requires a real task creation, provider usage and zero mock requests. Both paths inspect the saved conversation and mounted Session panel.
  - `keyboard-shortcuts-verify.mjs` checks unlocked reads across windows,
    including a delayed opening read, edits with stale bindings, removal
    of the last override, keyboard focus and preservation of a corrupt file.
    It sends configurable chords after the workbench reads its bindings.
    During a deliberately held read, it checks that fixed Escape still
    works and configurable chords stay inactive.
  - `permission-verify.mjs` checks the mounted chooser and General settings against an isolated Host. It checks that opening and cancelling from the blank composer create no Session, then selects Read Only before the first prompt and checks the projected policy, draft text and shared directory. A second tab disables Auto during confirmation. The dialog must close and the Session retain its previous mode. Menu geometry samples follow viewport layout. Contrast and theme captures wait for the requested workbench theme and require 4.5 to 1 contrast for the visible hint in the empty composer. It checks the mode shields, compact permission and model controls and context controls at touch widths, including touches on the card edge and between controls, keyboard focus and space for the last reply. It also verifies current and future Session policy, cancellation, stale edits, actual file admission and recovery after restart. Enabling Auto permission mode in Plugins offers a separate confirmed choice in the Session. Selecting Full access replaces that choice and survives restart. Disabling Auto while in Full access leaves that explicit selection intact. A fresh Session retains its ordinary default. The browser regression checks saving a decision and forgetting its exact scope in both locales.
  - `agent-preset-verify.mjs` checks visible preset descriptions and keyboard selection at desktop and touch widths. Each editor sends a single Space key and waits for the write to finish. A stale choice must report a conflict without activating a replacement radio. The first choice must survive a Host restart. A fresh home starts in Agent Mode. The picker skips a broken source that Settings can still inspect. Both registered devices can enable Chat in Advanced settings. Only the Host owner can enable Legacy. Hiding the coding view preserves the visible modes, the selected default and the published Session. An explicit authoring action opens Agent Mode without changing a custom default. The fixture restores the coding preference and inspects actual tool catalogs with retrieval off and on. A project instruction marker distinguishes Agent Mode from Chat and Minimal. No retrieval call is made. The fixture also exercises both help entry points, tab keys, return focus and narrow layouts. `agent-preset-edit-verify.mjs` checks keyboard scrolling of the named read-only source, forward and reverse focus order, touch targets, an immutable copy of Agent Mode, visual and TOML edits, rejection of invalid or stale work, explicit deletion, and default selection with the real Host and two registered devices. It reads each changed representation after the editor displays it and waits for the save before closing the editors. It checks hit targets for active buttons and focus and isolation during confirmation. Only explicit `--live` uses a real provider and requires its turn usage.
  - The dock checks cover adjacent tab spacing, inactive close controls,
    mouse hover, keyboard re-entry at the selected tab, touch scrolling
    and dropping between tabs in both directions without opening a pane.
  - Workbench interaction checks cover the turn outline across 200 turns
    with uneven heights. They check keyboard navigation, row identity, available
    space beside the reading width handle and clearance above the composer.
  - `child-chat-verify.mjs` verifies a delegated Agent in the side pane with a scripted provider. It checks the recorded child answer, a rating saved and retracted on its own Fact, an independent Session meter, a follow-up and targeted Turn cancellation. The parent’s closed panel reports its running child and clears the badge after cancellation. It verifies that the parent has no matching rating and that quoting preserves the parent draft without adding a parent message.
  - `ptc-verify.mjs` exercises an actual TypeScript coordinator through a private Host. It checks nested tool evidence and cancellation, compares first-output timing with recorded response fragments, and reopens the original request tools after a restart.
  - `sheet-verify.mjs` checks that a sheet with a stale saved result warns before
    selection, opens its warning from the formula bar, exposes the same description on the grid and preserves the
    displayed result on copy. Changing to a plain worksheet or opening
    delimited text clears the warning. Closing the preview restores file
    focus and retires the document frame. The fixture checks keyboard navigation
    of bottom tabs and merged ranges with explicit column widths.
  - `terminal-verify.mjs` and `sheet-verify.mjs` open their shared draft in the selected default workspace inside the test home. `terminal-verify.mjs` opens a terminal on a blank Session before any user message. It checks raw binary keyboard and clipboard input, visible IME preedit aligned with the cursor, visible HTTP links, scrollback search, and target and sandbox contrast in both themes. Closing Find restores the native input field and a Chinese text insertion must reach the original shell. After reload, the same tab must restore its PTY snapshot read-only. Shrinking the viewport preserves the Host grid until takeover. Only executing in the original shell after explicit takeover can produce the second marker. Renaming with an IME must not submit a pending candidate. The floating title opens an editor by keyboard, returns focus after cancellation or save and keeps the rename on docking. The full short name and the close control must both fit when the strip has room. Independent split shells receive their own input. Keyboard focus can move between both named tab panels without rewriting their status labels. The selected terminal’s close control must be directly clickable without scrolling its tab. Both streams must have exact byte cursors. Terminal operations make zero model requests.
  - `presented-files-verify.mjs` runs the native present tool, restarts the Host, and checks the recorded declaration against current text, image and missing-file previews in the active tab. The image check distinguishes the selected file from retained tabs, including a non-UTF-8 directory in the scripted Unix case. The restored turn must disclose its elapsed result, accessible step count and keyboard expansion while retaining focus. External edits to the open text and image must each appear without a second click. Removing a file reports the missing path and leaves Retry without a local launch target. Its opt-in `--live` path uses the explicitly configured live model and limits and checks that the isolated mock received zero requests.
  - `file-actions-verify.mjs` checks the empty workbench against Host document capability with one capability read and no app discovery across Settings opens. Before file actions it discovers a human-invocable project skill through slash completion and checks root completion, keyboard and touch folder navigation, quoted Unicode paths within an existing draft and focus against the same real workspace. It checks ordered character highlights, hidden and ignored results, literal exclusions, focus return and writes only after an edit. It checks the compact creation toolbar, demand-loaded viewer, in-place theme changes without rereads, watched and empty files, reuse across dedicated document tabs, drag of a watched preview, deferred reload on hidden invalidation and disposal on close, and nested file actions against an isolated local workspace. Before renaming a file, it verifies the downloaded bytes and the suggested Unicode file name. The Markdown document loads a parent-relative workspace image and falls back to text for missing or external images. Static Safe reads no linked files. HTML Preview reads each local script and stylesheet once, preserves the order of inline and workspace styles and shares the resulting bundle with Source. Linked JavaScript can be read as source and executes only in the explicitly selected nested Preview sandbox. Returning to Static Safe discards authored links. At 390 px it checks the retained navigator, preview controls, static HTML, exact source and iframe disposal on close. It runs Chromium by default or Firefox with `RSI_WEB_BROWSER=firefox`.
  - `sheet-verify.mjs` opens generated XLSX, XLS, CSV and TSV files in the mounted Files inspector using a paired Host and Web build. It checks that each pane fetches only the worker scripts needed by the chosen formats. Sequential workbooks reuse one layout worker. Closing Files releases it while a retained TSV stays interactive. Other checks cover the served preview policy, keyboard selection across a resize to 390 px, copy, visible worksheets, cell reuse on small scrolls, final-column geometry, touch zoom and localized errors.
  - `job-roster-verify.mjs` submits a background shell job through the composer and opens its output from the session header. A paired device observes completion and reads retained output after the fixture releases the process. With `--stop`, a locally launched owner keeps the expanded output when resizing to a phone, closes Tasks, reopens it from the active count and stops the job. Copy on the open output and the other touch targets remain at least 44 pixels in each dimension. Both paths check the finished outcome and the disappearance of the active count. With `--foreground`, first open the running shell call within its program, close and reopen its live output, then check the final command result after settlement.
  - Review regression coverage includes a long code line alongside ordinary
    syntax and closing the pane with a document highlight owned elsewhere.
    Find checks include a saved Desktop binding, focus from the active
    toolbar, two independent readers, HTML Source in the isolated frame,
    and touch access to plain text search and wrapping at handset widths.
    The paged comparison checks line numbers on both sides, long
    replacements and direct access to the last page without revisiting
    earlier source lines. Check added and removed line number contrast
    on both themes. Count the mounted headers and text blocks in the
    Unified pane for a continuous addition and a page of one-line
    fragments. The
    pager is exercised after scrolling to the bottom of a long page.
    The two split columns follow scrolling in either direction. A long
    line can move past the shorter side's limit without displacing
    later hunks or pulling the reader back.
  - The workbench regression checks duplicate workspace titles, path and title
    search, keyboard and touch selection, and switching back to unsent drafts.
    Pressing a file and releasing elsewhere leaves its bytes unread and
    its path unwatched. Selecting a file twice during one read must display its contents with
    one request. Repeated selection of a cached file must update the
    viewer title once. A failed read must be retryable from the navigator.
    When an XLS frame times out and Files closes, Retry must load the
    parser again while reusing the still watched workbook bytes.
    Synthetic streaming replies exercise blank reasoning, completed preview
    lines, keyboard disclosure, corrected content and focus through settlement
    on narrow and wide screens. Measure the fixed preset label at conversation
    column widths of 540 and 541 CSS pixels after the sidebar has resized.
    A delayed default preset change tests radio
    focus, help and source access, and a conflicting response while the
    source reader remains open. For Settings tabs, check the computed CSS
    gap and the separation at painted pixel boundaries. The center of
    each gap inside the viewport must be outside both hit targets.
    Delay the Plugins import across a switch to Automation tasks. A late
    response must leave the new panel and focus alone. Reopening loaded
    panels mounts them during the opening action. A failed panel import
    restores the conversation, reports the failure and returns focus.
    An initially empty group must follow a later row through text,
    removal, child content and unload while an earlier row stays empty.
  - `navigation-verify.mjs` browses a real local directory from the workspace picker, recovers from a missing path and returns from a child directory. A long Chinese name must remain selectable beside its siblings and wrap inside the list on a narrow screen. It creates 62 shared blanks and imports three completed conversations in isolated workspaces. One navigation observation must supply the first 64 rows without a separate query. Inactive blanks stay out of the sidebar. The sidebar must load the next page, focus the older conversation and attach it without a model request. Count only the selected workspace's JSON observation stream by mux ID, with one initial snapshot and no fallback read.
  - `archive-verify.mjs` exercises row-menu rename, pin, unpin, cancellation, stop-and-archive, inline sidebar search, restore and Undo through a local Host on desktop and touch viewports. With an empty query, the archived Session appears in All conversations and disappears in Hide archived. Archived only finds it by both title and message content. Unarchive from the matching excerpt restores it to Hide archived. A pin set in a workspace group stays visible and can be removed from the flat list. Both groupings keep their row icons centered. Touch exposes Archive through the row menu beside the pinned icon, and desktop also offers the inline Archive action. Each title and action has a separate touch target of at least 44 pixels. A long linked reminder name wraps inside the desktop hover card and both archive dialogs with credentials masked. Cancellation leaves it active. Both Workspace and Session confirmation hold delivery. Undo on the Session restores the conversation and original rule. The Workspace confirmation reports the committed count and offers no single-session Undo. A separately paired device checks that it can edit a flat-list pin and that the Host's archive capability governs the sidebar action, context menu and shortcut. Linux Web starts without an archive binding. The fixture opens the shortcut editor from the sidebar footer and assigns a supported chord in each isolated context. This setup works while the initial shortcut read is pending.
    Open an archived conversation on desktop and touch, read the transcript
    and retain the draft through Unarchive. A separately paired reader must
    observe another client's archive and restore while a queue is paused.
    The reader cannot stop the Turn by button or Escape and can withdraw
    its own queued input. Neither Send nor Resume may consume input during
    the archive. Drag an independent Session into the inspector on two
    clients and check Stop permissions, archive and restore for that target
    without changing either primary selection or any draft.
  - `market-verify.mjs` serves locally signed repositories to Discover.
    It checks the empty catalog's single action, keyboard access to source
    setup, and direct Add from My plugins before any repository request.
    The workbench regression fixture checks a failed catalog read, visible
    retry, and focus after recovery. The signed repository tests also cover
    explicit discovery, saved sources, owner access, local search, superseded
    or altered reviews, tampered content, dependency admission and exact
    removal. Identical package names at two sources have distinct bytes.
    The test changes the viewed source while an installation is blocked,
    detaches the client and checks the final generation on reconnect.
    A second paused transfer covers explicit cancellation.
    The plugin header keeps Back visible without hover. At narrow touch
    widths, check that the tabs and split actions remain reachable before
    opening Discover.
  - `connector-verify.mjs` hosts an isolated OAuth authorization server.
    Create the HTTP connector using its managed editor API and retain the
    Host-assigned credential reference. Refresh tools against the saved
    server with unsaved changes present. Keep draft selections, account
    focus and the editor intact, including when the list switch changes.
    Exercise the explicit HTTP list refresh against the loopback server.
    A pending activation must retry the named server without resaving,
    rereading the list or replacing an unsaved draft. The command retry
    warns that the Host runs the current saved configuration even if the
    details have changed. Cancelling restores focus without a refresh.
    Disable a server during a connection test. A late success cannot add
    tools, overwrite the save status or enable another test.
    Moving keyboard focus past Connectors preserves authorization. Account
    controls respect focus moved during a request.
    Collapsing the account, selecting another page or editing the server closes the pending callback. Two browsers exercise initiation, PKCE, callback binding, cancellation, device and grant revocation, credential removal and reopening. Callback parameters and authorization links stay out of evidence.
  - `workspace-plugins-verify.mjs` observes Workspace registration and editing across two independently registered browsers without a reload. Both open a declarative plugin. Approving and disabling it in one browser must update the other's open inventory. Opening management reads the local files. Observer updates after approval, enable and disable need no extra list calls. Disabling a focused plugin returns focus to the composer. A retained action must leave the current draft intact.
  - `settings-module-verify.mjs` installs a portable Web module into an isolated Host. It checks the module and ABI in the device login response. The real Node peer handles transport heartbeats, a public HTTP query and a cursor-bound observation over the browser Mux. The query verifies early stream closure in the same generation. The paired device cannot invoke a mutation or open the Host settings file. In both locales it opens the module's Settings page, checks its contributed heading and close label and restores the defaults. It activates footer and More menu actions by keyboard and edits a root dialog across a viewport change. The module opens the editor from the bottom row and verifies that the compact drawer isolates that row from keyboard input. It checks the automatic rail at 1,023 CSS pixels and the expanded sidebar at 1,024 pixels, then replaces the Settings launcher in both layouts.
    The browser interaction check mounts a scalar settings form through
    the scoped renderer context. Use fractional bounds for an integer field
    and dispatch edits during the renderer's abort notification and after
    removal. Only valid edits from a live owner may reach its callback.
  - `provider-edit-verify.mjs` opens one provider in two registered editors and exercises named key storage and removal against the isolated Host. A third authenticated device without configuration access reads redacted statuses but cannot change either key. One editor commits a change and the other refreshes and tries to submit a stale draft. The committed configuration must remain intact. Saving a new default in the
    provider editor must preserve the active session's model and revision.
    Remove that default from the catalog. Its saved route must remain
    visible as unavailable until the user clears it and its effort in one
    revision, without changing the active Session or another override.
    An intervening edit from the first device must survive the second
    device's stale reset and its subsequent keyboard reset. The Model
    selector must retain keyboard focus. Check that a delayed auxiliary
    save restores the input unless the user moved focus. A stale task
    override must lead to Reload.
    The browser interaction check covers an empty catalog and
    a saved effort the current model no longer supports.
    The browser interaction check also tries a malformed paste before both
    discovery and save. Both actions must focus the invalid key field without
    sending the key or deployment. Saved and pending key masks stay the same size.
    The browser interaction check refreshes the catalog while a provider
    input has a selection. New display names and reasoning levels must reach
    the default controls without replacing the focused editor. Refresh the
    provider page at the same revision and verify focus and selection.
    Changing key availability must update the badge and provider card
    contribution while leaving the editor mounted. A configured status
    without provenance must leave that slot unknown.
    A cancelled deletion cannot dismiss another dialog or send any writes.
    A stale deletion from a separate granted device leaves a stored named
    key intact. A current deletion clears only an exclusive stored key.
    Revoking access during a provider save retires the provider cards and
    blocks follow-up key and default writes while preserving the save receipt.
    A replacement reply naming another credential slot at the expected
    revision must leave the outcome unknown and send no dependent writes.
    A valid reply arriving after a newer provider read keeps its confirmed
    receipt without displacing that revision or triggering another write.
    Revoking an authorized editor's grant while a confirmation is open
    closes it on refusal and retires the cached provider details.
    The fixture reads back explicit model overrides and an image-only
    deployment, then checks that deleting a model drops its overrides.
    It also covers custom named Responses and compatible Chat routes with
    editable request paths, per-model image input, a keyboard-operated
    reasoning switch that remains legible in forced colors, a 255-character
    reasoning API value that survives reopening, ordered reasoning levels
    with configurable Off API values (blank protocol disable versus literal
    `off`), DeepSeek's fixed protocol mapping, deployment retry policy modes
    (inherited, disabled and custom with exact codes and a regeneration notice), renaming and
    deleting models with override cleanup, and Host restart persistence across
    an isolated local provider.
    A retry error reveals the draft after Advanced settings was collapsed.
    Renaming a model without opening Advanced settings preserves the saved
    retry policy. The browser fixture checks the same controls and draft
    through repeated expansion.
    It checks deployment name bounds, suggested key isolation and a change
    of provider family that retains the edited deployment and focus on a
    deployment name containing a quotation mark.
    A subsequent session must open on the chosen default.
  - `provider-discovery-verify.mjs` starts with an empty Host, opens Models from the welcome dialog and uses a loopback model list to check search, exact limits, manual edits, lazy model-option and retry controls at touch widths without horizontal overflow, stale replies, an empty response and isolation between provider editors.
    Check the API key input's text inset on both sides before typing.
    On first setup, switch between the default key, an empty slot and a
    stored named key. Verify that the Fetch action follows the active
    slot and distinguishes a draft key from whitespace without requesting
    a listing.
    Keep a dismissed picker's Update list control. Activating it must leave
    the current editor and a newly added blank row intact.
    The browser regression advances the provider revision during a pending
    listing. The rebuilt mode selector must unlock when that request settles.
    A duplicate model ID must leave the draft open and allow a clean retry
    without presenting conflicting checkboxes.
  - `provider-quota-verify.mjs` exercises a local HTTP 402 turn, the quota notice and dismissal. It checks that one redacted status request covers the distinct credential slots, then checks explicit account reads, stale deployments, unsuccessful reads and exact reported zero with an isolated server. Passing `--live` and the explicit live fixture environment instead requests a saved DeepSeek balance. Only the status is retained in live evidence.
    The browser regression checks an invalid sufficiency flag and a
    subsequent valid negative balance in both languages.
  - `export-verify.mjs`: Authenticated `session/export/2/stream` conversation export downloads.
  - `automation-verify.mjs` runs the [same authorization and attempt checks](../desktop-product/README.md) in Chromium on Linux. Set `RSI_AUTOMATION_WEB_SEED`, `RSI_AUTOMATION_GRANT_PROBE` and `RSI_AUTOMATION_WEB_REPORT` to a fresh private seed, the Local helper and a new report directory. A second Device stays excluded after the grant. The result covers authenticated API calls and image decode.
  - `ssh-targets.mjs` runs against an isolated loopback OpenSSH server with temporary keys. After checking operator grants and reconnecting the helper, it selects a connected target by name in the workspace picker and verifies that the sidebar and Environment show its caption while retaining the target id. It compares the preview and download bytes under the same Session and SSH target. It checks ordered SSH folder results for directories, a regular file, a missing path and a symlink, then adds a second folder and confirms the server kept the updated list. An independent paired browser must retain the same local workspace while being denied the remote workspace, preview and download. An inactive unpublished draft must leave Search on revocation and remain recoverable by New Session after restoration. Revoking Use must remove the remote workspace and Session from the open sidebar and Search, close its preview and deny fresh calls against the Session. Restoring Use must restore the heading without reloading the page or re-registering the workspace. Its unsent text must stay private until the operator explicitly reopens that Session. The live navigation page must drop the remote Session on Use revocation and restore it when the caller regains the grant. After restoration, local and docked SSH conversations must display their own plots for the same relative Markdown path. The test compares the decoded dimensions of both images in one window. The [OpenSSH fixture requirements](../../../crates/rsi-ssh/client/README.md) apply. Supply the native musl helper in `RSI_TEST_HELPER_BIN` and the full CLI's `profile-leaf-probe` example in `RSI_PROFILE_PROBE`. For a same-user loopback target, teardown removes the temporary Service's private helper cache after shutdown.
- PTC verification supplies an explicit `RSI_TEST_NODE` and an allowlisted
  environment. Windows passes the operating system's `SystemRoot`.
  The product owns execution and process cleanup. The scripted provider
  requires no model key.
  The live conversation check reads the operator's messages through `session/history`.

The chat import check uses a synthetic version 3 ZIP with a branched conversation,
a long answer, filtered and unfinished text and an unreadable entry. It checks
workspace registration, history and restart, duplicate imports, cancellation
and the paired device boundary without a real export or model account.
After restart it opens a 160-turn history, checks that the outline requests
no previews on mount and uses Home and Enter to read and reveal its first turn.
With the same explicit live settings as the other product probes,
`chat-import-verify.mjs --live` also submits one prompt about the synthetic
history after restart. It checks a marker known only from the archived
answer and a durable native model settlement. It uses no real user archive.

The pairing probe reconnects the owner's actual transport with the
section open and checks the current connection time and observation count.
It uses simultaneous tabs under one paired credential, checks presence
until the last socket closes and after reconnection, checks
that status changes preserve the owner's confirmation focus and counts
pairing calls separately from the anonymous claimant's HTTP exchanges.
