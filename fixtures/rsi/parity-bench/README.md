# Paired workbench benchmarks

## Release evidence

Run `--agent-mode` alone or as part of `--all`. Each fresh home uses
the default mode. A scripted provider requests an SDK file read on the
first program launch, a write and read in the same Session, and a shell
job. The run requires successful nested calls, the written bytes and a
job that survives coordinator settlement. The fixture then signals the
job with a file and checks its output. Both products must use the same
browser and approval sequence.
The four intervals run from issuing a call to receiving its result at the
provider. They include any approval and foreground wait. A single pair
characterizes behavior and records elapsed times without a speed verdict.

The direct-call scale workloads select Legacy explicitly. Mixed catalogs
dispatch each operation by its own exposed binding. A missing nested settlement or an unknown tool fails the workload.
Synthetic transcript captures measure rendering only. Auto review requires
explicit activation and its own end-to-end run.

[Scope](scope-manifest.json) fixes the compared revision and partitions every
tracked client package by responsibility. The fixture checks this partition
against the commit tree before launching the pair. Only the official artwork
is excluded from the brand package. [Visual contract](visual-contract.json)
defines the required surfaces, ordered pairs of visible components and mask
selectors. The Session component includes the title, leading status and trailing
actions. The search result includes its heading and matching excerpt after
the first stream settles. Each screenshot must pass both full-view and component-interior
RGB comparison. Compare corresponding edges relative to viewport dimensions.
Missing components, reordered identities, mask unions above 5% of the viewport,
or any difference above 3% fail. Static captures use sRGB, a shared font
environment, one fixed display time per pair, hidden carets and disabled animation.
Linux release captures pin the default and Simplified Chinese sans serif families
through Chromium and retain each product’s explicit font stack.
The pair shares a wall-clock origin. For each top-level static workbench,
local calendar fields of events recorded between that origin and capture
also read from that instant. This covers explicit Host timestamps as well
as the browser's current time. Epoch values, ISO timestamps, scheduled future
times, earlier history, child frames and actual elapsed durations stay intact.
Exercise motion, input composition and reconnection separately with live time.

For release evidence use `--ceremony-only --release-binary PATH` with the
ordinary executable alongside the counter build supplied by `--binary`.
Default release and counter paths follow the two target directories.
`--all` checks the sibling `ceremony.json` (or `--ceremony-report FILE`)
for matching revision, ordinary executable and Web asset SHA-256 identities.
Missing, stale or inconsistent evidence is a build-input failure. A matching
report with a measured regression or incomplete coverage still allows the
independent workload and visual measurements to run. Its failure remains
part of the overall verdict. The instrumented executable has its own
digest since instrumentation changes the executable. Both reports must refer
to the same inputs. Single-workload diagnostics are independent of this pair.

The [suite](suite.py) owns thresholds. For a measured floor use the median
blank and noise equal to the larger of the inclusive interquartile range and
median absolute deviation. With different engines use their respective
floors. A reference residual at or below three times its noise fails as
`measurement_unstable`. The native residual must meet its absolute ceiling
and either fit within its measured noise or meet the speed or memory ratio.
Raw samples and signed residuals remain visible. A missing or invalid sample
cannot establish a pass. Pair each repeated interaction with its own
blank sample in the same round. The blank measures the browser, transport
and automation needed to reach the same endpoint. Application storage,
rendering and protocol processing stay in the product measurement.

Run `python fixtures/rsi/parity-bench/run.py` from either platform with Node
and the browser dependencies installed for the Web product fixture. The runner
reads both checkout revisions and checks the reference client build record
before launching either product. If a checkout or build is unavailable,
`--all` and `--ceremony-only` still emit a failed build-input report and exit
unsuccessfully. A missing native revision appears as `null`. Rebuild the
reference after updating its source. Set
`RSI_PLAYWRIGHT_EXECUTABLE_PATH` to select an installed Chromium executable.
Use `--output FILE` to keep the JSON measurements. A measured ratio below the
plan target returns a failing exit status.
Use `--reference PATH` for a native-filesystem build. When the repository's
reference checkout is present, the alternate build must use the same commit.
Native shell launches select the fixture's [personal home](../../../crates/rsi/core/docs/launch.md).
Start the idle shell directly with an empty XDG configuration directory
inside that home. The launcher and its resident Host use the same built-in
defaults on first use. The fixture must not initialize a launch document or
exclude configuration written by the product from the allocation total.
Both products resolve the default workspace beneath the scratch Documents
directory. Neither may use an existing workspace in the operator's account.
Web and Electron opt out of reference product analytics and feedback uploads
in the child environment before startup. The opt-out applies to every
workload, including cold launches. Do not change account settings or create
a preferences file for this. Measurements describe these isolated launches.
For Web and Desktop, send each prepared seed once. If the reference clears
its initial draft before Send becomes available, restore only the unsent
text. Once clicked, wait for the expected reply even if the editor becomes
empty. Subsequent turns use a single fill and send.
Single-workspace scenarios stage files there and use the initial selection.
They must not register another directory and reload the native page. Deliberate
cross-workspace checks register additional roots separately.
Shell navigation failures report the timeout or network error without the launch
URL. The visual runner keeps the product and view on capture errors, including
when the browser exits during that view. Failure reports omit page content and
launch details. Only completed views are captured.

The runner owns the reference checkout location. The process launcher owns
the external process environment, launch announcement, named bundles
and profile configuration. Those two
fixture entry points may name the compared product. The product and shared
measurement helpers remain subject to the external-coupling check.

Use the ordinary release executable for `--all --binary PATH --assets DIRECTORY`.
Run workloads sequentially on the current platform. Each visual surface and
workload uses its own capture directory under `--screenshots`. The JSON report
retains each result or failure and the missing visual surfaces. A failed
measurement, unavailable dependency or missing surface fails this suite.

Use `--ceremony-only --binary PROBE --assets DIRECTORY` for the independent
[operation comparison](ceremony-spec.md). It runs browser operations,
conversation scale, session scale, file preview and terminal throughput once
per product. The report covers nine numbered lifecycles and the terminal
interval. An unknown or regressed count fails this suite. Both suites must
pass for acceptance. The runner checks the executable's version marker
before starting either mode. Individual timings have no instrumented pass.

`--shell-visual conversation` sends one deterministic fixture turn and reopens
that same saved session in each fresh browser context. Both products must
show the completed reply, permission mode, usage and context meter before
capture or before opening another surface in that conversation. Restoring
the text alone can leave the composer in its loading layout.
Panel captures require the environment section. Terminal captures require
the same live shell output and prompt on both sides. Wait for the first
visible shell output on POSIX or the prompt on Windows before sending
the command. A mounted grid can still be waiting for its PTY attachment.
Set a temporary prompt and clear
the screen in the shell before printing the marker. Verify the two
visible lines so a local username, machine or workspace path in a startup
banner cannot enter a capture. Keep the entire terminal in the pixel comparison.
After capturing both themes, close the terminal tab through the product UI and
wait for the tab to detach before leaving the context. The next view must be
able to open a fresh shell in that same session.
Preview captures require the exact text
of the shared workspace fixture. A missing action or a different saved reply
fails the measurement. These are product UI checks against isolated local
providers. Live provider acceptance runs separately.

`agent-team` enables collaboration through the model menu, requests one
shared task and verifies its subject in the restored panel. `deliverables`
uses the presentation tool for the seeded file and checks the restored card
before opening its text preview. Both providers use the same tool arguments,
completion text and reported token counts for each paired visual turn. Both
report an explicit zero for cached input on these scripted turns. Missing
tools, repeated calls or absent task and file projections fail the capture.
`command-execution-block` opens the shell result inside its Program group
when present. Both output markers must appear in the terminal output itself
before capture. The command text also contains them.
`todo-and-plan` submits a single checklist with three distinct states,
enters plan mode with `/plan` and expands the saved checklist. Every view
must restore the same three tasks and an active plan mode control without
an extra provider turn. `trajectory` switches the restored session from
Chat to Trajectory and requires the original prompt inside its record table.
`sidebar-guide` opens the right pane of that conversation and requires
the workspace file and terminal actions on Start without launching either.
`subagent-sidechat` delegates the same task through each product's local
spawn tool. The same child reply and a writable follow-up field must appear
beside the restored parent. Completion notifications may prompt the parent.
Each view reuses the original child and the provider must handle just one
delegation and one child prompt. For `subagent-split-tabs` both providers
release their two child answers once the parent's initial tool review is
visible and generation has stopped. Each child must receive its prompt
exactly once. Both answers and writable composers must be available side by
side, or in succession on a compact display. Any subsequent parent turns
are the product's own response to child completion.

The `--shell-visual schedule` capture opens the reminder workspace through the
sidebar and waits for its search field and settled catalog content in each
product. The full 24-view matrix includes this surface.

The same matrix covers `models-settings`, `plugins`, `discover`, `connectors`,
`settings-agent-loop`, `settings-subagent`, `settings-shell`, `settings-web-search`
and `remote-pairing`. `models-settings` opens Settings and switches to the Models
section before capturing the provider overview. The four `settings-*` plugin
surfaces open the installed plugin inventory, select the corresponding built-in
settings entry, and wait for its initial loading indicator to clear before capture.
Web search requires a visible provider selector. On the native side,
Exa and DeepSeek Search must both be available in that selector. Check
a fresh native home for disabled search and closed credential editors.
The paired layout disables the reference web-deepseek-api plugin and
selects HTTP fetch. An empty search selector alone chooses Automatic and
can still show the official account billing panel. Billing is outside the
compared controls. The native default checks use an unmodified fresh home.
`narrow-rail-1024` captures the
idle workbench across `1024×768` and `1023×768` at both densities, locales and
themes to compare both sides of the sidebar rail breakpoint. `diff-review`
applies one workspace file edit in a Git-backed fixture workspace and captures
the unified review pane. `sidebar-browser` enables the Web sidebar browser tab
on both sides and loads the same loopback HTML page URL so both address bars
and frames render identical content without redactions. `approval-and-questions`
opens an interactive user-question card on a held turn and captures the pending
card from its header through the last action in each context. `file-preview`
compares the complete open document, including its header and body.
`history-search` opens sidebar session search
on the saved conversation and waits for the matching result row before capture.
Start each settings or plugin surface with a fresh Home. Open the installed
inventory and wait for usable built-in settings. On the reference, enable
an optional feature with its keyboard switch only if it is off. Compare the
first usable view, including differences in which catalog entries and controls
ship. On Web search and fetch, compare the search provider selector on
both sides. Wait for the native Host to offer its search provider, even
when the selected value remains Off. Capture Discover before starting
source setup. For Connectors wait for
the native Add HTTP server action and the reference Add MCP server action in
the Connectors group. The reference opens package details on activation.
After enabling Connectors, reopen the inventory from the same signed-in
workbench before capturing the list. Leave both add actions unopened.
No package is installed or account linked.

For pairing, open the owner's settings before creating any invitation.
Reuse the first authenticated browser's cookies and IndexedDB profile in
memory across viewport changes on both sides. Require a single current
reference device so a new context cannot add a signed-out row to every
subsequent capture. Local storage stays fresh for locale and theme selection.
The reference renders a private access link even on a loopback listener.
Cover the link inside the browser before capture and omit failure screenshots
and page details for this surface. Redacted pixels remain in the denominator
and count as changed for the gate. Report their count and the lower bound
separately. An interval spanning 3% cannot establish a pass.

The credential workload runs both matchers synchronously inside one browser
document on the same deterministic 5,000 messages. For release runs, the
browser loads the type-erased credential modules from the supplied Web
bundle's linked source map. The fixture resolves the shell's relative
`sourceMappingURL` and checks the digest in that name before loading source.
This isolates the matcher without building a
second client from the working tree. Standalone diagnostics without assets
use those modules from the current checkout. Before timing it
compares every match offset and display string. The reported median uses
alternating measurement order after warm-up. Each product supplies nine positive,
finite samples. A missing or invalid sample fails the timing result. This measures matching only.
Rendering, clipboard interaction and provider calls have separate checks.

The `--shell` workload starts each product in its own fresh
[fixture home](../product_home.py) using the selected native release binary
and Web assets. It samples the resident browser
and host process trees after both shells show their default workspace and
the New Session button becomes actionable. Dismiss each product’s first-use
dialog on the unconfigured shell before checking actionability. This also
applies to static captures and the cold boot workload. Leave the idle view open. Windows reads
private working sets from PerfProc. A Windows descendant must have started at
or after its live parent in the same snapshot, since Windows reuses process IDs.
Linux sums process PSS from smaps_rollup.
Each sample identifies the part of that total belonging to the browser and its
descendants, using the same process snapshot.
The report includes cold launch-to-shell latency and allocated regular-file
bytes in each product home, including the largest files by physical size.
Product paths keep the ordinary spelling of the temporary directory. On
Windows the fixture uses extended local drive paths for filesystem walks
and teardown so that deep session files contribute to byte and field counts
and are removed with the home. Measure allocation with metadata access only,
including live files that deny content reads. Both drivers use the
[Desktop fixture's home cleanup](../desktop-product/README.md).
A failed cleanup fails the run.
The browser profile and reference source tree are outside both homes. On
Windows and Linux both homes start with an existing Documents directory.
The supplied Linux XDG user-directory setting is excluded from product-owned disk usage. Set
`TMPDIR` to a directory on a disk-backed Linux
filesystem for storage measurements. Cold workflow, shell and storage runs record
the filesystem of the native binary, Web assets, reference build and temporary homes.
All four must use local disk-backed volumes of the same filesystem type. The report
gates `storage_passed` on physical allocated and logical home bytes staying at or
below the reference home on disk-backed storage, records the 500-byte inline-filesystem
floor (`within_500_byte_floor`) diagnostically, and reports
the memory and storage results separately. The executable digest identifies
the measured build independently of the native checkout revision recorded at
run time. This workload covers the idle Web shell. Its five whole-family
samples are spaced by 500 ms. The average and sampled peak must each
reach a 10× reference/native ratio for `full_family_passed`.

`--active-web-memory` collects the same five samples with a settled seed turn,
a second reply visibly streaming, and the same text file open in Preview.
The fixture holds that reply throughout sampling, then verifies its completion.
Memory baselines use the same loopback page as the workflow driver. It
mounts a three-column HTML grid with system fonts, a prompt, history and
preview controls, one WebSocket and a small script. Idle stops once the
controls are ready. Active opens the seed, finds it by title, sends the
corpus prompt and displays the exact file while the stream remains held.
It releases the stream after sampling. Preserve the blank screenshots
beside their matching product captures. Product assets and synthetic
allocations stay out of every blank.

Sample the complete family and preserve its raw verdict. A fresh Chromium
with the same launch options supplies the shared Web baseline. Desktop
measures each engine separately with the product's viewport, locale, theme
and density, using a blank WebKitGTK or WebView2 window and a blank Electron
window. Subtract the matching blank mean from each family mean and blank
peak from each sampled family peak. Both `blank_adjusted` results use the
[release criteria](#release-evidence) for memory. The entire Host remains
charged. A missing blank, a mismatched renderer or viewport, or an unstable
reference cannot pass. The Web browser-only diagnostic reports a mean
ratio when both browser ranges exceed the largest blank sample. An overlap
leaves that diagnostic indeterminate.
Memory collection runs separately from cold-workflow timing. The suite reports distinct
idle and active whole-family results for Web and Desktop.

`--idle-desktop-memory` opens the native WebKitGTK or WebView2 desktop and the
reference Electron development project with its prepared primary runtime. Linux
memory and workflow runs start each application under
[the same private display and session bus arrangement](../desktop-product/README.md).
Both show the selected default workspace and an empty composer at the same viewport,
language, resolved color scheme and display density. For both memory and workflow
measurements the Electron window must match the native client's CSS viewport
exactly. On fractional displays the fixture may move a window edge by one
logical pixel to resolve rounding. It sizes the real window in the main process
and waits for the renderer to confirm the dimensions before measuring memory
or selecting the saved conversation. The reference starts with the matching
appearance preference in its isolated Host configuration. The sampler includes the resident Host in both
families. Supply sibling core and desktop executables from the same build.
Locate the matching Host under the Electron main process, which can differ
from the launcher's process on Windows. Exercise child matching and memory
sampling on ready processes. The process sampler's `--identify-child`
mode prints just that unique PID for a shutdown check without sampling memory.

The disposable Electron profile disables remote configuration, limits browser
name resolution to loopback and leaves the development tools window closed.
This keeps live services and an extra renderer out of desktop workloads.
Count every process the application starts with this profile.

When the disposable Electron profile opens its welcome window, enter the
workspace through Add API Key and Set up later. Leave the input empty and
never open browser sign-in. An already configured fixture enters the same
workbench directly. For Simplified Chinese the reference locale preference
is `zh`. Its document reports `zh-CN`. The measured language must still
match the native document. Both Web and Desktop wait for the default workspace
label on the composer. Its placeholder can appear before restoration, so
leave the chooser closed even when the sidebar is hidden.
The Desktop workflow completes first use during its untimed seed.

In the disposable reference Desktop, closing a window can keep the Host
running. After measurement, request normal application quit. During teardown
the driver answers the English or Chinese quit confirmation at Electron's
dialog boundary, with or without an owning window. The message and ordered
button labels must match the same language. The reference still inspects
pending work and performs its own cleanup. Other dialogs retain their native
behavior. A simulated choice
provides no evidence about operating-system dialog interaction.

`--active-desktop-memory` measures those same families during the active Web
workload. Both windows must display the seed answer, second streaming reply and
identical file contents. Each provider must receive the seed and held prompts
in order exactly once. The report keeps each viewport, locale, renderer and
five samples. The fixture releases the reply after sampling and checks settlement.

Use `--shell-visual --binary PATH --assets DIRECTORY` with Python Pillow to
compare the idle workbench in both products. The runner captures Automatic,
English and Simplified Chinese at 1440×900 and 390×844, each at 1× and 2× density in light and dark
themes. Each pair uses the same Chromium executable and reduced motion. The
reference uses the fixture's temporary Documents directory. The fixture waits
for both products to show their default workspace before taking each capture.
Each pair records the displayed workspace labels. The
browser must render distinct Chinese glyphs in the composer's font. Install a
Simplified Chinese system font when running on a minimal Linux image. The
report counts pixels with any RGB difference outside the visible logo and
wordmark bounds. Every pair across all 36 required workbench surfaces must be
at or below 3% (`target_ratio: 0.03`). Use `--screenshots DIR`
to retain the original captures. The evaluator pairs captures by configuration.
Missing, duplicated or mislabeled views fail before pixel comparison.

Use `--shell-visual shortcuts` to open each product's keyboard shortcut dialog
with Ctrl+/ and compare it across the same matrix. Move the pointer off the
list before the keystroke so the preceding welcome or language action cannot
highlight different rows. Wait for the shortcut search box in the dialog so
an initial loading message cannot enter either image. The dialog capture includes
the backdrop and all visible controls. Brand masks apply outside the two dialog
bounds so a covered logo cannot mask differences in the controls.

Use `--shell-visual settings` to open Settings from the sidebar, including
from the drawer on phones. On both products wait for the language control
in the foreground dialog. The dialog can open before the initial section
loads. Compare that section and the surrounding dialog across the same
matrix. Compare the entire painted
language selector including its arrow. Coarse-pointer targets extend beyond
the visible control and are checked separately in Web interaction tests.
Dialog components in these
captures must be the actual foreground surface. The underlying drawer also
has a dialog role and must never stand in for Settings, Shortcuts or a
preset source. Models waits for both the provider and auxiliary controls.

Use `--shell-visual agent-presets` for the populated preset roster and
`--shell-visual preset-source` for the built-in Standard declaration.
Both paths use Settings navigation in each product. Source captures require
nonempty text and a keyboard-accessible return to the opening control.
The entire declaration and its surrounding dialog remain in comparison.
Writable copies and edits have independent product checks because the
reference viewer is read-only.

Use `--shell-visual sidebar-more` to unpin the scheduling panel and open More
in each product. Phone captures include the open drawer. The comparison
includes the entire popup and checks that it contains the hidden panel.

Use `--session-storage --binary PATH --assets DIRECTORY` to measure 45
submitted prompts in each product. Each CLI starts its Host and prints a local
launch link. Both browsers use the same prompt and reply text
with local streaming providers. The report records requests,
allocated file bytes before and after typing an unsent draft, live and
stopped storage, and SQLite columns in each managed home after clean shutdown.
The report counts non-shadow tables and virtual tables, including their hidden
columns. It lists shadow tables and allocated schema root pages separately.
Both profiles report the measured schema on each side, including zero columns
for a JSON backend. Keep the five-table, 18-column Session schema with no new
tables or columns. The earlier 41-column design budget remains visible.
Compare the **total** persistent fields on each side, adding that run's physical
columns, nested state, Session log and browser fields. Report every component
with its difference and comparison, including any local overrun. Only complete
measurements can pass. The independent startup, private draft, shared blank
and crash recovery checks apply to both profiles. Stopped home allocation
must fit the reference in both runs. The default sample also has a 60,000-byte
ceiling. Report that target separately for the extended sample.

Use `--session-storage-extended` with the same inputs to repeat all 45
prompts in fresh homes. After the last reply, resize the left sidebar on
both products. Reload to verify the preference. On native also save a
Session denial with the owner command and check the saved rule after
reopening. The reference's ordinary tool approvals only support one-time
answers. Charge native for the additional decision without seeding simulated
reference state. The report distinguishes this extra action from the common
work. Then both products create one recurring task on a 24-hour cadence,
request one immediate run in a fresh conversation and let its response finish.
After reloading the browser, check the same message and destination in the
task's history. Record the extra provider traffic separately from the 45
original prompts. Keep the rule and receipt through shutdown so the census
includes them. Each product also saves two local market authorities and
reads both catalogs through its Host. After reload check both sources
without contacting either publisher again. Charge native for its key pins
and rollback receipts. The reference Web profile ships with Custom plugin
indexes disabled. Enable its bundled plugin through the plugin manager.
Include the Settings patch and bundle selection for this action, and count
the native package resolution alongside the user settings. No package
selection changes on native. Do not add these
writes to the default or shared blank samples.

Use `--session-storage-populated` to exercise the same prompt corpus followed
by a Team task, a changed file, review in a saved dock, search and a delivered
schedule. Check the visible results and the exercised Session's saved
[dock layout](../../../apps/web/docs/persistence.md) before sampling each product. The native
catalog must be the sole managed database except for the rebuildable
`cache/rsiversi/history/v1/history.sqlite3` in this workload. Count both
products' search columns including shadow tables, as well as their allocation.
The reference caches a derived index at `cache/session-search/<64 hex digits>.sqlite`.
An extra durable database fails even if its schema is empty.

Use Python 3.14 for the standard Zstandard decoder. Each structured count
is the union of observed object field paths within each owning record family. Repeated
array elements share paths. Fixed positions of Session index tuples are separate
fields. This measures the exercised profile, not dormant schemas or all optional
features. Missing samples and unsupported stores are unknown and fail their check.

* After shutdown, count nested fields in durable state JSON, including the
  Session catalog's JSON columns and compressed index. Count product-written
  settings in addition to the domains. Exclude the supplied model selection,
  fixture startup configuration, credentials, lock files and executable caches.
* Count Session log fields separately, including header and control records.
  Read the native [Session format](../../../crates/rsi-agent/store-sqlite/README.md)
  and the reference JSON lines after decompression. Bound the entire open
  tail and read across frame boundaries before parsing each record, including
  records split within a UTF-8 sequence. Keep record counts alongside
  the distinct fields. Schema comparisons never substitute for byte measurements.
* Before closing the settled browser, count local storage keys, persistent
  cookies, IndexedDB records and origin-private JSON files with their nested
  fields. Other files, populated response caches or undecoded records leave
  this measure unknown. Report session storage and session cookies separately. Retain counts only, never keys, values, or
  a browser state export. No census runs during the timed navigation workloads.

The native turn loop also reports submit calls and subsequent attachment reads through
the last settled answer. Failed native runs capture the page before Host
shutdown and preserve the scenario error if cleanup also fails.
An independent shared-blank run starts each product in a fresh home and
settles one turn. It samples the prepared workspace, creates a shared blank,
and checks that its ID differs from the settled conversation. After the
allocation sample, the native fixture kills the Host, reconnects, and selects
the blank and the settled conversation by their recorded IDs. The native
allocated delta must fit both 110 bytes and the measured reference delta.
The separate homes keep that extra conversation out of the 45-turn result.

The native recovery check uses another private home outside the paired samples.
It records relative filenames, logical bytes and allocated bytes from input
configuration through shutdown. A first abrupt Host exit follows removal of the
default registration and revocation of a working Device. While both Workspace
and Session lists are still empty, initialization must return no registration
and the original Device must fail login. A second abrupt exit follows creation
of one shared blank in each of two different workspaces. Both must reopen by
their original IDs without a model request. Missing evidence fails the storage
check independently of the paired byte deltas.

During preparation the reference can
replace its initial draft as that session loads. The fixture restores an empty
draft before sending the first prompt once. Native state and reference session storage
are reported separately from each product's managed home total. The
native home total includes the fixture's provider Profile and the four
managed config, data, state and cache roots. The stopped state
subtotal includes the session database, compression logs, Base domains and
checkpoints. The report checks both the 60,000-byte ceiling and the
reference's allocated home total.

Use `--conversation-open --binary PATH --assets DIRECTORY` to open a saved
240-turn conversation. Both products receive the same prompts and replies
through their ordinary composers and local streaming providers. Restore a
discarded draft only before sending. Submit each prompt once, even when the
provider takes time to receive a request. Each sample
starts from a blank conversation in a reloaded workbench. The browser measures
from the sidebar row's click event to the first animation frame in which the
last answer's text intersects the viewport. The Host and browser process stay
running. The report compares the medians of seven opens against the 10×
feature target, reporting raw and bare-loopback-history-mount-floor-adjusted
(`blank_adjusted`) ratios, and records each sample separately. Provider calls during setup
include each product's own history maintenance. Opening history must issue zero
provider calls. The blank click fetches only the last answer over loopback
and displays it in an empty page. Both checks use the same text visibility
and hit test. No database, simulated metadata reads or product styles
contribute to the blank.

For both timed views each sample must leave the seeded conversation selected.
After the last sample the driver uses Chat's earlier-history action to reach
the first turn and returns to the latest reply. It checks the ordered text
and roles of all 240 user prompts and 240 replies through each product's
paged committed history for that same session. The reference's context injections and the native
context and system prompt notices are separate from human prompts. Ignore
only these notices when checking the ordered corpus. All user, model and
tool messages must still match. Both reads run outside timing and must not
trigger another provider request. A timing ratio alone cannot pass either
workload without the two complete histories.

Use `--trajectory-switch` with the same release inputs to measure switching
from Chat to Trajectory on the settled 240-turn corpus. Seven samples time
the tab's click event through the first animation frame with Trajectory
selected and a seeded message visible and hit-testable in its records. Both
products use the same viewport and sample points. Chat must show the last
answer before each switch. The switch must make zero provider requests.
The report retains the individual timings and compares raw and
in-page-tab-paint-floor-adjusted (`blank_adjusted`) medians against 10×.
The blank tab reveals one seeded row and uses the same frame and hit test.

Use `--cold-workflow` with the same release inputs to measure cold product
and browser launch, launch-link authentication, opening a saved conversation,
finding it by title, the first visible reply fragment, previewing a workspace
text file during that reply, and final settlement. Each sample starts from
a stopped product and a fresh browser process. One seeded conversation and
one preview file are prepared outside the timed interval in isolated homes.
For Web and Desktop the title search must activate a highlighted title in
the search results and restore selection of the saved row. A recent or
already selected row and a reply that was visible before searching cannot
prove that step. A local title match suffices without waiting for a
message-body index.
Both local providers hold the same reply open until the preview shows the
expected file contents. The runner records elapsed milestones, alternates
product order across three complete pairs and measures two endpoints from launch.
The first is visible settlement. The second is a durable acknowledgement for
the same session. Native reads the submitted prompt's completed terminal fact
within the Store watermark. The reference's authenticated archive preflight
flushes the live writer and reads the persisted session log before responding.
After timing, both products stop, restart and reopen the same conversation.
Its last prompt and complete reply must survive with no further model request.
For each pair, run one fresh Chromium against the same small loopback
child used by the Desktop workflow. Start timing at child creation and
include launch handoff, Chromium startup, HTML5 module and WebSocket
bootstrap, a held HTTP stream and Playwright dispatch through all seven
milestones. Record visible settlement and the subsequent HTTP
acknowledgement separately. Keep the raw milestones. At each endpoint
compare the shared driver median with one fiftieth of the corresponding
raw reference time and subtract it from both products' medians.
Apply the release residual rules at both endpoints. The
durability, ordering and disk checks apply independently. Operating-system file
caches are shared across runs.

Use `--desktop-workflow` to measure those two cold milestones separately
for the native Desktop and Electron. It uses the same corpus, three
alternating pairs, the 50× target at each endpoint, and a third launch
per sample to verify the saved conversation. Both application families
must stop between launches, including the resident Host. No time from
seeding, the stop or final readback counts towards the ratio. Report raw
full-family milestones alongside `blank_adjusted` ratios that subtract each
desktop engine's matching local child-host handoff, blank loopback HTML5
module + WebSocket + held HTTP stream window launch, and WebDriver/CDP
milestone step floor. Both `blank_adjusted` endpoints must reach 50×.
For each product sample run one fresh driver window against the same small
loopback child and record its view and screenshot. It contains only the
controls and text needed to dispatch and observe the workflow, with no app
assets, generated workload, persistence or simulated service dependencies.
Measure from child creation through visible settlement (`driver_settled`)
and through a single HTTP acknowledgement (`driver`). Subtract the median
of the matching endpoint for each engine. Preserve the three raw samples.
The blank WebKitGTK window uses WebKitWebDriver's MiniBrowser and Electron
uses a bare BrowserWindow. WebView2 uses the same leased Desktop executable
for both windows with a direct frontend handoff for the blank window. These
floors estimate driver and renderer cost. Shell, process launch and viewport
fitting costs can differ across engines.
Use the first native view as the target for each Electron workbench.
Require the same viewport, display density, locale and resolved theme.
Record time spent fitting the Electron window separately within the
observed launch interval. After search, the saved row must be selected and
the saved answer visible. Wait for the editable draft to contain the entire
held prompt and for Send to be available before clicking it once. A discarded
draft may be filled again before submission. The interval includes readiness.
Failure to finish either workflow fails `--all` independently.

Use `--browser-operations` with the same release inputs to count browser
API calls and [direct frame and credit operations](ceremony-spec.md)
between milestones. The first interval begins at initialization
of the authenticated workbench. After settlement, keep the driver's
durability acknowledgement in its own interval. Then request the same
workspace file with one `present` call. Require one matching card and the
post-tool reply, including after restart. Record this turn in its own
interval and check for exactly one tool request and one result without a
repeated model call on reopen. Open General settings,
select Dark from a light appearance and wait for a second authenticated
tab to follow the selection. Count that tab’s startup and its change
separately. Only then stop and restart both browser and product. Verify
the saved turn and the selected theme in a fresh browser context. Separate
intervals cover opening Settings, selecting the preference, reopening the
conversation and checking the restored selection. These extra
actions run only during operation measurement. Each diagnostic read resets
the current main document and samples its live child frames and dedicated workers
separately. In the operation-only pass, install the probe before a Blob
worker's body or a dedicated worker script served over HTTP. The latter
retains its original URL, response policy and relative imports. Timing runs
never intercept the script. A frame detached or worker closed since the previous read contributes
one `unknown` tail in its group, even when its whole lifetime fell between reads.
A live child that cannot be sampled also reports `unknown`. Reports contain counts
only, without URLs, arguments or results. Unavailable APIs are null.
Each realm checks one known call per available JSON, text, URI and Base64
operation before counting application calls. The isolated browser test also
calibrates digest input bytes for bounded views, verification calls and Web
Lock acquisitions. Digest bytes measure the supplied range, not its backing
allocation. Requests and acquisitions have separate counters. A refused
nonblocking request contributes only a request. A lock acquired after an
interval resets belongs to the interval in which its callback receives the
lock. These observations cannot establish contention time or native counts.
No instrumented run contributes an elapsed-time acceptance result.

This standalone browser diagnostic has no Host observations and cannot
supply a formal lifecycle total. The instrumented suite uses the same
actions with additional registration and coverage checks.

Use `--terminal-throughput --binary PATH --assets DIRECTORY` to measure live
interactive PTY-to-paint latency across deterministic `1 MiB` (`1,048,576 B`)
and `5 MiB` (`5,242,880 B`) ANSI, UTF-8, and CJK double-width streams in both
products. Each product runs an identical workspace-staged PTY emitter inside its
live interactive shell so OS shell prompts do not skew the rendered viewport.
Prepare the command with a single clipboard paste in each terminal. Time from
the Enter keydown through the rendered marker in each viewport.
Both `1 MiB` and `5 MiB` sub-modes are independently gated against the 10×
feature target (five timed samples after warm-up) and must produce identical
final visible screen lines across both products. After receiving `"quit"` (outside all timed bursts),
the staged PTY emitter writes `driver-timings.json` with per-sample in-driver
`stdout.write` durations (`WriteConsoleW` on Windows ConPTY or `write(1)` on
POSIX PTY), which `terminal_throughput.py` surfaces under `diagnostics`
(`driver_write_median_1mib_ms`, `driver_write_median_5mib_ms`,
`post_write_overhead_1mib_ms`, `post_write_overhead_5mib_ms`) strictly separate
from the formal `passed` gate.

Use `--file-preview --binary PATH --assets DIRECTORY` to measure paired
document-preview and diff rendering latency across independently gated
sub-modes (`unified_diff`, `split_diff`, `pdf`, `xlsx`, `csv`, `docx`, `pptx`,
`markdown`, `code`, `html` and `png`) against the same deterministic workspace.
The fixture measures from the captured click to a browser frame with the
expected content. It observes the opaque viewer from inside the test browser.
The two documents share a timestamp origin through `performance.timeOrigin`.
The product tab is in front for its samples and readbacks. Bring the minimum
renderer to the front only for its own sample, then return to the product.
Tab switches, automation round trips and subsequent content checks are outside
the interval.
Preview errors and loading notices cannot complete a sample. After the
first code rows appear, the native check counts actual CSS syntax ranges
inside that file and requires more than 100 plus the expected text. Both
products must offer an enabled Edit action on the local TypeScript file. This
check happens after timing and leaves the file unchanged.
Readback checks compare every cell on both worksheets and in the CSV, including empty
fields, using in-page selection and copy without the OS clipboard.
Both XLSX sheets specify 15 pt default row height. A visible first cell
is required, including drawn body text for the canvas-based reference.
The cell readback alone cannot certify a visible sheet.
The fixture compares the six document pages and two slides, static HTML and
all decoded image pixels. After timing, it reopens each measured PDF and
checks the rendered canvas and text of all 900 pages. It compares text
in page order, ignoring whitespace and generated list markers, without
claiming identical font layout or rasterization.
Before timing, both workspaces need the same file changes. RSI's patch or
PowerShell tool must write the exact new card contents. On the reference
side the fixture edits the card only after a successful result for the
requested read. Both providers apply the large source change during that
turn. These setup tools differ and their execution time is excluded.
Review opens once after the tool turn. The benchmark waits
for the expected change without issuing repeated refresh actions.
Diff timing ends when the last page is present. For a paged view the
browser advances through the visible next-page control once per frame.
The reference mounts its whole comparison at once. The first visible page
is reported separately and cannot stand in for completion. This measures
the UI work to make the whole patch available, excluding human reading
and scrolling time. After timing, the fixture compares the ordered line
numbers and text of the whole patch in both views, including adjacent
old/new pairing and empty sides. The browser expands each visible block
back into rows. A coarse whole-file replacement or truncated patch fails work
equivalence. A mismatch between the displayed gutter and the number of
source lines or between nonempty split sides fails the sample. It resets the page before reopening.
Each sub-mode records five timed samples after warm-up, verifies rendered
work-equivalence assertions, and reports raw medians alongside
floor-adjusted `10×` ratios that must independently pass. A second
Chromium page, isolated from each product, measures a blank immediately
after each sample. Both products use one real click and one uncached
loopback read of the corresponding fixture. The blank mounts a small text
sample for the diff and inline cases, sends the HTML bytes once to an
opaque frame or decodes the PNG Blob. Only the actual viewers parse
documents. Each sub-mode keeps its own five untrimmed paired samples.
The clock stops in the browser when the target has layout. The native
frame observes the parent’s file message from document creation. The
renderer can accept a file before its own HTML finishes parsing. Receipt
alone cannot stop the clock. The selected HTML child must have finished
loading and have visible width. The floor excludes artificial delays,
additional reads and product-specific setup.
A separate instrumented pass observes the workspace directory tree and
file-read interaction (Lifecycle 6).

During native scale setup, submit each turn once and call
[Session wait-idle](../../../crates/rsi/session-api/README.md) before reading
its terminal outcome. Idle alone cannot prove success. Use one worker for a
shared conversation or any run where submission order determines recency.
Independent search seeds may run concurrently before the last five.

Use `--conversation-scale --binary PATH --assets DIRECTORY` to measure large
conversation process folding and high-volume live streaming across four
independently gated sub-modes (`fold_compact`, `fold_standard`, `fold_verbose`,
and `stream_100k`) in both products. The folding workload uses a deterministic
200-turn, `>= 500,000`-character corpus. Each turn contains the same prompt,
first reasoning, file read, result, second reasoning and final answer. Count
the characters of the verified contents only. Match the current user request
when choosing the response. A summary request quoting earlier prompts gets
text, never a new read. Keep these setup calls separate from the two model
calls per seeded turn. When the scan splits a tool call and its result,
follow the [Session pairing rule](../../../crates/rsi/session-protocol/README.md)
using the exact turn and effect. An unpaired result fails verification.
Before timing, check all 200
turns in order and expand the first and last process entries to check their
reasoning and tool evidence. A boundary marker in a prompt alone is
insufficient. As with saved Chat history, wait for the loaded range to advance
after each earlier-history action. An in-progress button label cannot prove
exhaustion.

Open the native session panel or reference Settings through the visible
controls. Time each mode switch (`Compact`, `Standard`, `Verbose`) from click
until the selected control is hit-testable and the first turn has laid out
the new mode in the viewport. The reference modal covers the transcript, so
check transcript actions with the controls closed, outside timing. Check all
mounted process rows separately from timing. Verbose shows the process
steps and leaves individual reasoning disclosures under user control. Close
the fold chooser before opening a clean streaming session with New Session.
Leave the session panel docked on both sides. Verify its Environment section
is visible after the warmup and after the last measured reply.
Wait for the blank view before sending the warmup. Before timing or sampling
counters, verify the selected session differs from the folding session and
its committed conversation contains only the warmup and acknowledgement.
Each streamed reply contains `100,000` characters of deterministic structured
Markdown delivered over loopback HTTP SSE (`TCP_NODELAY`). Both timers sample at animation frames.
Streaming ends when the final marker is laid out, the stop control is gone
and the response has left its streaming state. Check the current reply after
timing and after each instrumented run. All visible Markdown text must
match the source in order after normalizing layout whitespace, and the current
reply must contain exactly one code block with the complete original code.
Timers retain the observed duration, including zero when an operation resolves
within the clock resolution. Each scale sub-mode requires five positive, finite
timing samples from each product and a successful work-equivalence check on
both sides. Separate instrumented runs cover Lifecycle 3 (live streaming)
and Lifecycle 4 (200-turn process folding).

Use `--session-scale --binary PATH --assets DIRECTORY` to measure multi-session
directory rendering and FTS5 history search across four independently gated
sub-modes (`list_3000_first_screen`, `list_3000_scroll_bottom`,
`search_1000_cold`, and `search_1000_warm`). The directory workload seeds 3,000
titled sessions with deterministic recency order and hydrates all 3,000 session
summaries in client memory in grouped workspace view before timing. Native
preparation follows the directory's public page control, waits for each busy
state to clear and fails on a reported read error. Grouping checks read
the rendered directory. Between samples choose Workspace in View options
to restore grouped order. Each directory and search
launch opens the newest seeded Session. The native runner selects its row.
The reference launcher adapter seeds only the client selection preference
for the launch origin. Starting without a selection creates an extra blank
Session. Both grouped views must
show exactly the five newest rows in order, the current row selection and the
full matching assistant reply before measuring. The search seeder settles the
last five sessions sequentially to fix their recency order. Neither product activates
the flat list or pre-mounts rows `6..3000` during preparation.
`list_3000_first_screen`
times flat-view activation from the open View options menu on both products
through newest-row (`conv-03000`) visibility and
hit-test, and `list_3000_scroll_bottom` times flat-view activation plus 24-step
progressive scrolling from top to bottom (unlocking nested outer scrollports
where `@container scroll-state` applies) through oldest-row (`conv-00001`)
visibility and row-action hit-testability. Outside timing, both products must
render all 3,000 session identities and their exact visible titles in descending recency order (verifying
virtualized DOM bounds `<= 48` rows in the native workbench and reload
persistence of the flat-list view). The FTS5 workload seeds 1,000 sessions with
body-only search tokens absent from session titles and measures cold index build
and warm cached queries. Before each timed cold search, the native reset
must return every seeded native session exactly once at position zero
in the selected workspace. The reference closes the previous shell
and removes its derived search database and journal files. The receipt
records the checked page and session counts outside the timed interval.
A native result still offering indexing work cannot establish a complete
search. Both timers start on the populated field's input event.
Native search includes pressing Enter to request message indexing. Reference
search includes the automatic debounce. Both finish on a visible, actionable
result with the expected conversation title and body token. Native results
also expose the selected session ID on their opening control. Each query must return exactly one row with the target
session identity and the body-only token. The fixture also verifies
post-revocation invisibility, external source invalidation, and unfinished index
resumption. Install the [ACP fixture dependencies](../acp/README.md) in the
benchmark checkout. The external peer resolves its SDK there regardless of
the caller’s working directory and runs in the isolated workspace. A separate
instrumented run covers Lifecycle 8 (session directory listing and history
search). Each completed list or search phase writes its own
receipt before teardown. Only a completed paired run supplies the overall result.

Use `--cold-boot`, `--sidebar-browser`, `--attachment-upload`,
`--settings-and-plugins`, and `--schedule-crud` to measure five additional
paired workloads on the same local disk-backed filesystem (`10×` median ratio
over five positive measured samples after warm-up, with work-equivalence
verified on both products). Both products must return the same observed
result for each of the five measured rounds. Each driver checks the
result before recording its workspace label, final frame heading, attachment
name or saved Host values.

For Browser, upload and schedule setup, submit the same prompt to both
products. Wait for the matching scripted reply and idle composer before
opening the target control. The initial idle composer can precede Session
creation. These setup steps are outside the timed samples.

- `--cold-boot` launches a fresh isolated Host per round against a reused
  Chromium browser, opens a clean context to the launch URL and times from Host
  spawn until the workbench composer and New Session control are actionable,
  reporting raw and bare-browser-context/loopback-shell-floor-adjusted
  (`blank_adjusted`) `10×` ratios. Each product context is followed by
  a fresh blank context in the same browser.
- `--sidebar-browser` opens the right-sidebar Browser tab on both products and
  navigates across a 16-page sequence of distinct local loopback HTML pages
  per round, timing in-page from each address entry and form submission until the
  browser frame finishes loading and settles (`[aria-busy="false"]` with its
  target heading verified), checking the final page heading inside the frame, and
  reporting raw and bare-sandboxed-iframe-floor-adjusted (`blank_adjusted`)
  `10×` ratios. After every sequence a separate page repeats the same
  sixteen addresses and verifies each corresponding frame. The blank
  performs no artificial storage operations.
- `--attachment-upload` seeds a conversation on both products and attaches
  one distinct deterministic PNG per round. Each browser receives the same
  four warm-up images and the same five measured images. In-page timing
  starts at the file input `change` event and ends when the uploaded
  attachment preview settles. Check the filename and remove the attachment
  between rounds. Report raw and bare-file-upload-floor-adjusted
  (`blank_adjusted`) `10×` ratios. Each blank immediately uploads that same
  file to a loopback receiver, verifies the transferred size and lays out
  its filename and local preview. Product timing includes any disk writes
  and syncs.
- `--settings-and-plugins` measures two in-page transitions per round.
  Switch to Models in Settings and wait for its add-provider action or
  initial provider editor. Save a distinct valid Shell timeout in Plugins
  and wait for the clean Save state. Read the timeout back from each Host
  after the timed transition.
- `--schedule-crud` measures manual creation until the saved task detail
  is available and confirmed deletion through its dismissal. A submitted
  draft waiting for its catalog entry does not qualify. Both products create one
  future delivery targeting a new reusable conversation. Read the Host
  catalog after each transition to verify the task, its destination and
  an empty catalog after deletion.

For the last two workloads, measure each transition from the captured
click until the next animation frame with the requested state visible.
The two durations form one sample. Interleave a pair of clicks in a
separate blank page each round, using the same observation and frame
checks on two controls that alternate visibility. This measures the
browser input and rendering floor without simulated persistence or
network traffic. Compare the observed Host values for each round across
products. Missing or different results fail work equivalence. Report
the components and raw and floor-adjusted
(`blank_adjusted`) `10×` ratios.
