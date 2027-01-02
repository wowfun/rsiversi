# Presentation design

`public/logo.svg` supplies the launcher and default workbench marks. They
share the silhouette from `/logo.svg` in the launcher's stylesheet. Fill the
whole silhouette with the text color so both loops of the collapsed rail's
Expand control remain visible in light, dark and forced colors.
The standalone `/document/` stylesheet provides the same fallback when
loaded directly. A mark beside the wordmark or title has no accessible name.
The workbench sidebar displays the winning `sidebar.brand.mark` and
`sidebar.brand.name` contributions. Its collapsed rail shows the mark on the
expand button. The blank conversation displays `conversation.hero.brand.mark`.
These single-occupant slots belong to the workbench root. Their renderers receive
no Session ID. The sidebar and hero request marks at 24 and 34 CSS pixels
respectively. If no contributor renders successfully, the [outlet](renderers.md)
uses the RSIversi logo or name. Hiding an outlet
releases its mounted contributor. Both a private draft and a selected empty
Session center the heading, choices and composer together. Inline root layers
in `conversation.hero.headline` wrap the localized default heading. The
preview badge remains outside those layers. These elements appear as soon
as a draft summary establishes an empty Session, or after history confirms
it has no rows. An unknown history does not show the heading during loading.
Creating a Session for the first send moves the same composer below the
transcript without mounting empty Session controls. Pending input or a running
Turn keeps that layout even before the first row arrives. If the Session
returns to empty, its choices become available again. Chat offers reading
width controls in the transcript layout.
The root `conversation.hero.frame` layers wrap the same conversation body
throughout. Their `hero` flag follows the empty heading. They leave room
for the transcript and composer in both phases. Adding, removing or
changing a frame preserves the focused prompt and its selection.

The owned workbench uses a nine-layer `--rsi-*` semantic style architecture:
base reset and window-drag guards, Montserrat Medium (`500`) for the sidebar
brand, `@supports (corner-shape: superellipse(1.5))` concentric corners
(pairing `corner-shape: round` on circular and capsule controls), light/dark
static and semantic alias tokens, focus rings, onboarding surface styles,
registered `@property`
`5px` fading scrollbars with a mutually exclusive
`@supports not selector(::-webkit-scrollbar)` `scrollbar-width: thin` fallback,
hairline elevation shadows with typography delta tokens, and dual-theme
syntax colors. Elevation presets inherit from the workbench body.
Resolve the presets again on surfaces that set their own stroke color,
including composers, menus and cards. Arbitrary descendants inherit the
resolved elevations. The sidebar fades its own scrollbar thumb. Nested
scrollers use base colors unless they choose the elevated palette.
Settings and preset source scrollers keep the elevated colors.
The brand ink follows primary text (#0f1115 in light mode and #f9fafb
in dark mode). The accent for controls is #4176e6 or #5686fe, with
#6b98ff for dark links. Muted surfaces are #f5f6f7 or #2c2c2e.
Use black at 10% or white at 12% for default separators. Destructive
markers are #ec1313 or #f25a5a. Error messages, destructive labels and
filled actions use separate contrast-tested inks. An armed Stop or
highlighted delete action has an opaque tint so the row highlight below
cannot reduce text contrast. Diff backgrounds use #e6f4e7 and
#fce6e2 or #1f3124 and #3c1f1b. Their markers use #01a241 and #ba2723
or #41c977 and #fa423e. Numbers use the same ink as their marker
except on added lines in light mode, where they use the darker success
text color. Menus tint their underlying surface with
70% #fcfdfe or 64% #303136. Keep text contrast at least 4.5 to 1,
including syntax tokens on inline diff changes and targeted source lines
in both the workbench and the isolated file viewer.
Settings uses a 54 pixel title area, 40 pixel desktop navigation rows
and a separate selection fill. The plugin directory groups settings
and contributions with one heading per group and clear current state. Disabled action buttons appear muted.
Placeholder text uses #64686f or #adb2b8 at full opacity. Use the same
hint color for the Models introduction and auxiliary guidance, the Agent
preset introduction and roster, and Web search provider guidance. Composer hints
use #646c77 or #a2a7ae against the composer surface. At the default text
size, keep both built-in shortcuts visible on a 320px phone. Name the `/`
commands and the `@` file and Session picker. A Session contribution can
replace the hint while the editor is empty.
Use #64686f or #b1b6bc for tertiary text on ordinary and selected surfaces.
Keep the paler caption color for decorative marks.
The Workspace heading and the View options group labels use the hint color.
Keep at least 4.5 to 1 contrast against the sidebar in both built-in themes. Workbench modules
ship their icons inline as regular and medium SVGs. Directional chevrons
and the panel, Search, Add, Refresh, New chat and Close outlines keep flat ends and
1px regular or 1.3px medium strokes at every size.
The document bundle contains no separate icon sprite. File rows and cards render the 48
embedded `CodeFileType` glyphs plus 11 traditional
`FileTypeIcon` categories, and external Markdown links identify 34 well-known
hosts with `SiteGlyph` marks using longest-suffix host matching.

A pointer press marks only the focused control with `data-rsi-pointer-focus`.
Focus styles read that local marker so switching input devices leaves
unrelated rows alone. Editable regions use their own focus styles. Recheck
the marker on focus because detaching a menu can skip blur. A press can
hide the ring without moving focus. Tab, arrows, Home,
End, Page Up and Page Down restore keyboard feedback, as does a different
control receiving focus after another key. Typing in place and IME
composition keep pointer feedback. Refocusing the same control or returning
to the window does not count as keyboard navigation. Automatic focus in
the shortcuts dialog has its own suppression until navigation or blur.
The sidebar launcher exposes Pin when either button has keyboard focus.

The owned workbench implements responsive three-pane layout (`leftAside` primary
navigation, `main` conversation/trajectory surface, and `rightAside` workspace
inspector dock) across `1440x900` desktop, `1024px` narrow-rail, and `390x844`
narrow viewports with accessible contrast tokens in both light and dark themes,
keyed transcript DOM reconciliation during streaming model updates, and sanitized
GFM Markdown / code-block rendering. The right dock opens dynamically on a
single Start tab and adds Files, Diff Review, Terminal, Tasks, documents,
browser tabs, multi-instance subagent or Session side-chat tabs, and
`sidebar.right.tab` plugin contributions as open tabs when
chosen. Plugin tabs follow built-ins in `(order, pluginId, id)` order when
listed in Start. Limit labels to 24 Unicode code points including the
ellipsis and keep the full title in the tooltip. File tabs use the
filename and the same type icon as the Files list. For same-named files,
include the shortest distinguishing suffix of whole workspace-relative
directories. A root file keeps its bare name. Compare each matching
path from the end once, including
when directories share a long suffix. Keep existing labels while their
file, browser or side-chat list stays unchanged. Adding or closing a
same-named file updates its peers. Language changes rebuild the header,
and a title change leaves unrelated controls and keyboard focus intact.
Changing selection preserves the built-in title nodes. A keyed title
provider sees the current selection both on registration and when it
changes.
Closing a tab removes metadata for its kind and ID. Documents, browsers
and side chats may share an ID without affecting each other. Bulk close
keeps both surviving tab order and the unrelated pane collections intact.
The preview header shows the workspace-relative path with subdued
directories and keeps its trailing components visible when space is tight.
Its tooltip retains the complete relative path. Removing the selected plugin tab keeps a neighboring tab
selected, falling back to Start if none remains. If that plugin opened the
panel automatically, its removal closes the panel. The right dock has one 38-pixel borderless tab strip
header (10 pixels of top inset over a 28-pixel row of `R8` tab chips and 28-pixel
icon controls). Coarse pointers use a 44-pixel strip with non-overlapping
44-pixel targets. The tab and tool fills stay 28 pixels tall on selection,
hover and press. Keep touch close controls visible, leaving the centre of
each tab available for selection. Keep a solid keyboard focus ring
inside each tab and icon button, including the mirrored Collapse control.
Give text-only titles a six-pixel leading inset so the ring clears the first letter.
Size the strip for each complete tab target before leaving unused space
in the header. Two tabs fit side by side on phones from 320 pixels wide.
Truncate long labels at the end so the beginning of both
names stays visible. Additional tabs can scroll without shrinking the close
controls or overlapping the titles. A replacement for the whole inspector
fills the space below its header and keeps Collapse available. Returning from
that presentation restores the selected view. The built-in inspector's
scrollable WAI-ARIA `tablist` shows open tab chips with leading icons and
overlaid close controls with a reserved inset so short labels remain whole.
Allow up to 170 pixels for the title, including its icon and authority
badge. Reserve the close target separately, keeping the entire chip
within its strip. Keep the full name as text and let the available
width determine ellipsis, including for names with combining characters.
A ten-pixel gap separates adjacent tabs, with a hairline only between
two inactive tabs. The tab's `aria-selected` state drives its fill and
text immediately. A tab without a close action keeps its quiet appearance.
The close button becomes visible and clickable together on selection,
hover or keyboard focus. A hidden close button cannot intercept selection.
Only overflowing labels show an ellipsis. When the dock has no Start tab,
each pane offers New tab (`+`). Activating it opens and focuses Start in
that pane. Start has no Close or Float action when it is the only docked tab. Count both panes
and exclude floating panels. Closing the sole non-Start
tab closes it and collapses the dock so the next expansion opens freshly on
Start. When removing a tab takes away keyboard focus, return focus to
the selected tab or, if the dock collapses, to the inspector opener.
Keep any focus the user moved elsewhere while a shell was closing.
Left, Right, Home and End move focus between tabs. Enter or Space
selects the focused tab so browsing the strip cannot start a terminal or load
a comparison. Tab leaves the strip. Returning by keyboard lands on the
selected tab even after exploring another tab or its menu. Opening a tab menu also leaves selection unchanged. Browser
availability controls creation and restoration. Disabling it clears those tabs.
On Web, changing Browser availability from More tools updates just the
Browser card in Start, including a split or floating Start. While Start
remains visible, keep focus on More tools. Leave unrelated panes mounted.
On Desktop the Browser tab positions a separate native guest over its
viewport. It withdraws the guest while a workbench dialog is covering the
panel or a floating panel is moving. When a drag or its return ends, the
native surface follows the final viewport. A normal browser uses its sandboxed frame. The address field and
navigation commands belong to the workbench in both environments.
Start groups workspace tools as rounded cards (Workspace files, New terminal,
optional Browser, and More tools for Diff Review, Tasks, Browser toggle on Web,
and plugins) and hosts the `sidebar.right.tab.guide` extension slots.
Each card uses the 20-pixel corner radius. Start reserves the same space above
the cards for both tab-strip heights. Captions use the same contrast as
composer hints. When changing themes, update the card and caption together.
The terminal card has adjacent controls for starting the default shell and
choosing a different one. All card titles use the same type and line spacing.
Center the terminal title and chooser in a row at least 20 pixels high.
Each control owns its full hit area and focus ring. Browser and More tools
share the final row from 320 pixels wide. With Browser disabled, the full-width
More tools card aligns with the other entries. Below 320 pixels, stack these
actions, align their titles with the other cards and omit captions.
Reduce the gutters before hiding decorative icons and centering the
titles. Keep each action at least 44 pixels wide, including both
terminal controls, without scrolling sideways. Choosing
a card replaces Start unless the user has pinned it. A destination chosen
from the secondary pane opens in that pane, preserving the primary view.
Keyboard focus follows the destination. If it is already the primary
tab, reveal that tab and close the unpinned Start pane. A pinned Start
remains available in the strip. Replacing a floating Start opens the
destination in the dock and dismisses that unpinned float. If the only
tab left in the strip closes or floats, the collapsed strip uses Start, returning it from
a floating pane if needed. The tab context menu
offers Close, Close Other Tabs and Close Tabs to the Right alongside plugin
menu items. Bulk actions affect only tabs in the same strip, in its current
order. Leave the other split pane and all floating panels untouched. A
terminal stays open until the Host acknowledges its close request.
Context menu actions, including plugin actions, have a minimum
touch target of 44 by 44 pixels. Escape returns focus to the originating tab.
Closable tabs support close buttons and middle-click actions.
Switching the primary tab retains the header and any unchanged secondary
pane, including its input, scroll position, active viewer and directory
watch. Keep its accessible name, panel ID and split geometry unchanged
when the other pane switches tabs. The host reports visibility on mount
and when it changes. Notify a retained pane before hiding its contents and
after revealing them, so it can use the visible layout on both transitions.
Reopening a visible side chat from the Session panel keeps both panes and
their drafts in place. Choosing a new agent in a side chat replaces that
tab in one step, in the same strip position and split pane or floating
rectangle. If the destination already has a tab, reveal it without closing
either chat. Focus follows the destination to its agent switcher or, when
the switcher is hidden, its history.
Explicit placement still moves a tab.
An eager side conversation prepares its initial history even in the
background. A retained hidden conversation keeps its Session observation
and draft, but pauses transcript updates and local countdowns. Showing
the pane applies the latest Session state and Host deadline before the
user can act. The model picker and usage popover close on hide.
Selecting the secondary destination as primary ends the split.
Adding or removing an unrelated tab keeps the current panes, input, focus
and scroll positions. A new registration of the selected plugin
releases its old renderer even when the function is reused. The secondary
pane and its directory observation stay in place. A custom tab label
retains the complete accessible name and tooltip. Navigating a Browser tab
keeps focus and labels on other tabs intact. A custom body can hand
control back to the selected tab's native view. If replacement removes
the focused control in a panel or its Start page, return focus to the tab
in that pane. In a floating panel, focus its Dock button. Standard action
buttons in the replacement have a 44 pixel minimum on touch devices.

Dock tabs keep the selected title visible through resize, reordering, undo
and redo. Opening a background tab keeps the user's scroll position in
the strip. In a compact drawer, swiping across a tab scrolls the strip
without selecting or reordering tabs. Header controls have
non-overlapping 44 pixel targets on touch devices. At 320 pixels wide the
phone strip fits two tabs beside the Add and Close Inspector controls.
Both tabs retain their icons and close targets. The default Browser title
fits without truncation. At desktop widths and 560 pixels of available
panel width the split action opens another open side
chat beside an active side chat when available, Diff Review beside other views,
or Files beside Diff Review; tab drags to the trailing split zone and Session
row drops onto the dock can also place any `RightDockTab` into the secondary
split pane with its own tab strip header. Split styling belongs to those
headers so moving focus inside a pane does not restyle its neighbors.
The last header owns the inspector’s single group of Float, Fullscreen
and Collapse controls. Float acts on that header’s selected tab. Reopening
a split inspector by keyboard places focus on Collapse.
Split headers wrap their controls when the tab and actions cannot share
one row. On touch screens, reserve space for the divider's hit area only
along the adjacent edge of side-by-side headers. Size a single tab to its
title and keep the selection and Close targets separate. Wrap the actions before clipping
the first of two tabs. Below 560 pixels of
inspector width the headers stack above the two panes. As the separator
moves, the pane widths follow it and the selected tab, its close button
and the action to end the split stay reachable. The visible separator
is one CSS pixel wide at rest. Opening or closing the secondary pane
keeps the primary view mounted. Resizing to a phone
viewport keeps an open Tasks view and expanded job output visible. The
running job shortcut, job heading, Stop and finished group disclosure have
44 pixel touch targets.
Choosing the current secondary tab as primary ends the split. The split
separator exposes the displayed primary share and its limits as whole
percentages. Announce changes only when those readings change.
Below the split opening width, each pane keeps at least 112 CSS pixels,
the narrowest share at opening. Layout applies that minimum as the
inspector resizes without overwriting the preferred ratio. Left and Right
move from the displayed split by five percentage points, stopping at its
limits. Home and End select the extremes. One pointer
at a time can drag the inspector edge, split separator or floating header
grip. Embedded pages cannot take over the gesture, even if pointer capture
ends early. Release applies the final position. Pointer cancellation,
window blur, closing or replacing the inspector, or changing its layout
ends the gesture at the last applied position. The embedded pages then
accept input again and the handle releases any remaining capture.
Geometry changes preserve focus, pane contents and active subscriptions.
Splitting a tab moves focus to that tab in the secondary pane. Floating
a tab moves focus to its Dock button. Dock returns focus to its selected
tab. This applies to menu, header and drag actions and respects focus
taken by a control in the destination. A floating panel rests within the viewport with
20 pixels of top clearance, shrinking below its preferred minimum to fit.
A drag beyond an edge meets increasing resistance. Release records only
the final in-bounds position and springs back to it. A new drag during the
return starts at the panel's visible position. Reduced motion
returns immediately. Cancelling a drag restores the starting position.
Drag a tab along the strip to reorder it. Dropping between two tabs
inserts it at the marked gap. Drop into the trailing pane zone to split
or outside the inspector to float just that tab. Each floating tab can
move or return independently. Compact drawers collect the floating tabs.
When the display narrows to one pane, keep the focused panel in view,
including a secondary or floating editor and its open dialog. If the
panel's focused header disappears, move focus to its selected tab.
If no panel has focus, keep the primary selection and inspector visibility.
Dragging a local Session row reveals a drop zone at the right edge even
with the inspector collapsed. Undo and redo in the dock affect only
geometry and order. Closing or losing access to a target prevents its
restoration. See [inspector persistence](persistence.md).

The Workspace Files navigator keeps search and its settings together.
New File, New Folder and Reveal (when available) share that row when
they fit and move together to a second row in a narrow navigator.
The search field has a short hint. Its accessible name and command
specify that it searches file names. Labelled icon buttons and row
actions have 44 pixel touch targets. Row actions align in one column.
Nested lists indent at the leading edge while space permits. Names use
one line with an ellipsis, a full accessible label and a tooltip. Folder
buttons announce their expanded state. Tab reaches the row menu before any
child items. Right-click, the context menu key and Shift+F10 on either
control open the same menu. Escape returns focus to the row's action
button. Pressing that button again closes the menu. A menu stays within
the viewport and scrolls when necessary, including after an open menu
receives more content. Resizing keeps the menu open and its focused
item in view.
Up, Down, Home and End move among enabled choices in the current menu.
A submenu opens with a click, Enter or Right. Hover can open an adjacent
submenu on a pointing device. With insufficient space to either side,
a child page replaces the parent and includes Back. Left or Escape in the
child returns focus to its parent item. A second Escape dismisses the menu.
Tab closes both levels and continues from the trigger. Removing the row
retires its menu.

Every file opens in its own document tab with its own scroll, find and
selection state. Source and Markdown code, both inline and fenced, follow
Code font and Code font size in Settings while the file is open.
The selected filename, navigator toggle and Close button are available
during the first read. Keep each toolbar button's keyboard focus outline
fully visible within the header, including when the filename wraps.
A new tab focuses its navigator toggle unless the user has moved focus.
Finishing a read or refreshing a watched file leaves
an open navigator and its focus in place. Choosing a file explicitly
returns to the viewer. Close retires the tab and returns to Files in one
dock update, restoring focus to the file when it is still listed. Closing the tab from the strip selects a remaining tab.
A resizable navigator pushes the viewer at wide sizes,
overlays it in a narrow pane and fills a phone drawer. A document tab
uses that layout as soon as the navigator opens. The divider reports its
current width and limits and accepts keyboard or pointer input immediately.
Loading feedback and the arrival of the file leave its width and position
unchanged. The navigator
groups search results under expandable parent folders and follows the
Session's Local or SSH execution location. Files group New File and New
Folder under New in this folder. Directory
rows keep both actions at the top level. Files offer original-byte Download, Save As when the
browser can choose a destination, and Copy Image for raster files when
the clipboard accepts image items. Save As asks for the destination
before reading. Cancellation is silent. Errors appear in the Files pane,
including when the navigator is closed. The menu disables New File,
New Folder, Rename and Delete for read-only or SSH sessions.
Desktop offers both save actions through the native file chooser and Downloads.
Drag a file's icon to copy it to another application. Dragging the row text
keeps the same in-workbench reference gesture. Session feedback on Desktop
can insert local system details into the editable note on explicit request.
The pane supports gesture-bound cross-pane `file-drag`, live `files/watch/2` tree and
preview invalidation, and multi-format
in-document previews inside `.rsi-file-viewer` alongside opaque-origin
`/preview-local.html` isolation for HTML: PDF (canvas + selectable text
layer, `0°/90°/180°/270°` rotation, `ZoomControls`), `.xlsx`/`.xls`/`.csv`/`.tsv`
(cell styles, formula notice, worksheet switcher, zoom), `.docx`/`.pptx` paginated
OOXML preview, Markdown (`Rendered | Source` toggle + YAML Frontmatter table),
Sandboxed HTML (`Static safe | Preview | Source` inside `/preview-local.html`), Image/SVG (`<img>` Blob URL +
`25%–400%` `ZoomControls` + grab/grabbing pan), and syntax-highlighted Code &
`Unified | Split` Diff with non-copied line numbers (also available in the Review
pane).

When an HTML document has linked source files, put the Source file
picker next to the mode and Find controls. Wrap it with them in narrow
panes. Offer the document and one choice per loaded file. Apply Review's
distinguishing filename rule to the decoded file path. Keep the full
original link, including query and fragment, in the selected value and
tooltip.

Code and diff use nine syntax categories with GitHub light and dark
palettes. Find offers case, whole-word and regular-expression matches and
reports 10,000+ for larger sets. In a source file, keep Previous and Next
disabled until a match exists. Enter and Shift+Enter preserve an invalid
pattern's explanation. Both axes of a split diff scroll together.
Show changed spans within a line. A Split toggle switches between unified
and side-by-side views and retains focus. Wrap is independent of layout.
Both controls announce their state. File-page controls flank the file
selector and expose their full action names. Lead each option with the
filename or the trailing directories needed to distinguish it from every
other option, including a selection from another page. Follow with the
recorded counts when listed and the remaining parent path. The native
picker keeps the exact path as the selected value and tooltip.
Keep file paging distinct from the current file's diff page controls.
In Split mode, the file picker, notices
and review toolbar above the two columns keep their height. The columns
share the remaining space and retain at least six lines. Toolbar controls
use separate 44-pixel touch targets within the toolbar.

PDF, images and office pages share floating zoom controls. Fit may go
below 10% for wide pages and never enlarges a page. Sideways PDF rotation
preserves the point on the page across the changed scroll axis. A damaged
page offers a notice without blocking adjacent pages. Spreadsheet sheets
sit below the grid. Preserve cell widths and merges and show a formula
warning by the formula bar for unsupported evaluations.

Image Fit limits the picture to the available width without enlarging it.
Actual size selects 100% and the adjacent percentage always reports
the rendered scale. Zoom steps start at that scale, with fixed zoom between 25% and 400%. Zoom keeps the center or wheel
pointer over the same part of the image where scrolling allows. Both edges
of a large image remain reachable after zoom and pane resize. A rejected
image shows a localized error.

The active file name, file actions, any available local launcher, navigator
toggle and close action share a single toolbar. A long name shortens before
the controls wrap. Icon buttons keep a localized name and tooltip. File
controls and preview mode buttons keep 44 pixel touch targets. The
document and terminal viewports extend to the edges of the inspector
on the same background as the conversation. File browsing and the
terminal grid keep their own content inset. Plain text, including .txt,
.log and extensionless files, uses the numbered code viewer with Wrap
lines, Copy and Find in file. Show a language label only for recognized
source files. Distinguish languages such as C and C++ or HTML and XML
even when they use the same highlighting rules. Keep Wrap, Find and Copy
together as named icon buttons. On touch screens the actions use the
full height of their row. Allow them to wrap in a narrow split without
shrinking the targets. Markdown source offers Copy beside Find. Copy uses the current decoded
preview, including text outside the viewport, with its original line
endings and no line numbers. Show success or failure for the requested
copy. Leave keyboard Copy and native text selection alone. HTML source
offers Find directly in its isolated preview bar. Primary+F opens Find from the
focused source or its toolbar. Enter and Shift+Enter move between matches,
and Escape returns focus to the source. The source viewport is one
Tab stop. Keep its keyboard focus ring visible inside the viewport
at every scroll position. Find reveals the matched text in the source
pane, including matches deep in a wrapped line. A visible
match stays in place. If the match cannot fit, show its start.
Changing Wrap keeps the active result visible without restarting Find.
Refining a query updates the active range in place. Closing Find or
losing the last match releases it.
Keep the options together and the match count next to its navigation
controls. In a narrow pane wrap the control groups before they crowd
the query. In a short pane Find can take the place of the preview toolbar
to leave room for the matched line. Keep any file change notice visible.
Closing Find restores the toolbar and the selected source. A line link opens
Source directly and temporarily marks the corresponding one-based line. Activating the same link again reveals
that line even in a retained, inactive file tab. Switching tabs directly
keeps the reader's position. Choosing the active preview mode preserves
selection and find state. Without a line link Markdown opens rendered and
[HTML](renderers.md) opens in Static Safe mode.

The right-dock `Browser` is independent of restricted Agent browser automation
(`crates/rsi/browser`). Web and Desktop both offer it by default. Web users
can turn it off in More tools. Its `browser.new` shortcut
defaults to `Mod+T` on Desktop, `Mod+Alt+T` on Windows/macOS Web, and unbound on
Linux Web. Bare hostnames default to `https://`. Both platforms apply the
[guest address rules](../../desktop/README.md) before opening a tab. Display
the normalized address after submission. If the encoded address exceeds the
limit, explain the limit and keep the input available for editing. Each tab provides
Back, Forward, Reload, Go, Open in system browser and
[explicit restoration of saved pages](runtime.md). Keep the heading
and Restore action visible while the user scrolls a saved address by
keyboard or pointer. Preserve the full query and fragment. Web frames have a
temporary per-tab sandbox toggle, an amber warning and guidance for sites
that refuse embedding or change address. The Desktop child uses native
navigation history and always retains its isolation. Go and Enter submit
the same address. Compact panes hide the unavailable Back and Forward pair
until navigation creates history. When these actions or the changed-address
warning would crowd the field, the address and Go share their own row.
An address edit uses the full field and regular text color. If a page
has navigated on its own, tapping the inline badge also focuses the
address. The badge returns on blur. Keep Reload
guidance visible and linked to the address field for assistive technology
until the address is known again. External opening stays disabled during
that time. Rejected local addresses explain the restriction without
assuming the user entered the app’s own address.
Touch controls in the browser toolbar and tab strip have a 44 px target.
On touch devices the address uses 16 px type while editing and returns
to its compact display on blur. After successful submission it yields focus to
the page and shows the leading scheme and host. Restoring a saved page
or reaching the end of history also returns focus to that page if the
focused action disappears or becomes unavailable. Preserve focus in
other controls and panes. A rejected address keeps focus for correction.
Link the rejection to the invalid field until the user edits it or returns
to a known address. If a native redirect changes a focused address, the
replacement stays selected so typing still replaces it. A navigation
that changes the selected tab's title keeps its Close action in view.
While exploring other tabs by keyboard, keep the focused tab visible.

While plugin generations overlap, the first
contribution in slot order for each plugin and tab ID supplies both the menu
label and panel. Releasing that registration reveals the next one.

Below a user bubble, the source time and copy action stay together at its
trailing edge. The optional Trajectory shortcut precedes them. It follows
the row's visibility on both user and assistant messages.
The first reply action glyph lines up with the response text in both
main and side conversations. Settled replies show their time after the
message actions. Keep the Turn usage control with the clock when they
fit together on a line. A time displayed by an extension stays with its
action. Messages without a source time omit the clock.
In the device's time zone, today's messages
show hours and minutes, older dates include the month and day, and dates from
another year include the year. A single local midnight refresh updates
mounted clocks in main and side conversations, including message triggers.
A date change keeps expanded inputs, focus and the current history intact.

A command-specific result can appear above the composer after acceptance.
Dismissing it returns focus to the input. Starting another submission,
leaving native Chat or switching Session clears it. It adds no history row.

Circular corner radii are 3, 6, 9, 12, 14 and 20px. Only engines with
superellipse support scale them by 1/0.72. Inherited radii share the
parent shape. The inspector owns its non-inheriting width (420px initial).
Disable viewport overscroll while retaining horizontal panning under zoom.

In Chat, adjacent Markdown source lines use one line break. Blank lines
separate paragraphs. A raw HTML tag at the start of a line introduces
literal source on that line, without activating embedded Markdown links.
The default reply has a 24px line height. After the first block, prose
paragraphs and top-level lists have a 12px top margin. Tight list items
use inline text with 4px between items. Loose lists retain paragraphs and
12px spacing. A nested list starts 4px below the item text, including
after a link or task marker. Nested ordered lists use letters then Roman
numerals.
Links and file mentions keep the surrounding ink with a dim underline.
Inline code has padding on each line and quotes use a rounded bar. Literal source preserves its own line breaks.
Starting, extending or settling a reply leaves earlier paragraphs and list
items styled.

In assistant replies, top-level Markdown headings start one level below
the conversation title. The first three source levels use the content
font size plus 6, 3 and 2px respectively. Deeper headings keep the full
content size. Headings and strong emphasis use weight 500. A heading at the edge of a reply adds no
outer margin.

Touch layouts give message actions a 44px target and reduce adjacent
spacing. The virtual list uses the same gap as the displayed rows.

While an assistant reply streams in Chat, completed Markdown blocks retain their
DOM nodes and keyboard focus through settlement. In an open bullet list
or table, each newline completes a row. Later items leave the previous rows
and their links mounted. A blank line between later items gives the
whole list paragraph spacing. Earlier items keep the focused link and
selected text as their inline content moves into or out of paragraphs.
Settlement updates spacing and numbering to match the final source.
Each task marker belongs only to its item. A marker inside a nested quote
or later paragraph stays literal. An unchanged checkbox stays with its
label through either transition.
Read-only task checkboxes have a localized status label and expose their
checked state through the control. The check and outline use secondary
text contrast on the message background. Forced colors use the system's
canvas and text colors.
Resolving a reference elsewhere leaves unchanged list markers and selection
alone.
Within an unfinished paragraph, heading or bullet,
completed inline links keep focus when more prose or formatting follows.
A selection in a text node survives new text appended to that node, including
a final pass that resolves references elsewhere in the reply. An uninterrupted
single line of plain prose in the final paragraph grows by its suffix
without reading back the displayed text, including after earlier formatted
blocks. A link or list marker split across updates still activates the
full grammar with the preceding block in context. Two trailing spaces
followed by a newline form one hard break without leaving spaces in
the preceding text. An underline can still turn adjacent lines into
a heading while the last list or table marker is incomplete.
A link definition in a later block does not restart the reply. Cross-block
references may remain literal until settlement, when the whole document
resolves link targets in both the answer and its reasoning. Keyboard focus
stays on an unchanged inline link in its original paragraph.
A link with the same destination keeps its selected label text and any
site glyph through settlement. Image links omit that glyph, even if an
earlier label was plain text.

A complete HTTP or HTTPS address in inline code follows the ordinary
link-opening preference and keeps the code styling. Preserve the authored
address, including its query and fragment, for display and quotes. An
existing link owns its label. Commands, whitespace inside the address,
other schemes and fenced code do not create links. Dragging across a link
label in Chat selects its text. Finishing a selection over a link or file
mention must leave the destination closed. Keyboard activation, ordinary
clicks, modified clicks and dragging linked images keep their usual behavior.

A split CRLF keeps the heading and its controls in place. An earlier open
delimiter can still change the meaning of later text.
An unfinished table delimiter can turn back into paragraph text, preserving
the original line spacing. The final text updates the same
body, with message actions added after it. A replacement snapshot or
settlement may revise earlier text. While Markdown support loads, replies
show the latest source. Appends preserve selections in that source, including
a plain-text prefix that remains in the same paragraph when formatting
appears. Finishing a reply or replacing it during that load takes precedence
over an earlier streaming update.
Chat and Trajectory offer a separate disclosure for nonblank reasoning
provided with a message. It starts closed in every Work details mode. Its
compact header (24 px with a fine pointer) shows a think glyph, the localized
Think label, a 2px dot separator and the single-line preview. Replace the glyph
with a down chevron on hover while collapsed and an up chevron when expanded,
without a native marker.
While the reply streams, its preview advances to a new paragraph only
when the first line ends. For a contiguous append without a newline, leave
a closed reasoning header untouched. A correction or a new source
recomputes the preview. A settled preview uses the first nonempty line,
except in Compact. Work groups retain the source line. Only a mounted,
collapsed disclosure formats its preview, removing emphasis markers and
abbreviating to 140 UTF-16 code units without splitting a surrogate pair.
A line of whitespace and paired emphasis markers supplies no preview. A
later message in the same group can still supply one.
Opening the disclosure renders the full reasoning as
Markdown indented beneath the title without a left border bar. Closing it releases the rendered body. Reasoning updates with
the same reply text leave the message body untouched. The disclosure
retains keyboard focus through updates and settlement. Automatic folding
keeps the enclosing Turn and step open when either would hide that focus.
Context injection and system prompt rows start as compact disclosures
with leading icons (`Context injection · <localized source>` and `System prompt`, without
trailing angle brackets or button hover frames). Keep the process records
in their recorded order. An arriving context record must leave an open
step anchored to its first record. Move the source below the title when
the two cannot fit side by side. Opening a disclosure
reads only its recorded input, prompt or compaction summary. Closing it releases the
body. Waking deliveries use the recorded source family, child outcome and
available timestamp. If the time and source cannot fit together, move the
time under the source. Messages from agents can include updates as well
as assignments. Their label identifies the sender’s role. The visible
trigger stays outside the work count. A
trigger and its reply alone have no work disclosure. Other context records
in the same Turn remain inside that Turn’s process. A completed subagent’s
notification and its parent’s work disclosure share one header when no
reasoning preview is present. Keep each notification and Turn separate.
The two buttons open the recorded input and the parent’s steps independently.
The work button shows the elapsed time and step count on success and names
the full outcome for assistive technology. Missing timing, a failure or a
stopped Turn retains its explicit status. The buttons wrap at narrow widths.
Unknown sources stay generic. Message text never
determines the source, success or failure. Retry rows show their recorded
attempt and delay. The active tail shows elapsed work, a live retry countdown
or compaction, and pauses while an interaction is waiting. Keep the status
announcement separate from the elapsed time. Leave the clock text in place
until its displayed value changes. Settled and hidden transcripts keep no
running timer. Standalone Turn-fold headers use a 0.5px
bottom hairline and a 14px SVG chevron. At default text size, a standalone
header following a user message takes the same vertical space on touch and
desktop. On touch the 44px target extends into the adjoining gaps, clear
of message actions, reply text and the first process control.
Consecutive process rows sit 4px apart
while user bubbles and assistant replies retain clean vertical separation.
Settled Markdown numbers footnote references in reading order. Repeated
references share a number and the notes follow the reply. Unresolved references
stay literal. Copying a selection within a reply preserves each rendered
formula as delimited TeX, including partial formula selections. The visible
selection stays unchanged. A workspace link with a `#L` suffix opens that
line in the inspector after the ordinary workspace path check.

Fenced code groups its language label, Copy and Wrap lines controls in a
header above the snippet. Once the opening line ends, the source and controls
stay mounted as the code arrives and when the fence closes. A selected
prefix survives the removal of a partial closing marker. A closing fence
uses the same character as its opener, at least as many times, followed
by optional spaces or tabs. Exclude its separating newline from copied
code and preserve any earlier blank lines. Direct appends
apply only to a final unindented top-level fence. For indented, quoted or
listed fences the parser decides which characters belong to the code
and where prose resumes. A settled parse for formulas, footnotes or
delivered files keeps the same code block,
its keyboard focus, wrapping and language controls when the block remains
at its position with the same language and source. Copy uses the code
displayed at activation. Lines wrap initially. Turning wrapping off scrolls
the snippet horizontally. That choice belongs to the mounted block. Long
labels and source lines fit the transcript on a phone.
When a supported code block enters the viewport, it uses the review
tokenizer and colors without changing its text nodes. While the answer
streams, only the unfinished line and new lines need highlighting. Unknown
languages, lines over 1,000 UTF-16 code units and browsers without CSS Custom
Highlights keep their literal text. A long line still opens or closes a
multiline comment or string for following lines. Inspect it once when
its line break arrives. Highlight ranges belong to the mounted block.
Closing a file review or removing another block leaves them intact.
Pipe tables use column headers and delimiter alignment. Rows accept the same
inline content as paragraphs. Tables with four or more columns scroll horizontally
inside the message and can be reached by keyboard.

The active conversation supplies the browser tab title followed by an em dash
and the product name. Blank conversations and global panels use the product
name alone. The expanded sidebar brand starts a new conversation with the
same draft and workspace behavior as New Session.

Layout widths and scrollbar colors belong to the elements that consume them.
Changing a divider or scrolling a menu must not broadcast a custom property
change through settled conversation rows. A sidebar's temporary narrow
expansion never changes the wide preference. The first opening of the
inspector dismisses that expansion. Replacing a tab inside an open inspector
keeps the user's current sidebar choice.

The primary sidebar defaults to 280 CSS pixels. Its divider resizes the
expanded column from 264 to 420 pixels by drag, arrow keys, Home and End.
On the Web, paint the resize handle's hairline just inside that width,
preserving equal scroll-area margins and at least one physical pixel at
every density. The Desktop window bar layout keeps its rounded main pane
free of a permanent divider line.
Remember the user's expanded width on this browser after a completed drag
or keyboard adjustment. Returning to 280 clears the preference. Opening
the workbench, moving the pointer, changing panels and resizing the window
must not write the preference.
Keep the 240-pixel minimum for the adjacent workspace. With an inline
inspector, leave at least 400 pixels for the center and 300 for the inspector.
The narrower window only limits the current width. The drawer and rail
have no divider. Navigation starts collapsed below
1024 pixels. Crossing a navigation breakpoint clears the temporary expansion.

Web keeps a 56-pixel rail when collapsed and uses a drawer below 768 pixels.
Collapsing or expanding the sidebar on a user toggle runs a two-phase 150ms +
150ms transition (`data-animating`): expanded content freezes width and fades
before switching to the 56px rail (or 0px when the Desktop window bar owns the
toggle) and sliding rail controls into place. The footer fades in without
horizontal movement. Apply these effects to the New Session slot's rendered
content as well. Expanding restores the wide controls immediately and fades
them in. A menu opened during the slide keeps its own width and shows
its focused action at full opacity. Rapid reversals retain the final choice,
toggle focus, and expanded state for assistive technology.
The width transition ends the animation. A 600ms fallback covers interrupted
or absent transitions. Direct resizing, viewport changes and
`prefers-reduced-motion: reduce` settle immediately. A 24px bottom scroll-fade
gradient masks overflowing rows
above the footer, and `.quiet-scrollbars` tracks pointer box geometry so hover
scrollbars remain visible during layout shifts.
On Linux and Windows Desktop the window menu owns the toggle, so a collapsed
sidebar takes no space. From 520 pixels up the sidebar opens beside the
conversation with at least 240 pixels left for the main pane. Smaller windows
use a drawer. The inspector uses a drawer below 768 pixels on all three
surfaces. Crossing that threshold alone keeps an inline Desktop sidebar open.
The navigation drawer stays mounted between uses. A closed drawer is inert,
out of view and excluded from the accessibility tree. Opening it makes the
underlying panes inert, focuses the drawer toggle and announces a modal
navigation dialog. The drawer keeps its expanded width where possible and leaves
at least 48 pixels for dismissing it from the backdrop. Dismissing the navigation
drawer with Escape or the backdrop returns focus to its toggle in
the current header or window menu.

In expanded navigation the panel shortcuts share a vertical scroll area with
the session directory or inline session search. Only a mounted directory
provides a scroll position. Closing inline search restores the shortcut
scroll position and the directory’s visible row. On coarse
pointers the sidebar toggle, shortcuts and pins have independent 44 × 44
CSS pixel targets, clear of the resize handle and open shortcuts menu.
The shortcuts can scroll out of view to make room for rows. Keep the brand, New Session and footer outside this
area. A vertical wheel gesture first moves the shortcuts away, then scrolls
the rows with the remaining distance. Reversing the gesture brings back the
shortcuts once the rows reach the top. Pinch zoom and horizontal gestures
keep their native behavior. Scrolling the shortcuts dismisses More or View
options so a command cannot remain active after its trigger scrolls away.
Scrolling the choices inside either menu keeps it open. Reopening from
the keyboard brings the focused trigger back into view, clear of the
fade at the bottom of the shortcuts.

Keep clipped Session titles ellipsized at rest. Hovering a row reveals
the end of a long title at 30 pixels per second. Fade the edges that
still hide text and stop with the last character fully visible. Skip
the travel for at most 8 pixels of overflow and show the end immediately
with reduced motion. The title remains the pointer target
throughout hover, so an immediate click or double-click still opens or
renames the Session. Leaving the row restores its start. Touch taps
leave the title still.

Session and workspace hover cards (`244px` wide, `R16`, `12px 16px`
padding) use a dark surface (`rgb(44, 44, 46)`) in both themes. Place
the card beside the entire row, or above or below in tight spaces,
so row actions stay reachable, leaving an 8px gap. Show it on keyboard focus or after
800ms of pointer hover, immediately on handoff between adjacent rows.
Touch and dragging do not start a preview. From a focused row, Right
Arrow moves into the card and Tab continues to the usual row actions.
Use Tab between copy controls and Escape to return to the row.
Scrolling another pane leaves the hover delay and the open card alone.
Keep the card beside its source when new activity reorders the directory.
Once focus moves into the card by keyboard, keep the chosen control
focused through pointer movement and visible when the window resizes.
Dismiss the card when the directory scrolls, hides or reuses the row.

The Session card uses the same display title as the row, the working
directory, relative activity time, optional `sidebar.session.row.hover`
contributions, live status with a `StateDot` indicator and an archive
note when applicable. A non-archived Session with recorded activity
shows Idle between runs even when a plugin adds details. Align the
status and archive labels in a single column so a changing indicator
never moves the text. Refresh the activity time, status and archive
note in place so the card stays open and keyboard focus stays on the
chosen copy control. For a long working directory, shorten the parent from the
left to keep the final folder visible. Hovering or focusing
the path reveals the complete directory without moving the button.
Prefer natural line breaks in paths before splitting long names.

Workspace cards use the heading’s full display name, including its remote
caption or distinguishing folder suffix. Show the exact SSH target once,
separately from the paths so copying a path yields a path alone. Show each
registered path in order and the creation time when known. Keep long cards
scrollable within the available space. Copy the visible
Session title or exact path through the Desktop or browser clipboard.
Selecting text does not copy the line. Announce success only after the
clipboard write succeeds and show an error on rejection.

On short windows the sidebar itself can scroll so a focused session
or search result stays reachable without shrinking its hit target.

Opening navigation instead of the inspector dismisses its drawer,
including fullscreen, floating and automatic plugin placement. Closing an
already closed drawer or selecting an unchanged tab leaves the layout snapshot
intact. Manually choosing an automatically opened plugin tab takes ownership.
While either drawer covers the workbench, the conversation,
main panel and bottom row are inert. Drawers, Settings and the shortcut dialog use the same theme-dependent
dimming.
On a blank conversation the workspace tools control stays at the trailing
edge of the conversation header, including when navigation is in the sidebar
or the window menu. The blank header centers its controls in a 40 CSS pixel
row that grows to fit the controls without adding vertical padding. The
two drawer buttons sit at the same height, equally far from their edges.
Each touch target fits within the row and measures at least 44 × 44 CSS
pixels. Switching between Sessions preserves focus on a shared header
control while the views and actions change to the new Session.

New Session centers its icon and label across the full button width in the
expanded sidebar so revealing its current shortcut on hover or keyboard focus
never shifts the centered icon and label. The rail keeps the named icon
button and the same accessible keyboard shortcut.
While a Desktop drawer is open, its in-dialog close button takes over
navigation and the caption controls are inert. With the drawer closed, a
compact Desktop conversation or blank page keeps
the same New Session control beside the navigation toggle in its header or
window menu. Its new-chat glyph uses a single outline. Web keeps the action
in the drawer. Starting a session from the
drawer closes it and focuses the composer when a workspace is selected.
Opening Plugins or returning to the conversation changes the current navigation
row in place. While the sidebar stays open, its workspace rows and mounted
plugin controls retain their DOM state across that switch. The built-in local
`RSIversi/default-workspace` directory displays its localized label
(`"Default workspace"` / `"默认工作区"`) in workspace selectors and sidebar
headings while keeping its underlying filesystem path in tooltips and
descriptions. Startup reads workspaces and recent sessions in parallel. Only
a first-use view with both lists empty requests the default workspace.
Refreshing a list or starting a session never creates a directory. Missing
configuration permission leaves the empty picker usable. Other initialization
failures direct the user to **Choose workspace** in the active language.
A later workspace choice or session selection takes precedence over a pending
default. Error banners wrap long messages while keeping the dismiss action
on one line with a 44 pixel touch target. Each registered workspace has one
disclosure. Its actions are available
on hover, keyboard focus and touch. On coarse pointers the disclosure stays
visible beside the name. In both groupings the directory header, workspace
and session rows reserve at least 44 CSS pixels of height per row. Each
action owns at least 44 × 44 CSS pixels, including the edges beside another
action. Additional header actions can wrap onto another row. A compact connection indicator offers Reconnect while
disconnected and reports a successful reconnection briefly. Settings opens
directly from the sidebar footer at either width. More beside it opens
keyboard shortcuts and Sign Out. The popover stays inside the viewport, including on narrow phones, and
supports Tab, Escape and outside dismissal.
Closing a command returns focus to the visible launcher. On coarse pointers
the navigation toggle, New Session, workspace toolbar and footer actions each
have at least 44 × 44 CSS pixels. Sign Out confirms the loss of
[unsent work](runtime.md) with Cancel focused. Escape or Cancel returns
focus to the footer button without a request. With nothing to lose it acts directly.
On coarse pointers both choices in a risk confirmation have separate
44 × 44 CSS pixel targets or larger.
Archive notices fit a 640 pixel column or the available width. Long
messages scroll within the notice, leaving Undo and Close in view. Both
actions have 44 pixel touch targets.
Session marks flank the title. On hover-capable devices, trailing marks
make room for row actions while the pointer or focus is in the row.
More, Archive and Pin appear in that order in both the row and Tab
sequence when all three are available. Pin stays at the trailing edge
so that a pinned Session keeps its marker in place as the actions appear.
Action glyphs keep at least 3 to 1 contrast against the highlighted row.
Use the primary label color on hover and keyboard focus.
Blank Sessions show neither contributed marks nor actions. A launcher
can show a count after its label or a compact mark over its rail icon.

Plugins stays in the sidebar. Automation tasks and live plugin launchers can move into More from
the expanded sidebar or drawer. More also opens from the rail. Pinning a
hidden launcher restores its sidebar button and focuses it. Unpinning
moves focus to More. Keep the new focus target in view even when the
shortcuts scroll. [Launcher choices](persistence.md) last until reload.
Withdrawing a launcher retires both its open and pin controls,
even if a replacement uses the same ID. Build More actions on first use.
The menu opens on its first action. Up and Down wrap through focusable actions,
including pinning a hidden launcher. Home and End focus the first and last
available action. Skip hidden, inert and unfocusable contributions, and keep
the menu and focus intact when unrelated panel registrations change.
In More and View options, Tab and Enter activate the focused action.
Shift+Tab and Escape cancel and return focus to the launcher. Leave
composition keys to the input method. Opening one menu dismisses the
other. On blur to an outside frame, dismiss and leave focus there.
Switching windows alone leaves the menu open. Both menus use automatic
popovers so the [Desktop Browser](../../desktop/README.md) withdraws
its page while a menu is open and restores it without navigating.
The launcher stays highlighted while the menu
is open, including when focus or the pointer moves into the menu. Its panel
grid and plus glyph distinguishes it from the conversation actions menu.
The More popup opens 4 pixels from its button and uses 288 pixels of width
where the viewport allows. If it cannot fit above or below, keep a 12px
viewport margin and scroll vertically, including after a resize. Wrap long
launcher and contributed action names inside their rows. Let the rows
grow with the browser’s minimum text size. A non-focusable
separator divides hidden launchers from plugin actions visually and in the
accessibility tree. It remains visible at 1× and disappears when no launcher
is hidden. The plugin creation command uses the plugin manager's compact
plus in More, Start and the conversation menu. Use the menu tint over a
40px blurred backdrop. Use an opaque
surface when transparency is reduced, contrast is increased or backdrop
filtering is unavailable.

Sidebar launchers and More entries share a highlight across the row and
its pin. With a fine pointer, use 32px rows on the sidebar and 34px rows
in More. The pin appears on row hover or keyboard focus, taking the place
of a trailing mark. A pointer opening More does not leave the first pin
visible after moving away. Keep the pin and mark separately visible on
touch layouts. Use the primary label color when hovering or focusing a
pin. Current launchers stay highlighted.
A pin in More has its own 34px square target. Touch rows, pin and unpin offer at least
44 CSS pixels in each dimension. Neither action overlaps the
launcher beside it or the rows above and below.
More in the sidebar, the conversation view bar and the inspector guide opens
the plugin catalog or prepares an Agent Mode request for that part of the UI in
the workspace's private composer. The request appends to existing draft
text, keeps attachments and leaves submission to the user.
The resizable inspector first opens at 45% of the frame width. It keeps its
preferred pixel width across close and reopen in the same workbench. Resizing
allows at least 300 pixels, caps the inspector at 70% of the frame and reserves
400 pixels for the conversation when the inspector shares its row (at
1100 pixels and above). Only visible navigation uses space in this row.
The divider exposes the same limits for dragging, arrow keys, Home and End.
Below 768 pixels the open inspector fills the viewport. If opening it
or resizing makes the focused control inert, focus Collapse inside the
drawer. Keep focus already inside the inspector. Crossing that breakpoint
keeps the primary tab mounted, including any draft and its focus.
Floating and split layouts end on entering the drawer. Floating
and manual fullscreen controls are omitted at that width. User
messages use a right-aligned bubble. The conversation and composer share a
centered reading column. In Chat the text width follows 64% of the conversation
pane, between 680 and 880 pixels when space permits. The composer keeps at
least 16 pixels of side clearance. Chat text sits 16 pixels inside each edge
of the composer, allowing space for the scrollbar. With a docked Session
panel the column shifts only as far as needed to clear the panel. The
panel may use only spare width, including the first layout after the
Inspector changes the pane size. The reply and composer keep their shared
width even before the panel switches between docked and closed. Statistics
and width handles follow the same horizontal position.
User bubbles occupy at most 70.2% of the chosen reading width, capped at
82% of the available column. Within a responsive layout, resizing the
window or growing the composer reflows settled messages without resolving
their styles again. Reading-width and Session-panel changes position the
column and size user bubbles without restyling settled message text.
Reordering inspector tabs also leaves settled message styles untouched.
Header controls respond to the local Session toggle.
The composer and text-entry inputs across the workbench omit unnecessary focus
borders and outlines while preserving validation borders and keyboard focus rings
on non-text interactive controls. The message
field keeps its accessible name across workspace and Session changes.
Each input event shares one text value between the draft, its actions and
suggestions. The [Session guidance](renderers.md) and the default hint
both yield during composition, after attaching files and during a command
claim. The default names the task or chat context, command shortcut and file or Session
mention. Choose the long or short hint from the editor's available width
in its current typeface and size. A blank composer uses its two reserved
lines for the full guidance when it fits, including at 390 pixels with the
default type size. Whether new or reopened, an empty composer keeps the
invitation to ask and names commands, files and Sessions in its compact
two-line hint. A docked editor uses the same compact wording when it fits
on one line. At the narrowest widths it labels only the command and context
menus beside their shortcut keys.
Separate each key from its label so the hint does not look like a
command or path to type. Keep the full guidance, including file and
Session mentions, in the accessible placeholder.
The visual hint must stay out of the editable text in the accessibility
tree. Without a workspace the hint prompts selection first. Changing
the hint preserves the draft.
The placeholder has a contrast ratio of at least 4.5 to 1 in
each built-in theme. The blank composer reserves two lines before it grows,
including on touchscreens. When touch targets grow, the header and blank
composer share the extra space so the card keeps its height and the empty
conversation stays centered. The docked editor can collapse to one line.
On narrow touchscreens the attachment and send controls keep the same
32 pixel circles inside 44 pixel touch targets before and after the first
message. The model button shows the selected model and, when known, its
reasoning effort. Only show the effort when both labels fit on one line. In a
narrow composer the permission control keeps the same shield as the menu.
Read Only shows a check, Workspace Write a pen, Auto a sparkle and Full
access an exclamation mark. The menu pairs the shield with a text label
and a description. The
model control keeps its name when the remaining space can show useful text
and falls back to its own icon when other actions need that space. The full
model and effort stay in its accessible name. When the route is unavailable,
show the model picker label while it fits. Use the same icon fallback in a
crowded row. The separate model setup action retains its visible label.
No extra model request is made to populate the caption.

The same scroll area contains the conversation and composer in blank and
active sessions. The header stays above the scroll area. Vertical scrolling
stops at the ends of the conversation without bouncing or scrolling the
enclosing page. In Chat the composer stays at the bottom with a 36px fade. Its height reserves space
for the Session panel, turn navigation, keyboard scrolling and a floating
Jump to latest control. The control appears above the composer when the
reader leaves the end. New output follows an end-aligned reader without
moving someone reading earlier history. Showing or hiding the running
status also preserves this choice. A burst of partial messages between
paints leaves the latest text visible to a reader at the end. The status
and final reply stay clear of the composer when following output. The
next prompt preserves the height of the preceding reply. If the composer
would leave less than 44px of conversation space, it scrolls with the
transcript. Keep the focused composer control and its focus ring in view
across this transition and while following new output in a short viewport.

A new conversation centers the workspace and composer in the same column.
The workspace and preset controls use 13px text in a 28px row. On touch
screens the active area extends 8px above and below each control. The
editor spans the card to its leading edge and insets text by 14px.
The initial editor keeps room for two lines on desktop. An active conversation
can use a shorter composer until the input grows.
The blank workspace picker and composer share the scroll area.
Leave 8px between the choices and composer on phones. Only populated
transcripts need extra clearance for touch controls above the editor.
In an empty Session the heading, choices, transcript cards and composer
share the same column and leave room for the docked Session panel.
The panel must leave every Add and completion option visible and
clickable.
Devices with configuration access can choose a Session mode beside the
workspace picker. Share the Host roster between the empty view and its
picker. Hide modes marked hidden. Offer Chat and Legacy modes according
to Advanced settings, keeping a saved or active choice intelligible.
Each available description appears below its preset name and is available
to assistive technologies. Touch targets are at least 44 px high. The up and
down arrows, Home and End move between available choices. Keep broken
presets and their diagnostics in Settings. Neither composer offers them
or shows a picker when the loaded roster has no usable modes.
Offer the default shortcut only if it names a selectable mode. Keep
displaying a saved choice even if the mode is no longer offered.
Escape returns focus to the trigger. A new roster or change
to Chat visibility retires open choices without changing the draft.
Use the current roster name for the chosen ID even after a rename. Return
focus within the picker to its trigger, or to the editor if the trigger
disappears. Preserve focus elsewhere.
A workspace draft keeps its staged choice across workspace switches. An
ordinary new Session uses the saved default, including Chat or a custom mode,
and otherwise starts in Agent Mode. Explicit authoring opens Agent Mode.
The picker follows the [Host mode classes](../../../crates/rsi/core/README.md).
Show coding view affects only coding surfaces. A single choice equal to
the current one needs no hero picker. The recorded mode uses a 12 px
label in the title row without raising it. Use the shared roster's name
and description when available, including for custom modes. A missing
entry falls back to the localized name or recorded ID without a request.
The accessible description and tap tooltip explain the mode or when it
was chosen. Preview it on focus or after 500 ms of hover. Keep the label
next to its title. Up to 540 px, clip the
name and center the glyph in a 28 px button with a 44 px touch area.
A fork inherits its source preset.

For a selected empty Session, the Host owner with configuration access sees
the effective mode when the Host returns an editable revision. The empty
view loads the roster once per connection and reuses it for other drafts.
Disconnecting or losing configuration access releases that roster. Reopen Settings
to read the current Host catalog. The menu offers explicit
presets only. Choosing another one compares the observed draft revision or
published control sequence and shows the accepted choice. The draft retry
stays within the draft. A published selection uses the sequence shown in
the picker once. A refusal retains the Host's choice and reports the error.
Closing the menu or changing the view retires its actions. No choice follows
an unrelated Session.
After a message is queued, the main composer offers the same picker while
the [published preset remains selectable](../../../crates/rsi/session-api/README.md).
Only a Host owner with configuration access can change it. A live revision
updates the button and retires the previous menu choices. The first
recorded Fact retires the control. The [queued hint](persistence.md)
appears only while both built-in Agent and Chat modes are selectable.
Update its language in place.
Changing their visibility does not count as a dismissal.

Devices with configuration access can browse Session modes in Settings.
Use “mode” consistently for choices, status messages and configuration
actions, including copy and delete. Show the localized built-in name
when a default is hidden. Preserve names supplied by the user.
The initial roster includes the current selection, revision and Legacy switch.
Keep one shared roster when the user reopens Settings during a save.
A catalog read may refresh the rows independently of the Settings version.
Within a Settings scope, keep the newest confirmed default and Legacy
visibility. A late save from a replaced scope cannot change the new one.
Keep a pending selection and its focus while a visibility change arrives.
Apply the current choices when the save settles. A source reader or guide
can stay open meanwhile. Release the list on disconnect and reload
the open section once per reconnect, including over a conversation with
history.
The introduction explains when the default applies and when it can be
changed. Built-in cards each occupy a full row. Advanced settings sits
beside the Built-in heading. Offer each visibility switch only when it
controls a built-in mode in this roster. A custom mode that shadows
one of those IDs stays independent. With no switches, omit Advanced
settings. Otherwise keep its popover and focus target mounted while the
choices change. A hidden
default stays selected until explicitly changed. When built-in Chat
is the default, its disabled switch explains how to unlock it. On a
non-owner device, explain who can change Legacy. Keep both instructions
readable at full contrast and include each in its switch's accessible
description.
The [Chat preference](../../../crates/rsi/client-preferences/README.md)
distinguishes a first use from an explicit opt-out. The custom group can
open an Agent Mode authoring draft without submitting text.
When cards are replaced or the section closes, the old cards can no longer
select a preset or open a source or guide. A reader that is already open
survives a roster refresh.
Each card has a radio for the default used by future conversations and an
independent source action. The whole card body selects its radio. Its
accessible name is the displayed name. The separate description includes
the ID when distinct, the complete description and any diagnostic. The
name uses the space left by the badge and ID, with at most 35% of the
heading reserved for the ID. Fine pointers show four lines of description
and expose clipped text on hover or keyboard focus within the card.
Touch shows all lines. The checked
state and default badge identify the current choice. A working built-in card
with a [shipped guide](../../../crates/rsi/core/README.md) also offers mode
details and usage guidance. The local reader opens with the preset list's
own controls. Each tab renders its shipped Markdown on first use. Usage
also shows an Example task card. The source editor loads only on a source
request and offers reload guidance if it cannot open.
Switching tabs uses the arrow keys or Home and End. Escape returns to the
initiating control. Neither opening nor reading help loads source, writes a
default or contacts the model. User, configured and broken cards keep the
source action without built-in guidance. A broken preset remains inspectable. A missing
default is identified without selecting a substitute. The write
updates only the default field against the Settings version shown. While the
write is pending the chosen radio retains focus and the other choices wait.
Mode help and source actions remain available. A source change during the
write refreshes the catalog after the selection settles. A conflicting or
unconfirmed write refreshes the selection for review without closing an open
reader or retrying the write. A successful explicit default change also
updates the editable blank Session shown when the action began if it still
occupies the main view. A refused switch leaves the saved default intact
and the refusal visible. Switching views, an already queued prompt, a
private workspace draft or an existing conversation does not trigger that
synchronization. Viewing a card loads the editor and reads the selected
source in parallel. The trigger indicates pending work and ignores repeat
activation. Moving focus away cancels the pending source request. Returning
focus alone never opens a reader, and a fresh activation starts a new read.
Read-only sources offer selectable TOML and a user copy.
The source is a keyboard-scrollable region named by the dialog heading.
Keep the literal line breaks. When a line extends beyond the available
width, arrow keys pan the source independently of Settings. Both axes
use the Settings scrollbar colors even without a hovering pointer.
The read-only view puts initial focus on Close beside Make a copy.
The header Close button remains available when the
footer turns into a copy form. Its ring stays clear of the heading even
when the touch target expands.
The copy action is secondary to reading. On narrow screens the new ID,
its hint and submission stack in that order. Short screens keep submission
beside the ID to leave room for a readable line in the source.
An unconfirmed copy closes the form and refreshes the catalog. The
notice names the requested ID so the user can check whether it exists.
Only a confirmed copy opens the new editor automatically.
Tab and Shift+Tab cycle within the active guide or source dialog. They skip
inactive pages, pending controls and disabled actions.
A writable source opens with its literal plugin switches when present.
The TOML view also supports broken sources. Switching views keeps one unsaved
draft. Each view keeps its own scroll position while the underlying
content is unchanged. Only the visible view participates in keyboard
navigation. Restoring the opened text clears the pending edit, including
when the textarea displays CRLF as LF. Returning to the original
switches from that text uses the opened form without another Host
request. Saving checks the source revision and compiler. Deletion requires
confirmation and checks the same revision. Conflicts and uncertain results
keep the draft available for review without retrying. Closing a changed
draft requires explicit discard. A pending write can outlive the dialog.
Leaving it requires confirmation and refreshes the roster and selection.
Confirmation keeps the editor inactive and initially focuses Cancel. The
editor scrolls beneath its title. The nested guide, source reader and editor
dim Settings uniformly with a black backdrop at 24% opacity in light mode
or 50% in dark mode. Buttons have 44 pixel targets on touchscreens.
Escape first cancels a confirmation. Repeated Escape cannot discard a draft
or dismiss a pending write. Only the current prompt can authorize an action.
Cancelling a prompt, replacing the form or closing the editor retires the
corresponding controls. A clean editor returns focus to its card. Leaving
the section or losing access retires pending reads and removes the dialog.
The column follows the available pane width when the sidebar or inspector
changes size. The blank heading identifies the developer preview. Its logo
wraps above the title when the two no longer fit together. A short draft
starts with room for two lines. Longer drafts
expand the editor up to fourteen lines, then scroll inside it. A short
viewport leaves room for the controls below the editor.
Its header offers navigation and one right-sidebar toggle button that opens the
inspector directly and hides while the panel is open on desktop. Conversation
views and export actions appear after attaching a Session. The attached
conversation has a heading with its saved title, using the same localized blank
or untitled label as its navigation row when unnamed. The heading stays visible
with the sidebar closed and follows renames without moving keyboard focus.
Selecting a saved search result outside the loaded directory page supplies the
title for both the heading and the current sidebar row.
The conversation header shares the conversation background. Navigation,
the title, active Jobs, the Session panel list, More conversation actions
and the Workspace Inspector opener share the first row. After a first Turn,
the title can include the fixed Session mode from the live Session projection.
This read-only label uses a localized built-in name or the recorded ID.
It requires no separate catalog or preset request. It disappears when the
projection ends. At 540 px or less, clip the text inside the 28 px button.
Retain the name for assistive technologies and show it on focus or tap.
The title can shorten to keep the controls reachable. Resizing the pane and
changing inspector tabs preserve the title, keyboard focus on retained actions
and the Chat and Trajectory tabs. Navigation and inspector openers appear or
disappear independently. Only controls owned by the header participate in
these updates, even if an extension uses the same action name.
The opener appears while the inspector is closed and expands it directly,
restoring the open tabs just like the inspector shortcut. Restoring a tab does
not start a new terminal or reset a review. The second row keeps Chat and
Trajectory (对话 and 轨迹 in Chinese) visible without an inline Open in split
button. Session plugins can add views. Keep the native tabs visible on
narrow rows unless explicitly unpinned. Additional views that do not fit
fold into More views. Keep the keyboard focus ring within the scrollable
tab strip. A resize with only native tabs keeps this menu open, within
the viewport and below the opener where anchor positioning is available.
The current folded view has a check mark. Opening a view
leaves its pin unchanged. Removing the active view returns to the built-in
transcript and preserves the composer. The More views button names the active
view when its tab is folded. A tab only references a mounted panel.
The transcript takes its name from the selected native tab, or directly
from the localized view name while that tab is folded. When
switching between Sessions, preserve the shared tabs and their keyboard
focus. Close the previous view and menu before binding new content.
The two rows normally occupy 76 pixels including the bottom rule. On touch
screens keep both rows at least 44 pixels tall. Extend the tab targets 12
pixels below the rule into the space above the first message and Session
panel. Leave the message and panel clear of the targets. Navigation, title,
panel, action and view buttons must leave adjacent targets clickable all the
way to the edge. Extra controls can wrap with the title at narrow widths. Keyboard
order follows the visible rows.
More conversation actions groups export formats, an Open in submenu for local
Session workspaces (when desktop applications are available), feedback, and
Service extensions. Build the choices when the menu opens. Place Open in
beside the parent when there is room. Left or Escape from the submenu
returns focus to Open in. On Desktop both
export formats stay disabled while the single native chooser or save operation
is pending, even if the menu reopens or the selected conversation changes. The
first enabled action receives focus when the menu opens. Escape returns focus
to the button. Opening the inspector moves focus inside it. Closing it returns
focus to the opener. Reselecting the active inspector tab keeps its contents
and selection. The workbench remembers
the Review layout and Wrap setting for its lifetime, including when
selecting a different file. Retain the visible diff page until the
loaded hunks change. On an explicit reopen, request the authorized
comparison before mounting the patch or focusing a tab, including Start
in either pane. Show only the loading status until the Host responds.
When the same parsed patch returns, its page and line index survive.
When CSS Custom Highlights are unavailable, code, Markdown and review
previews skip syntax and change highlighting, including background work.
Keep source text selectable and line numbers visible.
Count the 1,000 UTF-16 code unit limit on the line's content, excluding
LF or CRLF. Longer lines retain their sign and row background but omit
syntax and inner change colors. Within each displayed hunk, track multiline
comments and strings separately for the old and new files. Shared context
advances both. Unified shows that context once in the old file's colors.
Omitted lines between hunks can change either file's syntax, so start
fresh at the next hunk. Mount the whole page of selectable text and
line numbers immediately. Highlight the opening rows first, then color
later hunks as they come into view, including on a direct jump. Discard
processed inputs. Highlighting must preserve selection, line width and
scroll position. Closing or replacing a review cancels unfinished work
and removes only that review's ranges from the document.
A replacement pairs removed and added rows in order within a single
edit. Surplus rows never borrow a match from another edit, including
when a page starts inside a replacement. A partial replacement marks
the changed characters between the common prefix and suffix.
A completely replaced line already has a
background and a sign, so it needs no second highlight.
With wrapping off, lines of one kind within a hunk share a selectable text block. Empty
lines keep their line number and sign. Each gutter prints its source number once.
In Unified, changes show the removed line number on the left or the new
number on the right. Context keeps both numbers, even when they differ.
Split uses one gutter per side. Size the gutters for the largest line
number in the displayed hunks. Digits stay clear of the colored marker,
including when the source wraps. The Unified review fills the available
height beneath the controls. All hunks on a page share one horizontal scroll
position and one line width. The background
of a short change covers that full width. Each page starts at the
leading edge. Reset the scroll position on page and mode changes. A fresh
body already starts at the origin and attaches without forcing a layout.
Text selection excludes the line number gutter. A page shows up to 5,000 rows.
Up to 48 hunk headers fit on a page, including headers of empty hunks.
Within those hunks, up to 512 groups fit before the next page. This
keeps ordinary multi-edit hunks together and limits the number of
elements for patches that alternate changes on every line. A replacement
counts as one group, even when one side is longer. Layout and page
controls stay reachable while scrolling. File, page and layout controls
are at least 44 CSS pixels tall on touch screens. Changing the page or
layout starts at the top of the selected page.
Split aligns each run of deletions with the following additions before
paging, including replacements longer than a page. A context line occupies both columns and unpaired changes leave
the opposite cell empty. With wrapping off, Before and After are two named,
keyboard-scrollable columns for the whole page. Scrolling either moves
both by the same coordinates. When one side reaches its horizontal
limit, the other can keep scrolling. Long lines stay within their
column. Wrap fits long lines inside the pane. Keep one line number per
source line. Wrapped Split pairs each before and after line in a shared
row, so both sides grow to the taller of the two and scroll vertically as
one keyboard region. Switching Wrap retains the current page. Hunk headers
keep their full text in the code font with room for the gutter.
Switching layout keeps the current page,
clamped to the last available page. Reopening Review without a loaded comparison
requests it for the current Session. Refresh and new terminal actions
remain explicit.

Open file shows the current workspace version of the selected path in
Files, in the same pane as Review. When Git reports a rename, show the
source path in the comparison and open the destination. A removed file can
still be reviewed. Opening it reports the current file's availability.
Keep the recorded patch independent of that read.
Both Open file and eligible local launch actions retire when the user
selects another file or page. Keep the picker, page controls and actions
reachable in narrow panes. Loading the diff renderer keeps those controls
and their focus in place.

Service extensions opens a dialog for the attached Session. It loads one
catalog page on demand and lets the user select an extension, return to the
list or close with Escape. The selected extension uses the same plain text,
code, fields, inputs and buttons as declarative Session surfaces. Its actions
belong to the [Service presentation](../../../crates/rsi/ui-api/README.md).
Each click submits the displayed button value and current fields once.
The form remains visible and disabled until the action settles and a fresh
ticket arrives, in either order. A refresh cannot hide an uncertain outcome.
The user can check the latest result and decide whether to act again. Returning
to the list dismisses that status. Service failures and unsupported views
remain visible with a route back to the list. Changing Session or closing the dialog releases the
observation and discards its form. Closing returns focus to More conversation
actions when the original Session is still selected.

At 320 and 390 pixels the idle composer keeps attachment, permission mode,
model selection and Send on one row. Use the shield and accessible mode
name for every narrow owner picker, including Auto. Keep a gap of at least
6 px between the standard permission and model controls for tapping back
into the editor, even while the Session is busy. Each control offers a
44 pixel touch target.
The permission control and the installed `/permission` suggestion share one
chooser for the current [Session policy](../../../crates/rsi-agent/permission/README.md).
Before a Session exists the Host owner can open Permissions in a registered
workspace. The button previews the accepted default. The registry
offers configured choices for a new Session and the Host catalog for an
existing Session. Auto uses its own preset ID even though the sandbox
matches Full access. Opening, dismissing and cancelling confirmation keep the private
composer in place and create no Session. Choosing a mode uses one private
draft and the revision returned at creation. Only the resulting Session
projection identifies a selected mode. Unsupported choices surface the
command error. Sending and choosing again in that composer wait only for the
command response. Switching composers preserves a pending write without
blocking the next composer. A delayed policy observation leaves the last
reported mode visible.
An unavailable chooser leaves the slash input intact.
A non-owner sees the effective sandbox as a read-only label even in a narrow
composer. It has no menu affordance. An owner changes it at the displayed revision.
The same confirmation applies from the picker and the slash command.
Opening either uses the shared Auto settings observation. Changing Auto
availability dismisses the open Session menu, whose catalog belongs to
the previous choice set. The next open reads a fresh Session catalog.
On a blank composer update the configured choices in place. An unchanged
mode set and selection preserve the focused option.
Tab leaves the permission menu in the direction of travel and dismisses
it. Escape returns focus to the trigger. Escape, a different
Session or a replacement of the displayed revision cancels a pending choice.
A dismissed menu or dialog cannot submit to another composer, even if the
original composer is restored before a queued close event arrives. A
subsequent confirmation has its own lifetime.
The displayed mode, Session panel and workspace editing controls share the saved projection.
A permission update preserves the panel's other controls and keyboard focus.
Submissions leave the sandbox override unset so the Host applies the current
policy. An attached terminal reports its own OS sandbox independently.
A draft goes to the Host only through an explicit composer action or its
keyboard shortcut. Activating an extension control keeps the draft in
place. Incomplete fields in an extension cannot block sending the draft.
The composer follows the [profile submission preferences](../../../crates/rsi/client-preferences/README.md).
The workbench shows the submitted message while acceptance is in flight.
A message has one place in the [inbox display](runtime.md).
Next-turn inputs appear immediately above the composer in the main
conversation and each writable side conversation. Follow that pane's
reading column. Editing, resuming and restoring focus affect only that
conversation. Keep any recovered text in its own draft, including when a
side tab closes during a save. Show steering inputs in Chat below the running status. Show claimed
inputs above it while awaiting the transcript. Consecutive pending inputs
share the leading space of their group. This spacing stays local to the
inbox when settled messages enter or leave the viewport. Keep a submitted question
locked while its answer is in any of these locations. Show one row directly. Multiple items start
collapsed under a count. Expanding mounts the scrollable list. A pending
local submission shows its text with actions unavailable until accepted.
Queue labels mask recognized credentials without reveal buttons. Only
opening an item for editing loads the original message into the editor.
An open editor keeps its row visible as other inputs arrive.
The current queue
survives a reconnect or reopening the conversation. Stop requests cancellation
and pauses the queue. A new waking message lets retained input run first.
Two separate unmodified Escape presses within 500 ms in the same focused
composer or transcript region activate Stop for the running conversation.
A changed Session, completed Turn, pending approval or question, other key,
focus or pointer interaction breaks the sequence. Composition, terminal
input, dialogs, suggestion lists, menus and open overlays keep their own
Escape handling.
A paused queue offers a primary **Resume queue** action at its header,
including while collapsed.
The action binds the displayed Session and Control cursor. A lost reply
keeps that operation available for an identical retry. A newer Stop never
inherits the earlier operation. A newer paused snapshot offers a fresh
Resume action even if the successful reply arrives out of order or the
intervening running snapshot never reached the view. Activating a queued item reads
that exact message. A single text block can be edited inline. Enter saves,
Shift+Enter inserts a line, Escape cancels and IME composition keeps control
of these keys. Removing other inputs leaves the surviving rows attached.
The inline editor keeps focus, selection and unsubmitted text without
a blur and refocus. A Control update that only changes the pause cursor
leaves the input list alone. Changing languages updates the open editor,
queue label, pause notice and retry action in place. Keep the edit and
the original retry operation. Mixed content remains intact and can be withdrawn as a unit. An edit preserves the
original delivery and invocation settings. Editing or removing a pending
message never cancels a turn that already claimed it. A stale edit cannot
replace the newer message. Closing the editor restores keyboard focus to the
slot, another queued input or the composer when the queue is empty. A
rejected edit retains the proposed text and leaves focus inside the editor.
After a lost or mismatched [mutation receipt](../../../crates/rsi/session-api/README.md),
look up that operation once. If its outcome remains unknown, keep the
exact request in this editor. Offer an explicit retry of that save or
removal, or Close to leave the queue unchanged locally. Closing does not
undo any accepted operation. Never store or automatically resend this request.
If an input is withdrawn, replaced or claimed while being edited, append any
unsaved nonblank changes to that Session's in-memory composer draft. Switching
Sessions follows the same rule. A pending save first resolves its own outcome.
A successful save and an explicit cancel never duplicate the edit in the draft.
Submissions and cancellation use
Host history and live observations for turn activity. A rejected message
leaves the current turn's controls available. The composer leaves its busy state when it observes the
turn end. While a turn is active
the primary Send control describes its delivery. The other
delivery is available to touch and keyboard users. Repeating an uncertain send
with the same text and ordered file references retains its original message ID,
delivery and call settings. Renaming an attachment starts a new message even
when its contents are identical.
The composer places Add and permission controls at the start of the
toolbar, with model selection and Send at the end. Add opens the command
list at the current selection and keeps focus in the prompt. Its file picker
accepts multiple files and is available while the Session catalog loads.
The file input stays mounted until the picker returns or is canceled.
Opening the list and choosing files preserve the draft and selection.
Escape or pressing Add again closes the list. Trigger lists float above
the composer, span its width and scroll inside the available conversation
area. At a viewport height of 320 px, a long draft in a blank conversation
still leaves room for a full touch option. Add shows action descriptions
first, with slash names as shortcuts.
Edits to the same `/` or `$` query filter one catalog locally, even while
the read is pending or when no rows match. Only the latest query populates
the list. Dismissing the picker, leaving the query or replacing the draft
or Session discards the catalog. File suggestions query the Host by path.
Typing a slash puts the command names first. When the query names a command
exactly, that command comes before partial name and description matches.
Enter accepts the highlighted row. Add and slash completion share the
localized actions for Goal, Plan and permission selection. Identify them by
their registered contributions. Other Session commands keep their supplied
descriptions. Short names leave room for the description, with longer labels
and paths retaining priority. Opening a list leaves the controls in place.
Pointer hover stays distinct from the option selected by the keyboard.
When the two groups
would overlap, the trailing controls wrap together and remain aligned to
the end of the composer. The running main and side composers show Stop
as a square in a round button. Send and Stop use the control accent
with at least 3 to 1 icon contrast in both themes. Keep Stop’s localized
accessible name and explain the owner restriction when disabled. Hide the disabled Send
arrow while Stop is present. Keep Stop available alongside a sendable
draft. In the main composer expose the alternate queue or steering
action only when the delivery choice applies. Keep the primary arrow at
the end. At 320 px the standard busy touch controls fit on one row,
with distinct 44 px targets. Extensions and longer controls may wrap.
An ordinary draft needs nonblank text or
attached content before Send becomes available. Replacing text with whitespace,
including a committed composition, updates Send and the alternate delivery
action even when the draft length stays the same. A pending upload
keeps the draft editable, disables sending and explains the wait beside
the attachment controls. Once
a conversation has entries, the transcript scrolls above the composer.
Chat and Trajectory share durable conversation entries and a live tail.
A named streaming Tool starts as a preparation row. Only a recorded Tool
start enables the running disclosure. The result supplies its settled view.
Keep the ordinary glyph through all phases. Use a dotted underline for a
file or Web link. Its target fits the text subject to the touch minimum.
Even during preparation, expose complete links as enabled controls
independent of the disabled disclosure. The rest of an enabled header
toggles its disclosure. Shorten a long path, URL or description with
an ellipsis before wrapping the Tool name. A hovered or focused local row offers
Inspect to reveal the original call in Trajectory. With the row open,
keep that action visible after the output. The same controls work for
nested calls. On touch screens reserve an independent 44 px target for each
group, reasoning, context, system and tool disclosure and its Inspect action.
Keep these targets clear of adjacent rows and message actions. In Chat
use the spaces between consecutive process rows for their touch targets.
Keep the open Inspect pill 22 px tall within a 44 px target. Its hit area
starts below the output and ends before the answer. Wrapping action rows
must leave the last button clear of the composer.
Step groups lead with a disclosure chevron. Name up to three distinct
Tool activities in display order, including nested Program calls even
when folded. Indicate additional kinds without listing every call.
Context alone keeps its own title. With Tools it gives way to their
activities. Use neutral labels so a denied action never reads as executed.
For a settled group with only reasoning, label the group Analysis and
the individual disclosure Think.
Chat groups Program subcalls beneath their coordinator in admission
order. Align the child guide with the coordinator title as text scales.
Limit indentation in narrow panes so nested actions remain usable.
The header shows the common activity or Tool call for mixed actions,
the count for several calls, and the authored description. One Inspect
action on that header identifies the settled coordinator. A
keyboard-operable disclosure shows source and result,
then up to 24 children. For larger groups start with 20 and double the
visible count on each Show more. Verbose keeps the group open.
A subcall without its coordinator stays visible in settlement order.
Trajectory retains the original Fact order. Backward paging or reopening uses
the same parent effect identity as the live Turn.
When a model attempt commits, its last visible text and reasoning stay mounted
until the durable conversation record arrives. A commit marker without earlier
output creates no row. Abandoning an attempt removes its live preview.
Each accepted direct prompt and each claimed human mailbox message has its own
row, including steering messages delivered during the same turn. A claim
replaces the optimistic row for its message ID. Runtime and plugin context
are separate from human conversation input.
In Trajectory the number on the first record of a multi-record Turn
folds or opens that Turn without scrolling past the number to follow
newly exposed records. The first record and any terminal issue stay
visible. Turns applies to all Turns, including ones outside the virtual
window, and resets individual choices. A search shows matching records
regardless of folding, leaving those choices intact. Inspect from Chat
opens the requested record and its containing group without unfolding
unrelated Turns. These choices belong to the current Session view.

Trajectory can filter the loaded records by message text, reasoning, tool name
or textual tool output. Filtering is local to the open view. The list receives
only matches in their original order, including new live records and earlier
pages. Filtering out an open tool releases its mounted output. Clearing the
query restores the rows and their disclosure state. Show the no-match
status below the toolbar in place of the timeline. Keep the search field
in position when results disappear or return. When a keyboard shortens
the viewport, keep the focused field and its status visible.
The Calls action
expands or collapses Tool results, including results outside the visible
window. If any loaded result is open, Calls collapses all results. If all
are closed, it expands them. Its plus or minus glyph, pressed state and
tooltip reflect individual changes even while some rows are offscreen or
filtered out. Individual overrides survive filtering, scrolling and a switch
to Chat until the next Calls action. Leaving Trajectory clears the query.
Trajectory includes each recorded language request, even a Tool-only
reply, retry or compaction. A request split across pages occupies one row.
Opening its details reads the recorded configuration, system prompt or Tool
schemas for that intent on demand. Resolve earlier references through the
Host. Show an unavailable section honestly. Display first output and
elapsed time from the same attempt as its token counts. Do not infer
attempt timing from adjacent conversation rows.
The Trajectory tab owns its virtualized tables, toolbar and disclosures.
Name inherited history separately from the current Session. Each table
reports its full loaded row count after filtering and folding. Give mounted
rows their one-based position in that table, including in the accessible
name of each icon-only inspector action. Mount the toolbar and timeline
only in the selected native view. Preserve the current
Session’s choices when switching to Chat and back. A record disclosure controls
only its content cell. For native User and Assistant messages the expanded
body visually replaces the text preview. The disclosure keeps its masked
preview in its accessible name. Keep the role and a collapse indicator next
to the body in wide tables. In compact tables put the controls above the
message so the body can use the time and inspector columns too. Keep an
imported record's source visible. Opening a long record keeps its disclosure
control in view. That cell keeps new reply text hidden while collapsed.
Opening a context or system prompt record goes directly to its inspector.
Show the source as plain text, with producer names for prompt sections.
One on-demand read supplies both that view and the raw JSON. Collapse,
replacement and unmount cancel the read. Inherited rows may only show
the local projection.
The toolbar clears the selected-tab indicator by one CSS pixel. Keep the
inspector action in its own column so it never obscures a preview or elapsed
time. Reveal it on focus or
hover and leave it visible on touch. On coarse pointers, toolbar controls,
record disclosures and inspector buttons have independent 44 px targets.
The timeline sits
immediately above the scrollport, with bottom clearance for the composer. Share the
scrollport and row anchors with Chat. A tab switch never repurposes or
prepares a Chat article as a table row. Conceal detached credentials and
release mounted Tool content. Reopening a retained Chat row restores its
disclosure state. Each numbered Request row corresponds to an actual
recorded attempt in loaded Fact order. Keep the request number visible at
compact widths so repeated calls to the same model can be distinguished
before opening details. The selected request remains marked while its
inspector is open. Never synthesize system instructions
or sample a new clock or directory to describe a historical request.
The resizable inspector opens one selected record at a time. Its separator
reports the displayed height as a percentage of the viewport. Up and Down
resize by 24 CSS pixels from the actual edge, including fractional positions.
Dragging uses one pointer. Enter or double-click restores automatic height.
Resizing and resetting leave the inspector text unselected. The text itself
remains available for copying.
A prepared prompt uses the same source name for the preview and search.
Its presence in a page cannot establish whether the prompt is the first or
has changed. For requests the inspector can compare two consecutive loaded
prompts or show the Host's Tool schema comparison. Removed and added lines
use distinct decorations and readable text colors in both themes. Fetch full sections only on selection.
Show the recorded first-output delay and output tokens per second only
when the corresponding measurements are available. Exclude the initial delay
from generation time. Never extrapolate missing timings or read a parent's
intent through a child Session.
The compact table includes the role, Turn boundary,
elapsed time when known and a short preview. A Turn number occupies its
own column, including when filtering removes the fold action. Keep the
same compact number and localized accessible name in both cases. Leave
the full number clear of the role and request labels. Show an imported message’s
source above its preview, including when the role collapses to an icon.
Keep the role, source and masked preview legible independently.
Show a recorded unsuccessful
Turn outcome once at its boundary, even when the first message is the only
record and the model never ran. Expanding a record keeps that status visible.
Label System records by their
source. For added context, show and search the same localized source or
trigger as Chat. Keep the same credential masks as Chat. Inspect in Trajectory
selects the same message, opens it and moves keyboard focus to its row.
The timeline separates input, model and tool activity. A click or the arrow
keys select a recorded row. Drag to select a range and use the wheel or
keyboard plus and minus to zoom. The wheel anchors at the pointer. Keyboard
zoom keeps the selected marker in view. Redraw the plot in the same frame
that resizes it, including when the reset button appears or disappears.
When a scale change or a history
update moves a visible marker outside the plot, follow it without resetting
the zoom. Preserve a range intentionally panned away from the selection.
Pan a zoomed range with the secondary
mouse button or Shift-drag. A pan never selects a record. A brush or pan
belongs to its initiating pointer. Cancelling capture discards the brush.
The reset control sits beside the plot so the rightmost records remain
selectable. Reset, 0 and Escape abandon an in-progress gesture and restore
the full range. Browser zoom shortcuts remain available. The first arrow
moves from the announced record. Changing the
time scale, hiding subcalls or appending history keeps the selected record
and announces its current index while that record remains visible in the
same history. Changes to inherited records update the timeline even when
the local history is unchanged. Filtering to one record shows it at full
width.
Equal widths show order. Duration scales the
intervals between observed Fact timestamps. A missing timestamp or a
backward clock provides no elapsed time. The Turn total, when available,
uses admission and normal completion. Never attribute a gap between
settlements to a single operation.

Search includes the loaded records in collapsed Turns. Controls can fold
Turns, tool results and subcalls. Keep their toolbar positions stable and
disable each action until the loaded history, including inherited entries,
has something it can fold. A search or virtual scroll does not remove targets.
Inspecting a hidden subcall from Chat reveals
its group. While any group is open, the bulk action offers to hide subcalls
again in one step. Keep Wrap lines with the inspected
code or JSON. Opening or closing an inspector leaves the search field
in place. The wrap choice applies to the next inspector in this Session
view, including after a switch to Chat and back. A row disclosure
reveals the full message and its actions. Tool rows open their existing result
disclosure as compact rows (24 px with a fine pointer) with a leading tool
glyph (swapping to a down chevron on hover while collapsed and an up chevron when expanded, without a
native marker or left border bar). Structured data expands one branch at a time,
in pages. Never stringify a record just to show its collapsed preview. Inspecting
the arguments of a local program reads the original intent on demand. For
`run_code`, show the highlighted TypeScript body and the original arguments
as alternative views. The local Chat disclosure shows highlighted source and the
program's returned JSON or a concise failure. For a program with nested
calls, show a returned error as a localized text label on the program row
even when collapsed. Keep the error detail in Source and result. A
Program header follows the current description and result, including
removal of an earlier description or error. Changing language updates
the failure label, review shield and Inspect action in place. Review
labels use the Turn usage text size. Their shields scale with that
text, keeping the status readable at enlarged sizes. Preserve keyboard
focus and expansion while the call remains mounted. The Turn
outcome independently records a stop or interruption. In either pane, opening
a shell, program or subagent disclosure can request that Session’s original
intent once when its command, source or task text is missing. Resolve the
execution mode before requesting live shell output. Inspect opens the
matching Trajectory record. An inherited row cannot use its coordinates to read
the current Session. Expanded tool results use recorded output. Shell results
render a rounded terminal card (`[data-terminal]`) with a run-state dot, working
directory prompt label and authored command lines (`[data-terminal-banner]`), a
sticky Copy action with a 44 pixel touch target and scrollable ANSI-replayed output
(`[data-terminal-output]`) or a localized no-output placeholder. Wrap both
the directory name and command inside the space beside Copy. Keep every
authored line readable even when the directory alone is wider than the
card. Prefer the authored description in its row. For the fallback summary,
read only through the first nonblank command line and trim surrounding
whitespace. Give this line the same text direction isolation and title
whether it comes from live metadata or a recorded intent. Keep the complete
command in the terminal. Show a compact error dot and the recorded code,
signal or explicit missing exit code once on a failed foreground
command's disclosure row. Its terminal banner retains the run-state dot.
Promoted, spilled and background receipts without a foreground outcome
stay statusless. The open running command previews its current output.
The command and its output follow Code font and Code font size in Settings
for both foreground tools and background jobs. Font changes keep an open
output stream attached. A long completed block folds its middle while
preserving the first and last lines and full Copy content.
A collapsed file read names the path from its result. Byte reads use the recorded page
heading, including its byte range. Expanding either read shows the returned
page. Searches keep their coverage notes, patch results
display only the recorded hunks, Web results show the recorded sources, and
Todo results list their declared states. A successful Present row names
its recorded files and opens only reachable workspace targets. A Skill
row names the skill and shows its recorded output without a catalog lookup.
Document render, convert and recalculate rows identify their input, never
a temporary output, as the file to open. [Subagent tools](../../../crates/rsi-agent/tools/README.md)
use the leading agents glyph and localized titles. A summary distinguishes
fresh and forked tasks, availability of input, tree size or message target.
The tree displays the root and counts only its descendants. A recorded child Session ID can open in the
sidebar. Details show the recorded fields, states and task text. The model
catalog shows deployment and model names. A successful `report_result` disclosure
shows the submitted JSON object. An external Agent start, follow-up, cancel
or close receipt names the operation, endpoint, state observed at that moment
and local conversation ID. These snapshots do not imply a live connection,
an accepted permission or a successful task. History and unrecognized
receipts retain their original output. An unknown tool retains its textual
or structured result. For Tool images, the [recorded gallery](renderers.md)
keeps the media information readable alongside text or structured output.
These recorded outputs require no follow-up read.

A running `ask_user` row shows that the tool is waiting for a reply.
Opening it shows the prompts. Only the active question card accepts an
answer. The settled disclosure is labeled Your reply. It pairs answers in request order with
the [projected prompts](../../../crates/rsi/session-protocol/README.md).
If the prompts are missing or the counts differ, number the answers
without guessing a match. Keep replies out of the collapsed summary.
Use the user-message credential mask on replies, reset reveals on close
and keep line breaks. Malformed and failed results keep their original
output.
Changed files use the recorded comparison for that Turn. When available
the row shows additions and deletions and a hover or focus preview of
the recorded patch. Opening the file is a separate action.
The session-scoped `tool.call.toolview` outlet selects by recorded tool
name while the disclosure is expanded and mounted. Closing or unmounting the
row releases the view. Trajectory summarizes the first 1,024 code units of
an assistant message in at most 240 code units of text plus an ellipsis.
Once the source extends past that prefix, appends to the same stream update
the open body without reparsing its preview. Recompute it after a correction
or a switch from reasoning to reply text. The summary uses link labels,
image descriptions and code in one line, without loading media or activating
links. A user-message summary ends at its first masked value.
Returning to Chat restores the full messages and preserves their controls.
Their tab list exposes the current view and labels the transcript panel.
Left and Right switch views with wraparound. Home and End select the first
and last views. Switching views keeps focus on the selected tab.
Messages displayed the same way in both views retain their controls and
the user's disclosure choices when the view changes.
Above 160 Chat rows or 32 Trajectory records, virtualize the list with
dynamic per-mode measured heights and exact flex-gap spacer math
so only the visible viewport window plus overscan mounts at a time. When
scrolling or measuring the rows changes that window, render only keys
entering it. Keep mounted controls and their bindings intact. Updating
the list refreshes the displayed items even if their keys are unchanged.
A frozen projection of immutable rows permits reuse of its unchanged
prefix's keys and geometry. A mode, gap or measurement reset invalidates
the corresponding geometry. Mutable lists always refresh their inputs.
When history changes, Chat reuses complete turns whose ordered entries are
unchanged. Retain their displayed rows while policy and folding boundaries
agree. Manual disclosures, per-turn usage and action availability use the
current observations. Appending to a turn or replacing one of its entries rebuilds it
from the start of that turn. A prepended page can move those boundaries.
Opening a conversation or switching views near the bottom synchronously mounts the tail
window at the scroll bottom. Read the old scroll position before changing
the selected tab or the Session panel inset. Move the tab stop before updating
the selected styles. Apply the destination panel inset, composer statistics
and reading width together before positioning the rows. An opening with no rows keeps
its initial anchor for the first content. The opening anchor does not
require measuring the empty transcript. A jump to the end also keeps the last row in
view while the visible range and spacer heights change. Preserve the
reader's distance from the end when a layout pass temporarily shortens
the list. A reader within 25 CSS pixels of the end follows
incoming text through large updates. Moving farther up releases that position
until the reader returns. Scrolling back has the same effect as Jump to latest.
Measure the 25px threshold from the end of the list, including after a
manual return. The current position before a text update decides
whether to follow even if the scroll event has not arrived. Keep the last
laid-out end while the reader is away so a return immediately before a
streaming update is measured against the text they could see. Sample the
end after layout, independently of the number of incoming fragments.
Moving focus to a transcript control establishes a position in the current
content. Pending growth must not scroll that control out of view.
When switching views or loading earlier history in the middle, keep the
first visible row and its offset from the viewport top if the row is shared
and the new scroll range permits it. This applies to inherited and local
history, including lists short enough to fit entirely in the DOM. Locate
that row by its position in the ordered column. The number of row rectangles
read grows at most logarithmically with the mounted list length. Spacers have
no record identity. A keyed jump aligns its row to the viewport start when there is enough content below
it. Changes to estimated heights above the anchor move the render window and
scroll position together so the destination stays mounted. Pointer hover, keyboard focus, or primary-button
`pointerdown` on an unselected sidebar conversation may warm a single bounded
in-flight history page request without mutating selection or UI state until the
click commits. Rows holding
keyboard focus, an active pointer drag, or a non-collapsed text selection remain
pinned while scrolling, and Up/Down arrows step across adjacent virtualized rows.
A full switch of the mounted rows detaches the previous text selection.
Do not query the selection when the mounted set is empty or being replaced
as a whole. A pointer drag keeps its row pinned through a switch.
If a focused message action remains available after a language change,
keep focus on that action in the same mounted row, including a Turn footer.
Scrolling keeps translated controls mounted while their rows remain in view.
Turn and subcall disclosure elements live with their mounted rows. After
an unmount the transcript retains the user's choice without retaining
those controls.
Receiving a model delta updates the live tail. Settling the attempt replaces
it with the durable entry in the same store notification.
Only conversation-purpose model output appears as an assistant reply.
An empty settlement clears its preview. Each preview stays visible until
its own settlement is read, including when a later fact is already durable.
Receiving a commit marker alone preserves the mounted reply.
A settled Turn has one footer after its last visible work. Copy preserves
the answer's Markdown source. Feedback, usage, elapsed time and Branch stay
at this tail when intermediate work expands. Omit actions with no source.
Use the [Host branch rule](../../../crates/rsi-agent/session-protocol/README.md#branch-cuts)
for Branch and the sidebar fork. A crash interruption alone leaves a visible
but unavailable Branch button. Hover, keyboard focus and tapping that
button explain the interruption without initiating a branch. Escape
dismisses the explanation without moving focus. An open Turn has no
settled footer.
Message, code and terminal copy buttons confirm the clipboard write in
place for one second or indicate that it failed. A terminal card uses the
same clipboard route as the rest of its window, including in side
conversations and the Jobs drawer. Both outcomes leave the button
focused when invoked by keyboard. A repeated click during the same write
does not send it again. A streaming code block copies the text visible at
each new click, including changes made while an earlier write was pending.
Copy feedback belongs to the mounted button and never enters the transcript.
Display → Personalized recommendations controls action cards in Chat. Turning
it off leaves the original Markdown fence and avoids plugin decision reads. It does not
change a recorded decision or undo a completed action.
An optional action card follows a normally completed Turn on its own root
Session. The first valid `action-card` fence in an assistant answer
offers a title, brief, action and details. A nested code example, quoted
example, inherited answer, child Session, partial Turn or interrupted answer
cannot offer an action. Chat replaces the proposal fence with the card.
The offer stays available when intermediate replies fold away.
Trajectory and Copy preserve the original text. The model cannot trigger a
write or submit another prompt by proposing a card.

The user can dismiss any proposal, including an unavailable action.
`create_personalized_page` offers a right sidebar, Session tab, global page
or a written placement request. Keep a visible location label next to the
picker, including while editing a written request. A simple page renders the
proposal's Markdown without executing code. A page in the right sidebar
temporarily replaces the inspector and fills the workbench on compact
screens. The pane
container uses this layout only while the page is open. Closing the
page or switching Sessions restores the surrounding panes.
A Session tab opens beside Chat or in
More views. A global page opens from the left sidebar alongside Plugins and
Automation tasks. Escape returns to the conversation and the Open page button
when available. Keyboard users can cycle through every placement without
leaving the picker. For a written request, Tab moves to the text field.
Switching placements on the card keeps its unfinished text available.
Adding the request opens an editable Agent Mode workspace draft. The
original Session keeps its proposal, and the draft waits for the user
to send it.

After the approved answer loads, its navigation entry stays available even
when the answer scrolls out of view. Undo, switching Sessions or disabling
recommendations withdraws the entry and its content. Pin changes for these
entries last only while the source Session is selected. Reopening the
Session restores the approved placement without copying content or titles
into browser preferences.
`enable_official_plugin` and pages naming an installable package resolve only
against a signed index selected by the operator. The card shows the actual
repository, package and dependencies before installation. Installation uses
the exact [review](../../../crates/rsi/configuration-api/README.md) and one-use
operation ID. Lost replies require checking the existing operation. Undo checks
the exact installed manifest. Neither model text nor a link selects an index.

The answer remains the proposal. Only explicit decisions are saved through
[Session plugin records](../../../crates/rsi/session-api/README.md).
Receipts are scoped to their originating Session and answer. An operation
uses the displayed record revision, including for undo or restore. A newer
decision wins a conflict. Reopening an answer or changing Sessions never
reapplies a previous edit. An unreadable decision prevents actions on that
answer alone. A local edit keeps other controls and their focus intact.
The focused confirmation stays inside the visible transcript.

The `rsi.action-cards` producer replaces its bounded Session checkpoint
on an explicit decision. It stores the originating Session and current
decisions keyed by the answer Fact sequence. Restoring a dismissed offer
or removing a created page clears its decision. Proposals, page bodies and
an event log of clicks are unnecessary. Reading a card loads this state
once for the selection. A page can be reopened at the chosen location
from its receipt. Changes to a separate Host Profile first reserve the
reviewed decision, then replace it with the result. A lost reply between
those writes leaves an unresolved receipt with a link to inspect Plugins.
No further source mutation follows an unresolved result or a rejected
reservation.

Chat marks older messages with `data-actions-reveal="hover"` from the
full history, so scrolling the latest mounted row into view never promotes
it to the newest message. Focus reveals the same actions. Open usage
readings and the selected change comparison stay visible. Touch screens
and the newest message of each role keep their actions visible. Flow rows
start 4px apart, with 12px at reply boundaries and 16px around the completed
turn disclosure. The extra space belongs to the measured row. Feedback controls
expose their selected state to assistive technology.
First hover, keyboard focus or activation reads that answer's saved rating.
The two controls share that read and show the selected thumb filled.
A matching click retracts the current version directly, including on a cold row.
A different rating opens the form. A late read can update the saved
rating on an answer hidden or covered by a drawer. Open the form only
if the answer remains visible and interactive and no modal is open.
The operator can submit a rating alone or include a category and an
optional note. Only the observed version and
rating stay with an interacted answer in memory. Changes leave transcript
entries and their focus intact.
The seven category buttons expose selection with `aria-pressed`. Choosing
the current category again clears it. A bare `/feedback` or Give feedback
in the header action menu opens the same form for the selected session
without rating a reply. A brief status over the composer acknowledges
a recorded submission. Failures leave the open form editable. The
dialog preserves nonblank message notes verbatim. A concurrent edit shows the current result and leaves
the operator's draft available for review. Closing the originating view closes
the dialog and keeps late replies scoped to their original answer.
The selected Session's observation controls the Stop button. Refreshing
recent conversations updates their directories and activity order.
Choosing the already open, connected Session in the sidebar or title search
keeps its transcript, live subscriptions and turn-specific composer settings.
A failed attachment can be retried from the same row. Reconnection and draft
promotion reattach to the Host. The durable observation determines whether
the Session is still attached. An error from a separate workbench action
preserves the attachment and its composer settings. Dismissing an observation
error leaves the Session available for a fresh attachment.

The selected Session observes pending interactions. Its initial snapshot and
subsequent changes supply the approval and question cards. An approval shows
the requested action and reason. For a descendant's request, identify the
subagent visibly and in the decision group's accessible name. Use its
Session ID and any task name already available in the roster or an open tab.
Explain that saving the decision applies only to that subagent.
Where the Host supplies a prepared review,
the operator can inspect its arguments, working directory, requested sandbox
and supplied execution location before deciding. For Bash and PowerShell
the prepared command appears in a terminal block with its literal line breaks
and quotes intact. Separate the foreground wait from the execution limit.
Use whole seconds when exact and milliseconds otherwise. An unset limit
allows the command to run until exit or cancellation. Keep every additional
argument or unrecognized timing value visible as literal JSON.
For `run_code`, separate the program description from the literal TypeScript
source. For `read`, show the prepared path as a quoted string so whitespace
and control characters stay unambiguous. Keep the tool name beside the
localized action in both cases. These previews never execute a program or
fetch the file.
Patch previews distinguish removals and additions. Replacement previews
show the two supplied strings in order, with no read of the working tree.
Show any remaining tool arguments as JSON. For requests with full access,
show the risk of changing files outside the workspace beside the decision.
Within the approval card Enter accepts and Escape declines the current request.
Focused buttons keep their own Enter action. Key repeats and modifier chords never authorize an action. Typed input, text composition,
menus and dialogs retain their keyboard handling. Standard tool and policy
wording follows the selected language. Custom reasons are displayed verbatim.
Both buttons address the exact owning Session and
request and are disabled while a decision is being sent. A transport failure
leaves a still-live request available to retry. Distinguish an accepted
answer whose rule failed from an unknown result. Direct the operator to
the owner's permission rules when a save cannot be confirmed. A successful
save clears the previous warning for that action while preserving newer
or unrelated errors.
An unavailable receipt dismisses the
stale request and tells the operator it has ended. HTTP-only access reads the two lists independently.
Pending questions, approvals and reviews follow the active composer's column
when the Session panel is open or the reading width changes. Question cards
use the transcript's 16-pixel inset except where that would squeeze actions
on the narrowest screens.
Question cards render an elevated `R20` composer takeover (`--rsi-elevation-panel`
on `--rsi-surface-layer-2`) with a single collapse action, `20x20` numbered
or checkbox option rows with `(Recommended)` badges, an inline custom free-text
answer row, and a footer with a question pager (`1 / N`) and Submit/Next.
During takeover, the input and its readings hide together. Dismiss open
composer menus, usage details and file drop targets. When the question
leaves, restore the current Session's readings without another history or
metrics read. Same-Session controls stay mounted.
Skip advances to the next unanswered question in order, wrapping after
the last prompt. It never sends an empty answer. If an earlier answer is
missing, the last page offers Next to return to it before submission.
On touch devices the answer editor uses 16 px type.
When a phone keyboard reduces the available height, bound the question and
its controls together. Scroll the answer choices within the card so the
collapse action and footer stay reachable, including while typing a custom
answer. Keep a full touch target for Submit even with the compact visual
inset. Long documents scroll within the card. Answers and decision buttons wrap
within the visible column and keep the same controls across a resize.
Switching conversations scopes outstanding answers to their original Session.
A live countdown uses the Host deadline. Take time requests a hold across
clients. Only the Host settles expiry. Multi-question cards show one prompt
at a time, with progress, Back and Next. Answers survive paging, refresh
and reconnection for that request using [tab-local draft rescue](persistence.md).
Closed reviews keep their binding and feedback in memory.
Ordinary questions preserve nonblank answers including whitespace and line
breaks. Custom answers grow to six lines before scrolling within the field.
Shift+Enter inserts a line break. Enter activates the current footer action
unless an input method is composing text. The accessible form name includes
the current position for multi-question requests. Show the selection hint
only for multiple-choice prompts.
A single-choice selection advances to the next question. Multiple-choice
questions allow independent selections and explicit advancement. The last
question always requires Submit. A custom answer remains editable. Combine multiple
selections in display order and append any nonblank custom answer per the
[question contract](../../../crates/rsi-user-questions/protocol/README.md).
Options
communicate selection visually and to assistive technology. A pending submission locks the
answers, suggestions and submit button together. A failed send restores the
editable answers so the operator can retry. A closed
review displays the complete submitted text, its offered decisions and optional
feedback. A plan chip opens the matching document in the inspector without
sending a decision. Reuse the recorded plan tab when its title and body
match exactly. A review outside the loaded history or in a side chat opens
the submitted text directly in a temporary tab. A side chat never resolves
file links against the main Session. Only an explicit decision sends the displayed binding and choice ID.
The binding stays in the live request and answer handling. It never becomes
a DOM attribute. Retired controls cannot submit a decision. While it is
being sent the choices are disabled. A rejected answer leaves the
feedback editable. A replaced review opens with its own text and controls.
The conversation opens at its latest fact page. Load earlier messages reads
the preceding page and preserves the reader's position, selected session
and live turn. Only sessions with inherited history mount a separate list
and separator for it. Streaming a reply leaves the history controls and
any inherited history separator in place. Active replies follow the current
history in its virtual list. Text changes in Chat update the mounted reply
without rebuilding the history projection. An older tool intent can name a
result on the following page.
Matching a conversation to the workspace selector uses its registered
identity or its original directory on the same execution target. A working
directory change affects the displayed path. Equal path strings on different
machines identify different workspaces. Workspace review uses the Session's
original execution target and path, including when its registration is absent
from the client inventory. A review opened during attachment uses those
coordinates when they arrive.
When the workspace list arrives after attachment, only the attached Session's
registered identity or original coordinates can select its workspace plugins.
Only a registered Local workspace offers Rescan and observes its plugin
directory. Switching to SSH or leaving the workspace closes that observation.
The Workspace tab then directs the operator to select a Local workspace.
The Local workspace's subscription delivers its initial plugin inventory and
later changes. If observation is unavailable, the workbench reads the inventory
once. Opening the plugin inventory or choosing Rescan checks the files on disk.
A newer observed inventory supersedes an outstanding read for that workspace.
While another Plugins tab is selected, inventory changes update the model.
Replacing an inventory or changing workspace or edit access retires its
Rescan and approval actions immediately, even on a hidden tab. Returning
to Workspace displays the latest inventory and preserves tab focus.
Successful approval changes and graduations reach every open workbench through
that subscription. A disconnected editor reads back its own changes.

Owners can save live Session cards from a Local workspace. A name conflict
shows the full destination above or beside its actions, wrapping long names.
Cancel comes before Replace. The Replace button also names the destination
to assistive technology. Focus follows the action to Cancel and back to Save only while it
remains in the save controls. Saving cannot repeat while pending. A confirmed
[save](runtime.md) announces its destination on the card. A new displayed
revision retires the old confirmation and receipt, including when the frame
itself stays mounted.

The sidebar reads authorized pins and activity-ordered conversations from
Navigation. Older conversations load on request. A scan with no visible
matches can still offer a continuation. Opening a conversation reads its
latest history by Session ID and requests workspace coordinates when needed.
Earlier pages and live subscriptions use the same ID. Long row labels use an ellipsis. Keyboard focus remains
visible along all four edges of the row inside the scrollable list. New sessions remain
visible until their durable rows arrive.

The sidebar groups conversations by their registered workspace. Clicking a
workspace row or its disclosure toggles its group expansion without switching
away from the current conversation; at rest the leading slot shows an open or
closed folder (accented when the workspace is active) and swaps to a filled
expand triangle on pointer hover. Registered workspace rows keep their entire
rounded row highlight across hover and open-menu states and reveal two trailing
actions on hover, focus, open menu, or touch: a **More** (`...`) workspace menu
trigger (also accessible via right-click and keyboard context menu) and a
new-chat action that expands the group and starts or reuses a blank session in
that workspace. New Session reuses the workspace's first eligible unarchived
blank session (preserving its unsent composer draft and coalescing concurrent
creation attempts for the same workspace and preset) or creates a fresh blank
session when none is eligible, including when an explicit preset differs or a
reused blank has already started or expired. When an unsent window-local draft
is retained for a workspace without a session ID, it renders as a single row
ahead of saved conversations and disappears once cleared. Neither a retained
window draft nor the active blank session counts against the five saved
conversations shown initially.
Only the currently selected blank session appears in the sidebar (pinned first in
its workspace group and in the flat list); other blank sessions remain hidden
until reopened by New Session. More conversations are available on request.
The selected conversation, pins, and conversations needing attention among
the first fifty also appear in their directory order. Revealing one of these
rows keeps the other pages folded until requested.
Saved titles appear in the sidebar and conversation search. Active blank sessions
appear in the sidebar labeled **New Session** (`新会话`) without trailing pin,
archive, or row menu controls. Creating a local draft keeps
the loaded directory pages and pins. Other unnamed conversations use the
localized untitled label. The sidebar exposes the identity of unnamed
rows in their tooltip and accessible description.
Connection changes update the status indicator in place. The workspace list
keeps each visible group and conversation control across selection and
directory updates, including a reorder. Keyboard focus, scroll position and a
pending pin action stay with their row. Folding a group releases its rows. Opening a conversation reveals its row. Pins remain available after a reload
and unregistered conversations remain accessible in their own **Ungrouped**
(`未分组`) group. Folding
and paging a group are local to the open document. Showing more titles retains
the existing rows and their actions, inserts newly exposed sessions in directory
order and moves keyboard focus to the first newly exposed title. Group expansion
names its workspace. The separate directory action loads older sessions
from the Host. Both groupings keep loaded rows on failure, announce the
error and offer Refresh from the first page. A successful refresh restores
the older-sessions action when another page exists. A keyboard request
moves focus to the first newly available row. Refresh focuses the first
displayed conversation in the current grouping. Long errors wrap inside the sidebar.

For **Include archived** and **Archived only**, read the first archive
page when the directory is visible. Offer **Load older archived sessions**
while the Host returns an archive cursor, even after a page with no matches.
Only **Include archived** also offers ordinary paging. Both sources use the
same row fields, including activity for sorting, pin and schedule marks.
An archive read failure keeps loaded rows and offers **Refresh archived
sessions** from the first page. Show **No archived sessions yet** only
after a successful final page with no visible matches. A filter change or
replacement of the authorized first page retires the archive cursor, rows
and pending read, even at the same metadata revision. A reply ahead of the
live directory can be shown without repeatedly fetching its first page.

In flat view the heading reads Sessions. The Workspace section header exposes
an inline search button, a `View options` trigger and `Add workspace`. View options groups its choices under Group by,
Order by and Filter sessions. Workspace shows peer groups. Nested workspaces
indents each child under the nearest ancestor on the same machine with
`--rsi-workspace-indent`. In one list removes the grouping. Order can be
manual or by last update. Both the directory and History search offer the
same archive choices. Hide archived is the default. Include archived shows
archived Sessions inline in caption ink. Archived only offers a way back
to active Sessions. [View preferences](persistence.md) persist on demand.
Each radio selects its named value. Selecting the current value keeps it.
Build the menu on demand.
Keep the action cluster inside the directory gutter. The three built-in
toolbar icons use flat stroke ends. Draw Search at 14px and View options
and Add workspace at 16px within 28px buttons, enlarged to 44px on touch.
Search uses an 18px icon in the rail. Highlight the open menu trigger.
Use the same keyboard navigation as More. Selecting an option returns
focus to View options. Draw the toolbar focus ring inside each button so
the directory below cannot cover it. Keep the menu within
the viewport with vertical scrolling when needed. Home reveals the first
group heading as well as its first option. Leave the focus ring clear of
the menu edges. While scrolling the choices, keep the menu background
and underlying directory in place.
Grow headings and rows with the text. Wrap option labels inside the menu
so the whole choice and its check mark remain visible at larger type sizes.
On touch screens each option provides a full 44 pixel target.
Clicking search expands in place
over 180ms into a 32px `R12` search field (`0.5px` border) while collapsing the
heading and trailing actions, rendering 48px two-line result rows combining
instant local matches with debounced Host search and a pulsing
placeholder while loading. Scrolling near the end can request
another page. Automatic paging continues as new pages arrive. A skipped
read never retries itself while another request is pending.
All groupings offer the same Session actions for non-blank conversations: 32px
`R12` session rows reserve a leading 16px 5-tier status slot (pending approval /
plan review / answer amber `StateDot` with compact trailing label, running turn
or subagent dual-clip breathing spinner `StateDot`, unread completion green or
failed red `StateDot`, or `sidebar.session.row.leading` mark), scroll overflowing
titles at `30px/s` on pointer hover (`MarqueeText`) while snapping back on pointer
leave, and arm inline rename only after a primary press on that title since the
window last lost focus. Double-click selects the title in a text field. Enter
submits against the title that was displayed. IME preedit never submits and
Escape or leaving the field cancels the edit. Rename in the menu opens the
dialog, including Reload for conflicting changes. Measure compact activity
times and the longer card labels from elapsed time when rendering. Two
events in the same wall-clock minute can have different ages. Events under
one minute old, including those ahead of the local clock, show “now”.
Session rows swap the resting compact relative timestamp and pin mark to
`...` menu and quick pin/archive buttons on hover or keyboard focus. After
a pointer selects a Session and leaves its row, restore the title and age.
Keep an open menu or a focused action reachable. On touch screens the menu
stays visible beside the title and offers those actions.
The rows publish
`application/x-rsi-session` drag payloads for composer `@session` drops, manual
reordering, and right-sidebar subagent/session drops. Pin and archive icons
sit at the center of their buttons. A saved pin stays visible.
Pinning is independent of permission to archive. Open the workspace menu
immediately. For local folders, enable **Reveal in folder**
(`directory-picker/reveal/1`) only when a file manager is available.
Escape returns focus to the workspace's action button even when it is
only visible on hover or focus. Late app discovery cannot reopen a
dismissed menu or move focus. Unrelated directory changes preserve the
menu. Close it when the workspace disappears, its name or folders change,
or the directory closes. Keep **Archive all sessions**
(`navigation/archive-workspace/1`) available only while the caller may
archive and the group contains an active unarchived conversation.
If it becomes unavailable while focused, return focus to **Edit workspace…**
(`workspace/update/7`). After a separator, offer **Delete workspace**
(`workspace/delete/7`, confirming before removing the registration while keeping
folder files and moving its conversations to Ungrouped).

Move a saved conversation within its workspace by dragging above or below
another row, pressing Alt+Up or Alt+Down, or choosing a move in its context
menu. Only active conversations in the same pinned or unpinned group are
eligible. A successful move selects **Manual** and commits the new position
with `navigation/reorder-session/1` if it changed. **Last updated** leaves
the shared order intact. In a flat view each workspace retains its own slots.
Manual uses the [complete authorized order](../../../crates/rsi/navigation-api/README.md)
for positions and off-page anchors. A new directory publication invalidates
the order, including after reconnect or a visibility change. The listing
uses its existing authorized title pages. When the complete order is too
large it explains why it is showing the latest activity instead.

The live `navigation/observe/2`
page updates the sidebar across windows and devices. Session activity alone
leaves unchanged workspace headings, disclosure state and accessible labels
in place. Tree grouping uses the current catalog of visible workspaces, including
the smaller set when showing only archived sessions. A shared blank appears
after its first Turn even when automatic titles are off. A recycled row's labels,
attention badge, selection and actions follow the displayed conversation.
A directory refresh releases the previous list and any unused controls for
its rows. Switching groupings can reuse flat controls for the same list.
Closing the directory releases both views' rows while preserving the
group expansion, paging and scroll position for reopening.
A pending pin change belongs to the row's original Session. Up and Down
step between flat titles without opening a conversation. On fine pointers
unpinned row actions appear on hover or keyboard focus. Touch users always
have access to those actions.

Workspace rows accept drag reordering within their visible siblings. Alt+Up
and Alt+Down give the same actions to keyboard users. Only registered
workspaces are reorder targets. Other sessions remain last. An unchanged
position makes no request. Each move publishes the shared Host order. A focusable folder heading exposes its path and
additional folders in a hover card. A collapsed tree branch hides its
sessions and nested groups together.

Edit workspace accepts repeated titles. Its ordered folder rows show names
and parent directories, with a Main folder badge on the first of multiple
folders. Users can add, remove or set a main folder while keeping at least
one. The dialog checks saved folders on open, saved membership changes and
window focus. Local edits reuse availability by path. Only a folder rejection
triggers a check of the proposed list. Until edited, each field follows
the latest saved value. Unavailable folders can be removed but cannot become
main. Save sends only changed fields, keeps errors and drafts in the dialog
on failure, and ignores the Enter key during composition. The dialog explains
that folder changes take effect for existing conversations at their next Turn.

In either directory grouping the row's leading area shows live work, a
pending request or uncertain ownership. The title stays aligned when the
16px leading cell switches between blank, contribution and status. Center a
6px solid dot or a 14px running ring there. Keep the two halves of its arc
still under reduced motion. An accessible description includes the failure
label when appropriate. A manual reminder remains distinct from the running
ring, even after the focused reader catches up. In forced colors, status
marks use the system foreground and the current row is underlined. Row
padding must not look like a focus indicator.
The session menu can copy the ID, fork the latest eligible terminal Turn in its own
workspace, or open the local folder in a detected app. Archived rows offer
Unarchive. Archiving shows a floating Undo action. A question shows Answer,
a permission request shows Approval, and the hover card and accessible label
include any running subagent count.
The session menu offers **Mark as unread** or **Mark as read** for a saved,
unarchived conversation with known status. Its action stays bound to the
displayed row and position. A refreshed or recycled row cannot redirect it.

Opening a conversation alone does not clear its reminder. Automatic
acknowledgement requires the visible, focused main Chat at the end of the
rendered transcript. A hidden tab, background preview, filtered view or
reader partway through history leaves the position alone. The
[reading contract](runtime.md#shared-reading-positions) owns the actions.

Search opens in place of the directory in the left sidebar. Its launcher and
keyboard shortcut expand a collapsed rail or open the compact drawer. Repeating
the shortcut focuses the existing search. A wide workbench keeps the selected
conversation visible and usable. Opening search reveals its field and archive
selector without hiding panel shortcuts that already fit. The close icon
stays centered inside its full hit area. Scrolling moves the shortcuts away
before the results, keeping the archive selector visible. The search section
fills the sidebar viewport even with no matches, so refining a query preserves
the field's position. Leave room between the search field and archive selector
for a recent Session's title, workspace and entire focus ring on short screens.
Enter submits the query. Closing the sidebar releases
search text, results and pending requests.
An empty search shows the loaded directory in order. Highlight the current
Session and mark its button with `aria-current="page"` in title and message
results. A Session switch alone updates that marker in place, without
rerunning the search or moving focus. A title result uses
its workspace's directory label as both its visible hint and accessible
description. Match by registration or, for an unregistered Session,
by original folder and execution target. When there is no match, show
the working directory's final folder and any SSH target. The title's
tooltip gives the complete working directory with its SSH target when
applicable. A workspace rename updates visible hints without restarting
the query or moving focus. The next edit searches the renamed workspace.
Typing filters recent conversation titles, paths and Session IDs locally.
A case-insensitive substring of the displayed workspace name also matches.
Use the same registration or exact folder and execution target as the hint.
Saved title matches merge into that order by session identity when Navigation
returns them. An empty first response with no continuation leaves the local
results and their focus intact. After a 150 ms pause in typing, Navigation
searches saved titles, identities and workspace paths, including available pins. Older matches load on request, even when the
preceding scan returned no visible rows. In that case, put the continuation
after the message matches so a late title response cannot move a result
out from under a pointer. When stepping through title pages, focus the first
new title that is not already shown as a message. If there is none, focus
a paging control or the search field. While a page is loading, changes
to message results keep its request single. If focus returns to a current
title, keep that page in view until the reader asks to continue. When a title search observes a changed
Navigation metadata revision, the sidebar rereads the saved directory and pin
order. Directory updates keep sidebar controls mounted so keyboard focus can
return to the opener. Subsequent local searches use the updated directory. Editing or closing cancels the
previous search. Composing text with an IME waits for commitment. The same
debounce starts a [History stream](../../../crates/rsi/history-api/README.md)
in parallel with saved title matches. When local matches are visible, every
edit uses the same idle delay. Selecting one before the delay expires skips
both Host searches. Without a local match, pasting, dropping or replacing the
whole query in one committed multi-character edit starts both requests
immediately. Typing, synthetic input and IME commits still wait for idle.
Enter always submits immediately, once per query. An input event that leaves
the trimmed query unchanged preserves the current results and any search
already in progress. From an opened original, Enter in the search field
or Back to results runs that query again. Back restores focus to the field.
Changing the query starts at the top. Starting the body search or appending
another page keeps the user's position in the results. Asking the Host to
index more starts a fresh result list.
Results appear as each source responds. The form stays busy and shows its
loading indicator until both the saved-title page and the message scan settle.
This includes pagination and continuing an interrupted index. Show the empty
state only if both searches finished with no matches or errors. A partial
scan keeps its progress notice and continuation action. A failed or stale
message stream discards its excerpts and labels. Independently matched
conversation titles remain available.
Search shares the session list’s archive filter. The selector below
the results shows the current choice. Changing it preserves the query,
replaces both pending searches and updates View options without loading
a second directory behind the search. Hide archived, Include archived
and Archived only apply to titles and streamed message matches. External
records and Sessions without known archive membership appear in Hide archived
and Include archived. Archived only requires a known archived Session.
Selecting Include archived with an empty query shows recent rows immediately.
Saved title updates and archived results belong to the search. They leave
the active directory, including its draft and live activity state, untouched.
When saved results confirm a visible row, keep its masked title, workspace
hint and controls in place. Apply changed fields to the same button.
Replace a changed title and its highlights in a single update.
Keep the archive action and its accessible name aligned with the current
label and restore permission, including on messages that arrive before
Navigation reports the current permission.
Use the first match’s current Navigation label for the entire group.
An archived result offers Unarchive when allowed. On touch screens,
make the field, Close, archive selector, disclosures and actions at least
44 CSS pixels high. Restoring it refreshes
the current query and the directory when reopened.

When a message matches a visible title, show the excerpt in the same row.
Give the title the full row width until a disclosure is present. Leave
space for it once, keeping the title and disclosure targets separate.
Keep the masked title on one line, ellipsized when clipped, with or
without highlights. In search results omit one leading Markdown heading,
quote or list marker separated from the label by whitespace. Keep the
marker when it is the entire label or a search term. Highlight the
remaining text at its displayed offsets. The full masked name remains
available to assistive technology and for identifying repeated excerpts. A message excerpt replaces the workspace hint below the title.
When the viewport shortens with focus in the search field or on Close,
keep room for the first match and its disclosure above the archive filter.
Moving focus from the field or between a result, its disclosure and the
continuation action keeps the full target visible above the archive filter,
including when the shortcuts are still visible. Keep focus outlines on recent
Sessions and search controls inside their scrollports.
The Session button keeps a pointer press and keyboard focus even when
the displayed title changes during a search.
Other message results follow the title page. Changing the title page keeps
its message results available below the new titles. The whole message
row opens the match, except when selecting text
or operating its disclosure and credential controls. The last term supports
prefix matches.
Highlight each literal query term wherever it occurs in a title, ignoring
case. Join overlapping or adjacent hits into one mark. Preserve whole
source characters when lowercasing changes their length. Quotation marks
and whitespace separate terms. Scan a repeated term once per title and
keep the original query for History. A fuzzy match alone adds no highlight.
Use the Host's UTF-16 spans for message excerpts. In the two visible lines,
favor the longest group of matches separated by at most three punctuation
or whitespace characters. Keep up to 16 UTF-16 units before that phrase,
preserve whole code points and show an ellipsis for an omitted prefix.
Scan the complete preview for credentials before shortening it. Previews
with a credential retain the full masked rendering and its reveal controls.
Native hits share one conversation button across pages. Show the first matching
excerpt under its title. If the complete, unmasked excerpt repeats the displayed
title exactly, let the title stand for that hit and show the first different
excerpt instead. Keep all other hits in one disclosure in result order,
including the repeated hit when a different one takes its place. Label
the disclosure with the number of additional hits across pages. Publish
the count and accessible name together after each consecutive group of
hits for the same conversation in a History frame. Render unseen matches
when the disclosure opens, retaining the full preview for credential masking.
Bring the expanded row into view above the archive filter, keeping its
disclosure reachable when the excerpts exceed the available space.
Later hits join in order without moving the reader's position.
Conceal revealed credentials when an excerpt leaves the results, including
excerpts attached to a title. Opening an external original immediately
replaces previous rows and any previews waiting for a disclosure. Focus
Back to results in place of the search icon. Read pages on demand as one
continuous text with inline mask controls. After keyboard activation,
move focus to the new text with a single outline around the reader. If
a read fails, keep completed pages and offer Retry at that offset. Leaving the original cancels the read.
External hits open different original records and keep separate buttons. The first match includes its current native label from
Navigation when available. Use that label while rendering the first excerpt
without a follow-up request. Fall back to a loaded label or the authorized
identity. Discard streamed labels with their result rows. External matches
never trigger a native lookup. Ordinary previews occupy at most two lines.
Keep surrounding words together where they fit. Let highlighted terms break
within a word so a narrow column can still show the start of the match.
Mask controls remain reachable even when the excerpt is longer.
The sidebar offers the next page and further indexing
when the Host reports partial coverage.
Opening a native match selects its session. External matches reread the selected
original through History. Escape or Close search restores focus to the opener.
Selecting a session closes a compact drawer and returns focus to the composer.

The launcher uses its own DOM and styles for startup. One progress indicator
runs through import, connection and plugin activation. Once the workbench
is visible the indicator stays out of the way of its controls. With reduced
motion the indicator stays still. During activation, show the current
module and position. A fatal startup error identifies the failed stage,
names the affected module when known and offers Reload. A login failure
continues to offer sign-in and session recovery.

Search sessions and Add workspace keep their localized names in the sidebar.
The title of each button includes its current shortcut when assigned, and
`aria-keyshortcuts` exposes the same keys. An unassigned action keeps its
name alone. Search keeps its binding in the collapsed rail.
The folder with a plus sign beside the workspace selector opens the Select
Workspace Directory dialog for a directory on the Host or a named SSH target.
Opening Local loads the Host home directory immediately. Switching the header
to SSH fetches the current device's catalog once. A target selector offers
connected targets with Use permission by name. The endpoint distinguishes
targets with the same name and remains available on hover. Where both
name and endpoint coincide, append the target ID. The picker and Workspace
labels keep those distinct registrations and their grants. Choosing a target
opens its home directory. When none is available the dialog explains which
access to request from the Host operator. A unified header
breadcrumb bar shows clickable physical ancestors and a trailing edit-path zone
with a pencil icon. Use the [current listing’s physical home](../../../crates/rsi/directory-picker-api/README.md)
for the localized Home crumb, including when editing supersedes the initial scan.
Only a whole ancestor qualifies. Drive paths accept either separator in drafts.
A backslash is part of a Unix name. A listing response keeps the edit button and unchanged
ancestors mounted so a pending press or keyboard focus survives the update.
The editor remains available during the initial scan, including after a
failure. Cancelling an edit that interrupted the initial scan restores the
selected local or SSH home. Overflow anchors the trail at the current folder even when
the window narrows. Ancestors remain scrollable in root-to-leaf keyboard order.
Long folder names wrap on narrow screens so touch users can tell siblings
apart. Clicking the edit zone switches the bar into an inline path
editor seeded with the current path. Typing filters the active column in place.
Rows that still match and the other column stay mounted. A dot-led prefix
also surfaces matching hidden folders. When the column has no visible folders
its status clears as soon as one appears. Arrow keys wrap through visible rows.
Typing across separators debounces live two-pane navigation. Enter commits
navigation back to breadcrumbs. Escape or leaving the card cancels editing
without closing the dialog.
Selecting a folder in the left Miller column highlights it with an open-folder
icon and shows its children in the right column; selecting a folder in the right
column advances the columns by one level. Only the chosen name is current,
even when a link and its target appear side by side. A submitted path lists its
target and reuses a visible physical parent containing that folder. Home and
filesystem roots need no parent scan. If a requested parent takes more than
200 ms after a submitted navigation lands, cancel that read and show just the
requested folder. Loading the selected folder's
children preserves the parent's rows, scroll and keyboard focus. Slow
listings surface a floating Loading indicator only after 300 ms without
shifting column height. The footer
places `+ New folder`, a borderless `Show hidden files` toggle with a trailing
checkmark when active (and any available native OS picker action) on the left,
and groups `Cancel` and `Open` together on the right even when the footer wraps.
`Open` confirms the selected folder or the
current listed directory and remains disabled while editing a path draft or
while a listing or adoption is in flight.
If the directory service reports `unsupported`, the dialog offers manual
entry through one labeled button in the path bar. The compact dialog
explains how to enter the full path and hides
listing controls. Enter accepts the path locally, Escape discards the edit,
and Open uses the current nonempty entry. None of these actions reissues a
list request. Changing source restores the new source’s browsing controls.
Other errors remain visible and do not switch the picker to manual entry.

New folder opens a compact nested dialog naming the target folder's leaf name
with a single rounded folder-name input. A successful
[creation](../../../crates/rsi/directory-picker-api/README.md) reloads the parent
and selects the newly created folder, even if the listing arrives before
the dialog's close event. Opening it as a workspace remains a separate
`Open` action. While creating a folder the modal keeps the listing behind
it inert. Cancelling returns to the same rows and the New folder button.
A new selection, path edit, registration or dismissal
cancels an outstanding browse so only the current request may update the dialog.
On Desktop or when the Host advertises native picking, the local source offers
one native chooser at a time; picking a native folder adopts or updates the
active listing cleanly while cancelling preserves the prior state. On narrow
screens the Miller row scrolls horizontally to keep the active pane in view,
and touch devices keep interactive controls at least 44 pixels tall.
A [directory picker extension](renderers.md) can supply a local directory.
The workbench owns confirmation, the busy state, errors and focus recovery.
After dismissal it restores the opener only if focus has no new destination.
Changing pickers cancels pending listings and withdraws earlier picker callbacks.
A registration already sent to the Host may finish there. Its late result
cannot select a workspace after dismissal or picker replacement.
The active request selects the returned workspace, or supplies it to
the Schedule editor when that editor opened the picker. The new-task
destination offers Add workspace alongside existing destinations.
Choosing an existing folder reuses its option. Selecting a folder here
changes only this task’s destination and keeps the task text intact.
Once preparation binds the task to a new Session, its destination stays
fixed for the command.
[Additional header actions](renderers.md#reactive-kernel-slot-semantics-and-reusable-component-factories)
follow Add workspace and use the New Session flow in the returned workspace.
A Host rejection opens a dismissible error with no automatic retry.
Search and collapse revoke header and session-row actions immediately and
detach their listeners. Rows stay visible through the sidebar fade.
Reopening, including a reversal during the fade, mounts fresh actions. Removing a focused
contribution returns focus to Add workspace. The heading truncates before
the controls do.
The blank conversation aligns the workspace and preset choices with the
start of the composer. In an empty Session, [additional options](renderers.md#reactive-kernel-slot-semantics-and-reusable-component-factories)
align to the opposite edge. The group can wrap on a narrow screen and
reserves no space while empty. Its buttons have at least 44 by 44 CSS
pixels on touchscreens. At 390 CSS pixels the default workspace and default
preset names fit in full. Both names share the available space. A long
workspace name leaves room to read the selected preset and vice versa.
In the narrowest pane the preset contracts to its icon and chevron.
Both buttons retain their full accessible names when their text is
truncated. Both touch targets are at least 44 pixels square, including
the workspace action before any registration. Keep the focused choice’s
whole touch target and focus ring clear of the composer and scroll edges
during keyboard traversal and after resizing. The workspace button
identifies the current selection. Opening it lists registered workspaces
and keeps Add workspace outside the scrolling results.
The workspace button, its choices, sidebar headings and empty session
identify SSH targets and show distinguishing path suffixes
for workspaces with the same display name on the same host. Known SSH
targets use the same captions as the picker. The workspace preview,
accessible path and Environment details retain the exact target id.
A window with SSH registrations loads those captions in the background
from one catalog read. Inventory updates and a picker opened during
that read share the result. Closing the picker leaves an active caption
request alone. Losing the last registration retires a background read.
Local inventories need no catalog. A missing caption falls back to
the id. Captions stay out of saved state, file
coordinates and access decisions.
An empty Session uses the same workspace button. If its registration
disappears, the button offers a workspace choice without the previous
directory or its marks. Its
[Session marks](renderers.md#reactive-kernel-slot-semantics-and-reusable-component-factories)
precede the folder icon and the accessible name of the button. They
truncate before the workspace title and introduce no extra focus stop.
Choosing a different workspace opens its own unsent conversation and
keeps the current Session's draft with that Session.
With multiple workspaces, search matches
ordered title characters or a path substring, including the SSH target.
Filtering keeps the original disambiguation. Arrow keys move between results.
Enter chooses a result. Escape dismisses the list and returns focus to the
trigger. Opening by touch keeps the software keyboard closed until the user
focuses search. Options exist only while the list is open. Unrelated
updates keep the search text, visible choices and keyboard focus.
Leaving the empty conversation closes the menu and retires its actions.
An extension can supply the contents of the [workspace menu](renderers.md).
The workbench owns its trigger, dismissal and selection.
Selecting a registered workspace opens its unsent draft, even when it has
recent sessions. On an unassigned draft, Send opens the same choices
as the workspace button. Both open the directory picker directly when
there are no registered workspaces. Otherwise Add workspace opens it.
The prompt stays in the composer for review after registration.

Check a newly picked local folder together with the other folders in
the proposed edit. Cancelling keeps the previous list and returns focus
to Add folder. Registration goes straight to the owner unless the owner
asks for a decision. Renaming alone carries no folder consent.
A [workspace check](../../../crates/rsi-workspace/api/README.md) that flags
an installation folder, or a rejected registration or folder edit that
names such paths, opens one warning dialog for the affected folders. It
explains that updates can replace these files. Focus Cancel. Display every
path in full and scroll a long list independently of the actions. **Add anyway** applies only to the reviewed paths in the
current proposal. A different decision from the Host requires a new
review. Closing the dialog returns to the proposal without adding it.

A startup workspace listing shares the first draft with the workspace that
receives it. Opening an existing Session leaves that draft unassigned. Registering and choosing another workspace while the listing
is in flight preserves that selection and its draft. Losing the last
registration clears the workspace selection and plugin observation. Its
draft remains with that workspace. Selecting it again restores the draft,
even if a separate prompt was started without a workspace. The unassigned
prompt moves with a new selection only when that workspace has no draft.

Each conversation and each workspace's unsent conversation keeps its text
and attachments in memory for the lifetime of the document. Switching away
preserves the draft. A pending upload or submission still belongs to the
conversation where it started. Its completion cannot select another session
or insert files into the visible conversation. A failed first submission
keeps its error and prompt in the originating workspace draft. Creating a
session binds its sidebar draft to the requested session and workspace. Its search path comes
from the returned Header even if the user has switched workspaces. A manual
fork must match the requested source and Turn boundary before it can appear and
is never reused as a blank New Session.
New Session reuses an existing eligible blank in that workspace (returning to its
unsent draft without creating a duplicate) or opens the workspace composer
immediately and carries its text, attachments and subsequent edits into the new
Session. Concurrent New Session requests for the same workspace and preset share
one creation attempt, and a first send while creation is pending joins the same
request. Switching away keeps the prior
conversation's composer. Sending directly from a workspace draft also carries
it into its new Session.
After reload, navigation identifies shared blanks without projecting their
mode. New Session asks the Host to [open the workspace conversation](../../../crates/rsi/session-api/README.md)
and uses the returned ID. This resolves eligibility and the current default
in one call, including when another device started the candidate. An explicit
mode only reuses a matching blank. Direct submission from a private workspace
draft and manual forks keep their own fresh IDs.
The composer submits to the newly created Session ID and opens history and
subscriptions after acceptance. Stop can address the new session while its
history is opening. Editors of a shared draft submit to its current preset.
Draft promotion and
uncertain submission outcomes reconcile with the Host. When a submission
outcome is unknown, the composer queries the original message ID. A receipt
for that message and session confirms acceptance. The selected conversation
recovers its transcript from the latest history page.
An unconfirmed message keeps its ID for an explicit retry.

Sent Chat messages use the same word boundaries as completion for
`@path` and `@"quoted path"` references. A trailing slash identifies
a folder. A file can carry a one-based `#L` suffix, including after the
closing quote. Sentence punctuation stays outside the reference.
Only visible candidates outside masked credentials request Host metadata.
The original spelling remains until the Session confirms the path. Repeated
occurrences share the same check. A confirmed file opens in Files at its
requested line, and a confirmed directory has a non-interactive label.
Copying the message preserves the authored text.

The composer is a multiline, plain-text editable textbox with atomic
references in the text flow. It accepts plain text from other applications.
The command, ordered session references and selected quotes share the editor
with the body. They keep their distinct submission semantics. Inline path
and skill chips preserve the written spelling, punctuation and line breaks.
The browser owns preedit, including its marked text and selection. During
composition only the live text changes. Keep existing chips anchored and
defer new decoration, completion and submitting until composition ends.
A committed candidate replaces the selection held at composition start,
including a selection on the last line.

Undo and redo affect the active draft's text. Consecutive typing or
deletion at the same caret groups while keys are at most one second
apart. A committed IME candidate, cut, paste, mention edit, file drop
or recalled prompt takes one step. A new edit discards redo. Switching drafts,
submitting or restoring a draft clears its undo and redo steps.
Cut copies and removes exactly the selected text, including line breaks.
Plain text pastes at the caret or replaces the selection.
An empty final line remains editable after removing its contents.
Keep the active caret visible inside the editor when a keyboard shortens
it. A height change alone leaves the reader in place if they scrolled
away from the caret. When the editor width changes, the text can rewrap
and the focused caret takes precedence over the old scroll position.
Adjust only the editor's scroll position for a collapsed caret, including
during composition. Leave selected text and an unfocused draft alone.

Completion reads the unfinished token at the caret. The first
`@` or `/` at the start of a word or immediately after an
opening parenthesis, bracket or brace owns the token. Whitespace
ends an unquoted word. A quoted path can span spaces up to a closing
quote or line break. A command claim suppresses slash completion.
Slash completion groups commands and user-invocable workspace skills.
A selected slash skill at the start of the message inserts `/name`, or
`/skill name` if it shares a command name. The `@` menu offers files,
skills and saved conversations. Inline skills use the Host's
[`$name` spelling](../../../crates/rsi-agent/workspace-context/README.md)
in submitted text. The chip covers the complete name, including dots.
An overlong name stays plain text. Only the Host determines whether a
skill is available. Typing a dollar sign never opens a menu. Selecting a
skill edits the draft without submitting. An opening quote or a
directory trail restricts results to paths. The first six matching saved
conversations exclude the active, archived, blank and draft conversations.
Pending lookups show a loading placeholder. A pending source does not
prevent choosing a result already shown by another source. While the
query is active, a path provider can request a delayed refresh. A new
query cancels that refresh. The highlighted item follows its source
across late results. Shift+Tab dismisses the menu without inserting.
Arrow keys select a suggestion while the editor keeps focus. Tab or the
separate Open folder button enters a directory, leaving an open quote for
the next segment when needed. The resulting folder trail sits outside the
listbox. Its ancestor buttons return to a parent or the workspace, including
from an empty listing. Folder rows show their local names beneath the
trail and retain their full path as the accessible name. A typed query
needs no trail. The composer offers only paths its text mentions can
represent exactly. Files can still open a non-UTF-8 path by its original
bytes. Touch targets for rows and folder navigation are at least
44 px high. Enter or clicking the path inserts the full workspace-relative
path and closes the quote. A file also accepts Tab. A path replaces the trigger through the caret and an
immediately adjacent closing quote. Punctuation, closing brackets and the
rest of the draft stay intact, including after entering a quoted directory.
Escape dismisses even a pending lookup. Composition start closes pending
and visible suggestions. Preedit text and cancellation leave the menu
closed without a lookup. Committing in the focused editor refreshes
suggestions for the final text and caret,
even when the browser sends no further input event. Repeated input for
the same trigger shares its pending lookup. A late closing key still
belongs to the IME.
Committed input after composition ends releases the shortcut guard across
the workbench, even if no key release was delivered.
Only a current menu choice at the same caret can edit the draft.
Dragging a saved sidebar session onto the composer stages the same
reference as choosing it after `@`. The drop preserves text and selection.
A selected session appears immediately with a loading label. The user can
keep editing the draft or remove the pending choice. Sending waits for
capture to finish. Already selected sources and sources beyond the
[message limit](runtime.md) are omitted from the menu. Failed captures
leave the draft text intact and report the error in the originating draft.
If restored and new choices together exceed the limit, the composer asks
the user to remove extras before sending.

A removable chip represents each occurrence in place. An unquoted
`@` token is a path when it includes a dot or slash. Selecting a file
with neither character quotes its name. The remove button edits only
that occurrence, including any quotes and one adjacent separator.
Adding, completing or removing a mention preserves the other chips
and their mounted icons. Punctuation, indentation and line breaks
stay in place.
Backspace and Delete remove an adjacent chip as a unit. Typing over
a selection replaces the selected text, including any chips in it.
Focus returns to the editor.
Dragging external files over a conversation shows a full-window drop target
and the per-file limit. File drops outside an active composer or into an
open dialog cannot navigate the document or change the background draft.
This includes drops while a question occupies the composer.
A local drop handler can claim the event first. Folder drops explain that
only files can be attached. Internal Session and workspace drags remain
composer targets and keep their reference and path semantics.

Path suggestions and dropped paths use the same quoting rules. An absolute
path within the active working directory becomes workspace-relative. Paths
already relative to that directory keep their spelling. A path with
a double quote or a control character cannot be represented. Suggestions
omit it, and dropping it reports the problem while keeping the other paths.
Long labels truncate visually. References and quotes wrap in the editor,
which scrolls vertically up to 40% of the viewport height. Its actions
remain in view. Removing a quote returns focus to the editor.

With an empty composer, Up recalls the most recent human prompt in the
loaded conversation. At the end of a recalled prompt, Up moves older and
Down moves newer, returning to the empty draft after the newest prompt.
Recall joins the original text blocks, skips attachment-only and blank
messages, and folds consecutive identical prompts. Undo and Redo use the
composer's native editing history. Recall, Undo and Redo restore the
text and its mention labels locally, without requesting completions.
Editing the recalled text ends browsing. File suggestions take precedence.

File suggestions and upload receipts update their own composer controls.
They preserve keyboard focus and the options in an open model or permission
selector. Adding or removing an attachment preserves the controls for the
other files, including keyboard focus. Removing the focused file moves focus to
the next file, the previous file at the end, or the prompt when none remain.
Pending files share a single horizontally scrollable row in pick order,
including when uploads finish out of order. Selecting a file creates its
card immediately. During upload a progress bar shows bytes transferred when
available. Announce the upload status and show it beside the row, clear of
the model and permission controls. If the label would shrink the cards,
place it above the row so that the last file and its Remove button stay in
view when the label clears. In a narrow side chat keep the thumbnail and
Remove clear of the split separator. When space runs short, put Remove below the
image and Retry and Remove below an upload error. Send waits for every
receipt. A failed upload stays in place with Retry and Remove. A refused
file explains the reason and can be removed. Removing a pending occurrence
cancels that transfer. In the main composer the row keeps the prompt and
Send in view. In both composers each card fits above the horizontal scrollbar.
A vertical mouse wheel pans the row until it reaches an edge, then scrolls
the enclosing view. Horizontal gestures and browser zoom stay native.
When navigating by keyboard or updating the row, keep the focused
control and its file card in view together. Preserve manual scrolling
and text selection. Without file focus, reveal each new file. If a
thumbnail expands into a filename or an upload error, keep the end of
the row visible when already there. Preserve an earlier scroll position
otherwise.
Visible pending images use local 64 by 64 pixel previews from selection onward.
Show progress on the thumbnail and keep the preview and its separate
Remove button in place through publication, including their keyboard focus.
When disconnection [releases local previews](persistence.md), show the
filename and size in the main draft. Keep progress and Remove in place.
Move focus from a retired preview to its own Remove button.
The preview and remove controls both name the file for assistive
technology. Files, quotes and tokens use the same close icon. Hovering
over an image preview also shows its name and size. Files
without previews display their name and size in the row. Changing the right
dock preserves these composer controls.

The terminal pane provides interactive multi-tab VT100 emulation (up to 8 live
tabs per Session) over a typed-array screen grid with 1,000-row scrollback,
CJK double-width handling, SGR 16/256/24-bit color, alternate screen support,
and an adaptive character grid. The default terminal uses the conversation
background and text colors. Reverse video exchanges the cell colors, including
the defaults. The cursor uses the light or dark ink with higher contrast
against the effective background. A focused block keeps the character
legible in reverse. A basic ANSI foreground on the default background
uses a theme shade with at least 4.5 to 1 contrast at normal intensity.
A background without a foreground gets contrasting ink. Extended indexed
and RGB colors and explicit color pairs keep their requested values. The active writable tab fits complete
cells to the viewport on selection, takeover, font or container resize.
The character probe and painted rows use the same line box. A read-only
or settled tab preserves its Host grid and scrolls when space runs out.
Each shell has its own Dockkit tab, including on compact screens. Two shells
can remain visible in a split or floating pane. Focusing a shell chooses
the default input target. Both visible tabs remain selected within their
own strips, with stable status labels and named tab panels.
When a shell reports only
its executable path, use the short shell name and tab number. A custom
OSC title replaces that default. An explicit rename takes precedence.
The title shows Agent control
and a restricted sandbox when applicable. In a narrow split the badge sits
above the name so both remain visible. Double-click a docked title or
use Rename in the tab menu to rename it inline (1–120 characters).
A floating terminal offers the same inline edit through its title
button or a double-click on the drag grip. Enter saves, Escape cancels
and both return focus to the title. During composition those keys stay
with the input method. The Guide
offers a terminal action and a separate chooser. Opening the chooser
loads [shell choices](runtime.md) on demand and leaves a private draft
in place. Escape returns focus to the chooser. Changing the target
or losing the connection closes the chooser and discards late replies.
Shell actions are unavailable while disconnected. A trailing check and
`aria-current` mark the shell for new tabs in the displayed Session.
A live Agent terminal opens in that Session only.
The shell viewport uses the full available height. A shield identifies the
execution target (Local or SSH), controller and OS sandbox, distinguishing
current-user permissions from restricted sandboxes. Touch controls are at
least 44 pixels and controller and sandbox text meet 4.5 to 1 contrast.
Read-only shells offer **Take control**. Slow followers reset to a clean screen.
Overlay **Return to agent** only on a live writer with a positive
`can_hand_back` takeover receipt. The confirmation explains that the
foreground program can receive the Agent's input. A cancellation allows
an immediate retry as focus returns. A confirmed choice stays bound to
the same Session, terminal and takeover epoch. A successful return
makes the user read-only. Only an attached writer may send input. Accept a write only for
the selected Session, controller epoch and sequence, then continue from the
acknowledged byte prefix. An unconfirmed write leaves output running and
input read-only until **Take control** succeeds. Drop queued bytes from
the previous controller. Input never creates a shell or replays an
uncertain command. The viewport accepts typing, composition and paste
directly. Enter sends CR. Browser and native menu text pastes send each
line break (CRLF, CR or LF) as one Enter, preserving blank lines inside
or outside bracketed paste mode. The shell owns line editing and command history.
Combining marks follow their base cell during screen edits, scrolling and
resize. Replacing or clipping either half of a wide character removes its
whole glyph. Find, copy and the viewport use the same resulting text.
Drag to select text, copy with the system shortcut, follow HTTP(S) links or
use Find (primary modifier + F) to search a snapshot of the screen and
retained scrollback. Keep receiving output while Find covers the shell.
The covered viewport skips paint and keyboard traversal until Find closes.
Enter and Shift+Enter cycle through matches in either direction. Center the
active match in its snapshot. Where CSS Custom Highlights are available,
move the highlight over the same selectable text. Otherwise mark the match
in the transcript. Clear the highlight when its search or pane closes.
While composing text, the input method owns the keys, including Find and
scrollback shortcuts. Printable Ctrl+Alt combinations remain available to
international keyboard layouts. Escape closes Find and returns focus to
the viewport. Reconnect follows the existing terminal after output is
interrupted. When the Host declines an
operation, the pane reports its typed reason. Show read-only and exit status
in the pane. A running writer keeps connection details behind the shield.
The named Terminal region has one Tab stop. Read-only terminals focus
the screen. Writable terminals focus the text input that handles typing
and composition, including on return from Find. Clicking the screen
or sending input there gives a writable shell plain Tab for
completion until focus leaves, the screen changes or control changes.
Ctrl+I can send a tab immediately. Shift+Tab always leaves the screen
without sending input. System copy and paste shortcuts stay with the browser.
An open terminal follows output before, during and after command execution.
Switching Sessions releases the observation and attachment, leaving the
shell on its Host. On return, opening Terminal shows the Session's live
tabs and their screens in read-only mode. **Take control** enables input.
Selecting Terminal explicitly with an empty catalog opens a fresh terminal,
even before sending a prompt. This saves the Session without a model request.
One add button opens a shell
using the selected profile. Untitled shells show their position when
multiple tabs are open. Each tab has its own rename and close actions
named for that shell. Switching tabs keeps the buttons and keyboard focus.
A settled tab keeps the last screen visible, replaces
input authority with the exit code, signal or failure, and disables
input and takeover. Closing a terminal ends that shell. The tab stays
until the Host confirms the close. On failure the user can retry.

For Local sessions where the caller holds Host desktop authority and the Host
exposes verified installed applications (`directory/open-targets/2/read`), the
Session header menu, file preview, Diff Review and presented files offer
**Open in** (file manager, VS Code, Cursor, Zed, JetBrains IDEs, and system
terminals). File targets offer the OS default opener, verified editors and Reveal in
the file manager. A Default badge marks the selected handler. The **Open locally** shortcut
opens the current workspace. Launcher controls lazily fetch verified icons via
`directory-picker/app-icon/1/read` once per app ID and fall back to built-in
glyphs when unavailable or undecodable. A late icon updates the button or
open menu item in place. Reserve the same space for a glyph and its
replacement. Keep keyboard focus, menu choices and the other files'
controls unchanged. Local Web sessions whose Host reports `native_pick`
also offer the native OS folder picker (`directory-picker/pick-native/1/mutation`)
inside the workspace directory dialog. The file toolbar and presented files use
a compact icon launcher. Only multiple available applications add a separate
chooser. Presented files keep a single-line name and description, with the
complete path in the preview action tooltip and the complete name and
description in its accessible label. In groups of files, use the relative path
for the accessible name of each preview and launcher. A standalone toolbar
or single file keeps a compact filename. On small screens and coarse pointers,
all file toolbar controls and presented-file actions have independent 44px
touch targets. The header grows with its controls, including when
the filename wraps above the actions. If a file cannot be previewed, a larger button
shows the selected launcher beside Retry unless the Host confirmed the file is
missing. File buttons identify the launcher
and filename for assistive technology and use the workspace-relative path
in their tooltips. Keep native absolute target paths out of these controls
and saved application preferences. Directory and terminal commands live
in the workspace and Session menus.
The controls share one catalog, application menu and pending launch.
Use the current catalog when first showing a file's actions and honor
later changes regardless of which request finished first. Skip launcher
discovery for a file already known to be missing.
A file chooser menu stays attached to its button group in the DOM and
opens in the top layer within the viewport, including in narrow and
floating file panes. It fits the application labels when space permits,
keeps the focused choice visible across resizes, and dismisses on scroll
only if the anchor moves. It supports arrow keys, Home and End, and
returns focus on Escape.
Keep an application submenu inside the popover that opened it so a
pointer selection reaches the command before the parent can dismiss. Updating
the same target keeps its open menu and keyboard focus. Leaving that target
or starting a launch retires the menu. The split buttons unmount when the
target or installed application is unavailable.
An explicit app choice updates the visible controls and `rsi.open-in-app.choice`
after the Host acknowledges the handoff. Repeated choices need no write.
The **Open locally** shortcut opens the active
conversation's workspace with the application selected in its Session Header.
It works from the page and its editable fields. An open dialog or plugin page
owns its own input. A launch in progress accepts no further launch requests.
Desktop defaults to primary+Alt+`O`, Windows and macOS Web to primary+Shift+`O`,
and Linux Web leaves this command unassigned. Remote browser sessions, SSH workspaces, and Hosts
launched over SSH hide/disable **Open in** and never trigger native launches.

The Files pane opens the attached workspace and reads directories one page at
a time. The primary modifier with P on Desktop, or Alt+P with the primary
modifier on Web, reveals its navigator and focuses the path search. Repeating
the command retains the open preview and expanded directories. Typing a name
shows matching workspace paths from the same completion provider as composer
file references. Emphasize the matching characters while preserving the
path as one accessible name. A search settings popover controls hidden
entries, workspace ignore files and literal exclusions. A single name
applies at any depth. A path containing a slash starts at the workspace
root. Rules can be added, disabled and removed. Restore resets every
choice. Changing settings reruns the current query. Clearing it restores
the directory tree. When the
Local workspace has a file manager in the Host catalog, the navigator offers
a labelled icon to reveal the tree's root directory. Additional workspace
actions wrap below the search tools, leaving the query field its full share
of the top row. Changing a presentation keeps the same search text,
expanded directories, in-progress file prompt, focus and text selection.
On touch screens, navigator inputs and buttons, including paging and
retry, have a 44 pixel minimum target.
One gesture requests one handoff. An uncertain result asks the operator to
check the file manager. Directories expand in place. **Show more files** keeps
keyboard focus while the page loads. If the control still has focus when the
page arrives, the first newly listed entry receives it. The focus outline stays
inside the search field and each row at the edge of the scrolling tree.
The file action menu and inline prompt release their actions when closed.
A prompt preserves the entered path, including spaces. A delete prompt
names the full target and focuses Cancel first. Folder deletion explicitly
includes its contents. Long names wrap in the prompt. Coarse pointers get
at least 44 CSS pixels of target height on menu and prompt actions. Escape or cancellation returns
focus to the invoking control when available. An operation that finishes
after focus moves elsewhere leaves it there. A definite rejection keeps
the path available for correction. A missing receipt asks the user to
check the current files before trying again.
Activating a file starts observation and the preview read. A press
that becomes a scroll, drag or cancelled gesture does neither.
Opening a file displays its original text
or image through the Session Files binary read, including files with no Git
changes. The [sandboxed viewer](renderers.md) loads on first use. Selecting
the same path again keeps a pending read or a live preview. If the read
failed or the file is no longer observed, selecting it reads fresh bytes.
Rendered Markdown shows supported workspace-relative images with their
alternative text. For a missing or disallowed image retain the text.
Static Safe is the default HTML view. Preview runs scripts in an isolated
frame and applies direct local stylesheets. The control describes this
before activation. Source offers the original document and any linked
classic scripts as readable text. Remote dependencies stay unavailable.
A failed preview offers a retry in place, including when opened without
the file tree. A timeout and a path confirmed missing from an opened
workspace have distinct localized explanations. Other read-domain errors
report a failed preview without claiming the file is missing or showing
transport details.
An installed presentation can handle the selected file before the
built-in viewer opens. If it cannot display the file, the next available
presentation takes over in the same pane.
The file heading shows its path relative to the workspace, with the file
name visually distinct from its directory. If space runs out, use a leading
ellipsis and keep the end of the name and extension visible. Preserve the
full text for selection and the title tooltip. Keep the path in directory
order even when a component uses right-to-left script.
Contributed actions wrap below the file heading. File-specific recovery
actions appear with Retry and disappear on the next attempt.
Switching back to a recent file can reuse its bytes while the file remains
observed. Closing a file releases its preview
and removes it from the cache so reopening reads fresh bytes from the Host.
An empty text file clears the previous content and opens as a blank document. A direct file preview watches its file
without opening a workspace tree. Opening the navigator adds observation of
the root and expanded directories. Unrelated changes leave the preview alone.
Permission changes update the file actions without reopening previews or
reattaching watches. File creation is unavailable while disconnected.
On reconnect the pane resumes observation of the open paths.
Background refresh keeps the existing rows visible without a loading message.
Directories exceeding 160 loaded entries
virtualize their visible rows. A preview can
show the same directory tree alongside it. The tree retains its expansion and
scroll position and marks the selected file. On narrow panes the tree covers
the preview until a file is selected or the tree is dismissed. Escape returns
from the tree to the preview. Closing the preview returns focus to the selected
file. Closing the pane or switching sessions releases its reads and preview.

**Automation tasks** (自动化任务) names the sidebar entry, pin controls and
main workspace, laid out as a centered `max-width: 960px` catalog column paired
with a side-by-side `47%` `TaskDetail` drawer (`0.5px` left border, full-width
at 760px of available space or less) when creating manually or inspecting a selected task. Scheduled
messages can trigger an assistant turn in the
linked conversation. Creation, search, status and editing use the same
task vocabulary. Opening the workspace focuses its `20px` heading (paired with a
`32px` `R12` primary `New` split button offering `Create in a session` and
`Create manually`), including
before the first Session is created. A visible Back to conversation control
stays in the catalog header, separate from the detail close control.
Below the heading sit `28px` `R8` status
filter chips (`Enabled`, `Paused`, `Ended`, `All`) and a `36px` `R12` search bar
(paired with a `36×36px` `...` menu button to clear ended tasks when ended tasks
exist outside the `Enabled` filter). Clear search or Escape in a nonempty
search field restores the current filter's results and keeps focus in the
field. Further typing that leaves an empty result unchanged does not repeat
the status announcement or update the filter buttons.
When the filtered list has no rows, the
catalog renders a `110px` theme-adaptive `ScheduleEmptyIllustration` SVG, status
heading, a 36px `New automation task` outline action, and—when unfiltered in `Enabled`
or `All`—a 2-column × 4-row `ScheduleRecommendations` grid (`40×40px` `R12`
tinted blue icon tile swapping to `+` on hover/focus, title, description, and
`14px` clock schedule line). The side-by-side `TaskDetail` drawer provides a
`44px` `Rules` | `Records` underline tab bar alongside pause/resume, `...` (`Run
now`, `Delete`), and `×` close controls, a `112..160px` `R16` instruction
textarea, `R16` `48px`-row rule cards (workspace/session target, repeat
frequency, date/clock controls, interval stepper, time zone), delivery history
records, and a sticky `Discard`/`Cancel` + `Save` footer. On compact screens
the 48px navigation strip keeps the drawer toggle and Back to conversation
above the scrolling catalog and any adjacent detail. Both controls stay reachable as filters and
recommendations scroll. Keep the detail bar's keyboard focus ring inside
its controls at the top edge. Closing the drawer restores its toggle and
keeps the current filter and search. On coarse pointers, the header controls,
filters, search, clear, detail close, actions menus and editor picker buttons
each have at least 44 CSS pixels of touch area in both dimensions. The
detail bar uses the same narrow gutters as the fields so its actions and
tabs fit on one line at 320px. Allow wrapping when they need more space.
The new-task button and its options own adjacent targets. Rule labels wrap
above their controls on narrow screens to keep destination and repeat
choices readable.
The workspace selector follows the open client's authorized directory.
If the selected registration disappears, replace its label with
**Workspace unavailable** and keep the draft, selection and focus.
When this blocks saving the draft, the editor's status asks the user
to choose an available workspace. Announce this once while it applies,
keep any pending save error visible, and clear the guidance on recovery.
Never substitute the first remaining workspace. Restoring the original
registration or explicitly choosing another one permits delivery changes
again. The owner can still rename, pause, inspect and delete the task.
Wrapped filter rows do not overlap. The options menu opens with focus on
its first action. Up, Down, Home and End move between enabled actions.
Escape dismisses the menu and restores its trigger without leaving the page.
The linked Session catalog publishes changed pages together on completion.
A Workspace catalog adds tasks with creating destinations. Both subscriptions
close when the user leaves. The first complete catalog reconciles sidebar
clocks. A later Workspace update can affect only its previous and current
receiving Sessions. Unassigned tasks leave the Session list untouched. A
linked reminder already visible on a Session keeps precedence over a later
Workspace reminder, including while new Session pages are arriving.
The clock's accessible name, its hover text and the task names shown when
archiving use the sidebar's credential mask. The underlying task identity
and instruction stay intact. The hover card keeps the task name above its
next run. Both wrap inside the card. The archive dialog describes its target
and the effect on running work. Long names wrap before the dialog edge.
On touch screens its actions have at least 44×44 CSS pixels each.
The linked editor keeps its keyboard focus and text selection when other
reminders change, including those on the same page. Delivery holds and
archive changes update the status in place. An edit to the selected rule
refreshes a clean editor and leaves an unsaved draft bound to its original
rule. If the selected rule changes while the user is editing it, the
editor explains the change beside the review action in its footer. Review
carries forward only the edited fields, keeping the timing rule together.
It sends nothing. Saving requires a separate action against the new
version. If the task has ended, the draft remains available to copy.
If another view removes a task while its draft is open, keep the fields
read-only and explain how to copy the changes. Hide stale actions and
disable Records. Keep text selections. If a control loses focus when
disabled or hidden, focus the draft title. Discard or Close releases
the draft and focuses Search.
Opening a different task also releases the removed task's draft.
Loss of owner access still clears private Workspace details immediately.
Undoing the last local change or discarding restores the latest
rule. A pending request or exact retry stays bound to its submitted
version. Reselecting the current filter leaves the selection intact.
Searching or changing status
keeps an open editor or Records tab while its task still matches. A task
that leaves the results because of a filter closes its detail and retains
its unsaved draft.
An unchanged Workspace list,
including confirmation of an already applied deletion, leaves both the
task panel and the sidebar untouched. Refreshing the Workspace catalog
or changing execution status leaves the selected editor mounted while the
task revision is unchanged. A status-only revision keeps the same controls,
focus and selection and supplies the base for the next edit. A saved Workspace
task with the same fields as the submitted form keeps its controls, drops
the existing-conversation choice and offers Discard and Save changes.
A different published rule shows the Host's
values. Do not replace the focused heading when its text is unchanged.
Reuse the current language's recommendation grid when returning to an
empty list. Removed task rows and recommendations outside the active
catalog cannot open a task or start a conversation.
The list starts with active rules. One list interleaves Session and Workspace
tasks in next-run order. A delivery cooldown can move an earlier scheduled
occurrence behind another task. Equal times keep catalog order, with linked
Session rules first. Filtering keeps this order. When a task leaves the list,
surviving rows keep their nodes and keyboard focus. A changed next-run
time moves the existing row to its new position.
Users can switch to paused, ended or all
rules and search by title, linked Session ID or prompt. The link and the
search result use the same conversation. A Session reminder links to its
source. A Workspace task that creates a new Session each time links to
the latest delivery. A task that reuses one links to its current receiving
Session after the first confirmed delivery there. Changing that destination
keeps prior conversations available in Records without linking to them
from the rule. Archiving a receiving Session holds delivery there and
disables opening it and running the task. The manager reflects archive
and restore events in the list and detail without replacing focused fields
or unsaved edits. Archiving the latest delivery of a task that creates
a fresh Session each time disables that link and leaves Run now available.
Rows show the cadence, delivery state and next
scheduled time in the reader’s labeled time zone. Paused rules show their
scheduled time without implying that the reminder is running. Calendar
rows retain their cron expression and IANA time zone. The cron and recurrence
rule editors use the configured code font, with the same minimum size as
the other rule controls (13px or 16px on touch screens).
Suspended Workspace tasks show why delivery stopped and omit a next run.
The task heading and live status remain visible on both Rules and Records.
The Workspace catalog reports delivery progress. A successful run request
alone cannot confirm delivery or a link to a conversation. When the Host
retains an unconfirmed delivery, Retry checks that same message.
Selecting a row exposes its linked conversation, Run now and confirmed Delete.
The action to open a conversation names it with the sidebar's masked title,
or the Session ID when the conversation is outside the loaded directory.
The label follows title changes and fits within the detail pane. A linked
reminder has a fixed source. Its editor omits the destination picker.
Choosing a Session is available when creating a reminder.
A disconnected catalog keeps its last published rows, detail and unsent
edits. Reconnecting the same device resumes the catalogs after navigation
has confirmed the current role. A confirmed loss of owner access retires
Workspace details and drafts. A change of device closes the panel.
Both catalogs contribute to one task list. If either stream ends, release
the other until a fresh pair can supply current data. Pair a localized
explanation with Retry in the visible pane and use it as the button’s
accessible description. If the Host does not recognize the Workspace
task subscription, point the owner to Host plugin status in Plugins.
Leave discovery to that page and its own access check. An ordinary
interruption or a failed Session subscription keeps the general
refresh guidance. On touch screens Retry has a 44 px minimum
target in the list and the editor. Keep existing rows readable during
refresh. Retry dismisses pending delete confirmation and focuses the
detail heading, including during creation, or Search in the list. Only current
catalogs enable mutations or checking the outcome of a lost creation
receipt. Reconnection never replays a mutation. While a request is pending,
only that reminder's mutations are disabled. Pause and Resume stay focusable
during their own request and ignore repeated activation. Task edits and execution
updates leave unrelated list controls and the catalog's loading state
untouched. Leaving the workspace retires its controls.
New opens the workspace’s blank conversation and appends an editable
scheduling request to its existing draft. The user supplies the task and
timing before sending. The adjacent creation menu
and the empty list also offer manual setup to the Host owner. The creation
button has square inner corners only while the menu button is visible.
Manual setup opens the inline detail aside. New tasks start as a single
delivery one hour from now, to the minute, in the local time zone. The
default destination creates a conversation on first delivery and reuses
it. Switching to weekly or monthly starts with that local weekday or
day of the month. Weekdays selects Monday through Friday. The calendar,
weekly editor and list summaries share seven localized names in Monday-first
order. Use the current language's list punctuation. A task update needs
no date formatting to select these names. Only choosing an existing
conversation needs the list of available conversations.
Rules and Records share a selection. Switching rows preserves each task's
unsaved changes, pending save and failure message. If another view edits
the title or instructions of a task with no local changes, update the text
in place. Preserve the other field's focus and selection, timing controls
and unchanged row text. Save and Discard stay disabled
when the title differs only by surrounding whitespace or a daily rule is
restated as all seven days of the week. Discard restores the last observed rule.
Choose an existing conversation, Create and reuse, or Create
each time. Creating modes select a Workspace and save before the first
conversation exists. The Workspace picker preserves the current draft.
Destination options use the sidebar's Workspace labels, including the SSH
host and shortest distinguishing folder suffix. Registering another
Workspace updates those labels and selects the returned Workspace ID.
While Existing conversation is selected, keep the choices and their
titles current. If the chosen conversation is archived or leaves the
list, clear the selection and disable Save until the user picks another
destination. Reopening a draft follows the same rule. A pending save or
exact retry keeps its original destination, displaying the Session ID
when that Session is absent. Changing the interface language updates
the open editor, preserving the draft and the focused field.
The editor provides date, clock and time-zone pickers, intervals,
weekday selection, monthly dates, five-field Cron and two-line RRULE.
Only the chosen cadence and delivery mode mount timing controls.
Switching either keeps the draft's other timing choices, without
submitting inactive values.
Delivery and repeat selectors reserve room for their localized options,
wrapping below the field label when the two cannot fit side by side.
Give fractional-minute intervals the same room so the entire value
remains visible, including on a 320 px phone. Day and delivery gap
fields stay compact.
The time-zone picker reserves more room than the compact date and
clock fields. It wraps below its label on narrow screens so the
region and city stay legible together. Search matches the IANA identifier
or its city name, including spaces in place of underscores. Each open
picker uses one option per zone. Filtering keeps the current zone selected
while it matches and shows a disabled empty result when nothing matches.
Down enters the matching choices. Enter confirms a match only after text
composition finishes. Tapping empty space below the results keeps the
draft unchanged. Closing the picker releases the list and query.
The date picker opens on the staged day and marks today independently.
Left and Right move one day. Up and Down move by a visible row.
Within a month, focus moves between existing buttons. Month buttons
keep the focused day or the last available day of the next month.
Only choosing a day changes the field. Escape returns to the trigger.
On touch, month navigation, days, weekday choices, clock and time-zone
rows each occupy at least 44 CSS pixels per axis. When seven dates cannot
fit across, wrap them in four columns and show each weekday above its date.
Picker dialogs have the trigger's accessible name. Schedule menus, pickers
and retention help follow their trigger where CSS anchor positioning is
available. If neither side fits or anchors are unavailable, center them
in the remaining viewport. Keep them reachable after a resize.
A text-only edit preserves the existing schedule. When a Workspace
task's saved fields match its submitted values, keep the form and
timing controls mounted whichever arrives first, the catalog update
or the save receipt.
Keep the Rules actions and their status outside the scrolling fields so
keyboard focus cannot fall under them. The save button submits the
selected form. Hide the actions while Records is open.
On a rejected save, keep the editable fields mounted so the user can
undo typing. If the editor held focus, focus the visible status.
Preserve specific error details from the Host.
For a generic invalid request, prompt the operator to check the timing,
task and destination. Like the empty weekday and lost creation warnings,
that prompt follows the current language.
Returning to a pending edit shows the submitted values. If a Workspace
edit receipt arrives before its catalog update, keep those values in
view and the task's mutations disabled until the catalog replaces the
edited revision. The result belongs to that task and cannot replace a
different draft. A manual Workspace creation can finish before its catalog update.
Clear the search, switch to All and keep the submitted values locked.
Confirm the save in the task status below its name, without announcing
an empty list. Keep that message localized until the saved task appears, even
when it has already run. Switching tasks, filtering or closing the
detail cancels automatic selection. If a complete catalog requested
after confirmation omits the task, close the detail, report its removal
and return focus to Search if it was in the detail. Opening another task
or starting a draft dismisses the previous list notice.
The saved heading receives focus if the user is still in the editor.
Finishing the save leaves focus on Search if the user has moved there.
Updates to the linked Session catalog cannot dismiss a saved Workspace task.
If a Workspace create acknowledgement is lost, the editor warns that the
task may already exist. Put the warning beside the save actions and make
Check all tasks the primary action until the operator edits or submits
again. Keep it visible after a language change. If the editor held
focus, focus the warning while reconnecting and then the action once
available, unless the user moved focus. That action clears the query,
selects All and focuses Search. Reopening manual setup restores the
draft until the operator saves or cancels it.
Delete asks about the selected task and its records together, with Cancel
focused first. Show up to three lines of the instruction if it differs
from the heading. If the catalog replaces the displayed Workspace revision
or linked reminder rule, dismiss the prompt and ask the operator to review
the update. Return focus to the actions button only if the prompt held it.
Unchanged rules and live archive or execution flags do not invalidate
that choice. The Host checks the reviewed Workspace revision or
[linked reminder](../../../crates/rsi/session-api/README.md) on deletion,
including when the local catalog is behind. If the Host rejects the
deletion as invalid, keep the task open and prompt the operator in the
current language to review its rules and status. An unknown outcome
cannot establish rejection.
Confirming deletion sends the request before returning focus from the
prompt to the actions button. Keep the task's fields disabled until the
request fails or the task disappears, including after switching rows.
The task remains visible until
the Host confirms its removal through the change receipt or the catalog.
Either result retires the deleted task immediately. An older Workspace list
arriving after the receipt can update other tasks but cannot restore the
deleted row or its sidebar clock. The first list without that ID confirms
the removal. Search receives focus when the deleted detail held it. A pending or failed request cannot close
another task or take focus from it.
Save or discard local edits before running, toggling or deleting
the saved rule. Restoring the original values also releases these actions.
During a delivery interval, the actions menu shows when Run now becomes
available in local time. The time retains readable contrast while the
action is disabled. An open menu updates at that boundary. The Host
decides eligibility, including when its clock is ahead of the browser.
Escape returns focus to the launcher. A stale save leaves the local text
available for review.

Records list the receiving conversation, time, saved prompt when available
and retention information. A pending delivery disables conflicting changes.
Clear all ended tasks confirms the observed selection and preserves paused
tasks and outstanding deliveries. The Session row and hover details, creation
Tool and settled Turn card expose the same task identity. A creation card
opens the task by source conversation and request ID without sending input.
When the active or all list is empty, suggested reminders prefill the same draft with the selected task and cadence. Search and status-specific empty results keep the filters in view. Closing the workspace restores focus to its visible launcher or the composer.

A settled Turn with a successful `present` call shows its declared files below
the answer. Repeated declarations of a path use its latest description. The
first four cards are visible immediately. Selecting a card opens the current
file in Files with the selected Session's human read grant. The preview uses
the filename extension even when an ancestor contains non-UTF-8 bytes. The
card keeps the exact byte path for opening the file. An independent action
beside the preview opens a named local application only when the exact
relative path is representable as text on this Host. The choice menu and
launch control identify their target file. The card shows the Host error
on failure or uncertain acknowledgement. Dismissing the file group, changing
sessions or removing the card retires its actions. All mounted controls
share one catalog subscription. Expanding a group does not read its files
or reload the catalog. Only pointers with hover capability highlight the
preview on hover. Keyboard focus remains visible independently.

Opening a card mounts the Files preview directly, reusing its initial frame and deferring the directory
listing until the navigator opens. The declaration
remains in the Turn's recorded tool result for the lifetime of that Session
history. Moving, changing or deleting the file affects subsequent opens.
No historical copy of its bytes is kept by the declaration. Workspace
comparison retention follows the [Review contract](../../../crates/rsi/workspace-review/README.md).

The final reply groups its presented files above the reply actions.
Use the file name on each card, adding workspace-relative folders when
visible cards have the same name. Opening more cards keeps existing controls
in place and never needs a directory listing. Keep the folder context once
a duplicate is revealed.
Additional file actions wrap beneath each card. Changed-file actions
use the active comparison path and open the current workspace version.
A collapsed group hides and releases its additional controls. Workspace
comparison and exact Turn usage share that action row. If the Turn ends
without a closing reply, its files and available actions still appear together
at the end of the Turn. Controls wrap on narrow screens. On touch screens
every message action occupies its own 44-pixel square without overlapping
a neighboring action, including when the row wraps.

A successful write or edit contributes the exact path in its receipt.
A patch contributes committed file effects, including those preceding a
partial failure. Keep first-seen order with the last action per path. Link
surviving workspace paths from the closing reply. Deleted files open
their comparison. The compact card shows four files before expansion.
Comparison totals and line counts come only from the selected Host
interval. Declared deliveries remain distinct from recorded edits.

For a completed Turn with tool activity, Compare workspace opens Review.
The icon's tooltip and accessible name identify the Turn without assuming
that a file changed. When that
comparison is available the button shows the single file name or file
count, with added and removed lines from the complete summary. Partial
coverage, a pending capture, an expired interval and an unavailable
comparison have distinct labels. Only a complete comparison can show no
text changes. An interrupted read offers another attempt in Review.

When the root projects [Team](../../../crates/rsi-agent/team/README.md), the
model menu shows an Agent teamwork root cell with its saved state that drills
into a settings pane with the toggle and explanation.
While teamwork is enabled the model button carries a Team label beside the
glyph and describes the mode even when the menu is closed. Compact buttons
keep the glyph and accessible description. Disabling teamwork or switching
Sessions removes the previous indicator. A confirmed mode change
shows a dismissible status at the end of the Chat transcript. A confirmed
`/plan` command uses the same row and tells the reader how to leave the mode.
The command result identifies the completed action. The controls show the
current saved mode, which can change again from another tab. Changing the
language updates the native result and Dismiss label in place. Replacing a
focused result returns focus to the composer. A removed action cannot
dismiss a replacement. In a new conversation, keep the same reading
column and clearance above the composer as in a published Session. Keep
the new result clear of the pinned composer and the focused action visible
after a resize. Dismissing it returns focus to the visible prompt. The
result stays outside the sticky composer, survives no reload and clears on
dismissal, another command, a prompt, or a change of view or Session.
Rejected requests show their error alone. Settings owns the default for new
sessions. While a disable confirmation is pending, the composer blocks
competing changes.
Only the owner can change it. A disable action after a model request explains
the change to available tools and the potential cache cost before confirming.
The model menu closes before the confirmation opens with Cancel focused.
Escape cancels and returns focus to the model button. A change of Session,
command revision or owner access retires the confirmation without sending
a command. If the Team projection disappears, close its open settings pane
and return focus to the model button.
A draft model selection alone needs no confirmation. The switch uses the displayed revision
and reflects the saved projection. It never clears tasks or interrupts Agents.

Session activity shows Shared tasks with a task-count pill below Subagents when
the board is enabled and nonempty. Tasks identify state in text, including
pending work blocked by dependencies. Each row toggles its description and owner
attribution by pointer, Enter or Space. A collapsed task fits its subject on
one line and announces the full subject, state and owner. When expanded, it
wraps the full subject, shows the state and names its
owner once in the detail. A roster change updates only affected owner names
or links, without rereading descriptions. An expanded task stays open by ID
through reordering and edits. On revision changes, replace the expanded
description with a read at the new revision and discard stale replies. The
owner control opens a live subagent's side chat. Keyboard focus follows the
same control through a reorder. It returns to the task if its action disappears,
to the section heading if the task leaves the list and to the Session panel
toggle if the board disappears. One row expands at a time,
keeping its control and the start of the description in view. The task and
owner focus rings leave the text inside and beside each control clear. Unassigned
work has an explicit label. A partial projection shows the remaining count.
On hover or keyboard focus a detail card shows the description on demand.
Activating that row keeps its description open inline. Task and job previews
fit beside the row when possible. In narrow windows they use the space
above or below it, keeping the row and its actions reachable as the window
changes size. The panel aims for
ten activity rows across all groups. When necessary, sections fold to the
first four live rows, starting with the group that would hide the fewest
rows. A group must hide at least two rows to fold. Lower groups fold first
on ties. Users can expand a folded group. Running, waiting, attention,
inactive, completed, failed and cancelled work have distinct icons.
Environment shows extra workspace folders beneath the primary directory.
The model menu and activity section share the existing projection stream.
Neither task state nor open controls go to browser storage.

A subagent in Session activity, or a Session dragged
from primary navigation can open its conversation beside the parent as an
independent side-chat tab, including two side-chat tabs split side by side. The
right pane shows the child's own recorded messages—waking non-human turn
triggers (`[data-turn-trigger]`), turn-process summaries, masked user text,
disclosures for context, system prompts and tool results, and assistant
replies with message actions. Preserve a selection in a streaming reply
while the same text block grows. Folding or expanding earlier steps keeps
later replies mounted and their text selections intact. Show preparing
and running tools beside the live reply with their normal labels and
phase. Keep the reply selected through tool updates. In a narrow split,
give the summary and the terminal Copy button their own lines when
needed. Keep the phase visible. Let the command scroll without
passing under Copy. Only an expanded foreground shell in a visible
pane subscribes to that conversation’s
output. Folding it, hiding the pane, replacing the history or
completing the call releases the output stream. The side pane
offers earlier messages and an explicit refresh
when paginated, after an error or when using the lineage tree. If refresh
cannot reopen the child,
the pane clears its previous rows and cursor. An ordinary question in a
second root Session temporarily takes the place of that pane's reply
editor and readings. Keep its draft, attachments and model choice. Leave
focus in another pane alone. While a Turn is running, keep Stop beside
Refresh during takeover. Keep Submit reachable beside an answer error
when the phone keyboard is open. Replacing a child presentation keeps loaded
pages. If the outgoing presentation had focus, it returns
to Refresh when available and otherwise to the history. On touch screens
the actions within this pane have a 44 pixel minimum target. Keep paging
and refresh beside the lineage controls on phones. The concise paging label
retains the full accessible name. Even in the narrowest split, show the
beginning of the agent name beside Parent. Wrap the reply hint inside
the field and align it with the first character typed.
On a short screen the history scrolls so
the reply field and Send stay reachable even with a multiline draft.
If attachments or an outstanding review leave too little height for the
controls, the entire pane can scroll. An accessible
lineage tree lets the user return to the parent or inspect another descendant
without changing the primary Session. Opening the switcher reveals the current
agent through its ancestors. Other branches open on demand. Each row announces
the agent name and status. Align siblings, indent children and distinguish
the current agent from the hovered row. The disclosure and the Right and Left
keys open or close a branch without switching conversations. Up, Down, Home and
End move among visible rows. Keep the choices within the window and restore
focus to the switcher on Escape. Hiding a side chat closes its tree.
When every direct child already has a tab, the tabs replace the switcher.
If the switcher or its tree had focus, move focus to that chat's history.
Closing a sibling tab makes the tree available again. A deeper hierarchy always retains the tree. Reopening the
inspector or refreshing a child restores the switcher from the current
parent lookup that determines follow-up access. Closing a single child
tab returns to the parent.
Following an ordinary delegated Agent
from the activity list also exposes the sibling switcher in its main header.
A side answer offers Quote in main chat in its action bar. This appends a
removable quote without overwriting or sending the parent's draft.
A writable side conversation offers the same positive and negative
feedback on its own settled answers as the main conversation. Its rating,
form, acknowledgement and restored focus belong to that pane.

An activation-owned subagent or a root opened beside another conversation
supports follow-up messages. Name an independent root as a side
conversation in the region label, prompt and model controls. Reserve
agent wording for delegated children. A reopened side editor reflects its
pending submission. On acceptance clear and unlock the editor. On failure
show the error and unlock the original reply for correction or retry.
Neither outcome waits for a transcript update. Transcript and unrelated setup
changes leave the draft and model controls alone. Update a hidden tab's model
choices when it becomes visible. The side composer offers file attachments and a
model override for one message. The override uses the main composer's
grouped model list, search threshold, selected checkmark and keyboard
navigation. It opens in a bounded popover so the message, send button and
conversation stay in place. A pending override remains visible and clearable
even if the catalog becomes empty. Without an override the button shows
the side Session’s current model when available, and otherwise identifies
whose model will be used. In a narrow split, the Models icon replaces a
label that cannot fit. The accessible name still identifies the model
and the tooltip keeps the complete route or default. When a running
pane has a sendable draft, keep Stop and Send together on one line.
Move the pair below the attachment and Models controls when a split
lacks room for all four targets. The footer
offers the same activity, usage and context breakdowns when the Host
supplies complete readings.
Each pane owns its controls and dismissal focus. Hiding it closes both
Session and Turn breakdowns. A delayed footer reading leaves an open Turn
breakdown intact. On phones the prompt and its controls retain separate
44 px rows using the main editor’s text inset. The attachment, model and
send targets each fill the controls row. The attachment and send icons keep
the same inset as on desktop.
The prompt identifies the follow-up target and shares the main composer's
hint contrast in both themes. The reply field follows the conversation
font size and line height, with the same 16px minimum text size on touch
screens as the main editor. The model uses the compact secondary text
style. Long labels truncate before the attachment and send controls.
Narrow panes give up empty transcript gutters before wrapping messages,
notifications and actions. On touch screens leave room for the larger
reply actions. At 320 px and the default text size, a short usage
reading and the current time fit beside the reply actions. Wrap the
readings together if space runs out. Use tighter spacing around tall touch
controls so a short reply and its disclosures stay visible together when
the keyboard reduces the height of the conversation.
Preserve list markers and starting numbers in side replies, including
nested lists. In a narrow side conversation the source of a context
record can continue below its label.
Keep both readable. Wrap the side composer controls and footer readings
as needed to keep every action reachable. If their minimum heights and
the draft exceed the available space, the side chat scrolls vertically.
Interaction cards belong to their displayed
conversation. Show timing and token counts only when supplied by the Host.
In Detailed mode the final reply of a complete side Turn opens the same token
breakdown as the main transcript. Use the side conversation's own loaded
history, excluding inherited records, and close its breakdown when the row
or pane retires. Opening a local process step exposes its context and system
prompt controls. Only opening a control reads that record from the side
Session. Inherited rows never read from the side Session. The breakdown stays focusable when the side pane fills the
window. Keep the token count visible in the shorter side action row.
Touch targets on task notifications include the card's border.
Loading older history can complete an earlier partial Turn.
A side conversation opens at the latest message, including when its
history loaded in a background tab. While reading at the end, changes
to content or pane size keep the latest line in view. This includes
reflow from a split pane to the phone overlay. Let the browser anchor
the reading position only after the reader scrolls away or requests
earlier messages. Earlier keeps the current messages in place as the
preceding page arrives, even if new messages also arrived while the
tab was hidden. Move focus from that control to the history
so the reader can use Page Up immediately. Preserve the reading position
across tab switches until the reader returns to the end.
A side follow-up keeps its target-specific model choice and quote action.
Stop addresses the displayed running Turn, keeping queued inputs intact.
One-shot and plugin records and children with unknown ownership omit
the editable composer and announce a read-only status in its inset banner.
A tab revealed after reconnection reflects current access. Keep any draft
for when follow-ups are available again. The parent keeps its selection
and composer. Changing the main conversation leaves open side
conversations attached to their own targets. Closing a pane releases its reads. The pane retains no messages in browser storage.
The open Session panel shows background jobs from the attached Session.
Opening Tasks moves this section into the inspector for more space.
If the panel stays visible beside Tasks, closing Tasks returns the expanded
row to it with the same output subscription. When Tasks was the only
visible view, closing it releases the stream. A panel revealed by the
wider layout starts with the row collapsed.
Live jobs appear first. Finished jobs share a disclosure that starts
folded while work is running. When the job being read finishes with
retained output, keep its preview open inside that group, even if another
job is still running. Keep focus in the row and return it to the heading
when Stop disappears. When the roster grows, keep the selected job
visible through automatic folding. Explicitly hiding that row releases
its preview. An empty roster occupies no space. A visible job shows
the description or command and elapsed time up to now or settlement. Hover or keyboard focus shows the command in a separate
monospace block, preserving line breaks and indentation, with status below.
Start a panel preview on pointer movement over a row. A row appearing
under a stationary pointer must leave nearby controls accessible.
Elapsed time stays on the row. For a job with output, the heading and its chevron form
one disclosure and share its focus ring. The separate Stop button stays
available without changing that disclosure. The terminal preview preserves
ANSI color and emphasis. Stop requires a second press on the same live job.
Its confirmation fits doubled text and keeps the same minimum touch target.
Losing focus or pressing Escape disarms it. A failed subscription
offers Retry. A live job with an originating Tool or a finished job with
retained output opens a bounded terminal preview (`[data-terminal]`, omitting the
duplicate card run-state dot while wrapping command and output lines inside a
`288px`-capped output scroller with Copy). Align wrapped lines of a
command with the command text so each prompt marks a new line of input.
One row can be open at a time.
The preview shows the complete sampled standard output and error in separately
named groups. A keyboard user can scroll the sample without expanding a
middle fold. Keep the focus ring clear of the first column. Copy takes the command. Keep the current scroll position and
selection in an unchanged stream when the other updates. Mark omitted prefixes
and release the stream when the row or its group closes or the last
presentation leaves the screen.

Spreadsheet previews open CSV, TSV, XLSX and XLS files as read-only grids.
The first row and row numbers stay visible during scrolling. Data columns
honor workbook widths and merged spans. Columns without explicit widths
fit the remaining space. Bottom tabs switch sheets and support arrow keys. Preview zoom, page and rotation buttons have localized
names. Touch users can change zoom without selecting a cell.
Selecting a cell shows its full
text or its stored formula. The grid displays and copies the saved value,
including an empty string. A formula without a saved result displays and copies
as written. Previews never evaluate formulas. A worksheet with visible
formulas warns that results may be missing or out of date as soon as it
opens. The grid refers to the same notice for assistive technology.
Changing sheets updates the notice. Delimited fields retain their
literal text, including a leading equals sign. Workbook previews can switch worksheets. The
[viewer](renderers.md) loads additional parsers only when their formats open.
Keyboard and pointer selection within the viewport preserve the visible cells.
The grid exposes the active cell address and selected range to assistive technology.
Workbook-hidden rows and columns stay out of the grid, navigation and clipboard.
Visible cells keep their worksheet addresses. If a worksheet has no visible cells,
the preview explains this and still allows switching worksheets.
XLSX worksheets, number formats and shared strings are located through their
package relationships. Equivalent namespace prefixes and whitespace before
a closing tag's final `>` leave values and cell boundaries unchanged.
The grid shows cell data and keeps external references
offline. A workbook may span up to 250,000 cells.

On desktop, drag the divider at the left edge of the inspector to adjust its
width. With the divider focused, the Left and Right arrows adjust its width,
and Home and End select its minimum and maximum. The workbench keeps the
chosen width for the current window. A temporary constraint from the sidebar
or window size leaves that choice intact until the user changes the width.

Sent user text, including each leading quotation, masks recognized provider
tokens, private keys and passwords in connection URLs. Each value can be
revealed independently. Copy message
and model submission preserve the original text. The display mask is local
to the rendered message. A folded or detached row retains no revealed text
and an invisible control cannot reveal a value. Chat and Trajectory share
the reveal choice for each value in the same mounted message. Folding a
record, filtering it out or switching views keeps only which values to show
when it reopens.
Evicting the row, leaving the reading surface or changing Sessions resets
the mask. Hiding a side conversation also conceals any values revealed in
that pane. Each masked value and its eye button stay together.
A fixed-width font keeps single-width tokens stable when toggled. The button
reads its original range from the message only when activated. The same
renderer serves the user-text factory. A noninteractive mount omits the
buttons and a retired mount cannot reveal an old value.

Trajectory shows each completed tool by name and exposes its returned data
in an expandable result. Expanding a result preserves the current scroll
position and unrelated transcript updates preserve its open state.

Linux and Windows Desktop place a 40-pixel application menu row above the workbench.
The shell uses its menu layout to reserve that space. Updating a conversation
or changing a preference does not require checking for a menu in the document.
Its sidebar toggle stays in place when navigation opens or closes. When the
sidebar closes, its New Session button moves beside the toggle, ahead of the
menu headings. A viewport change that keeps the button in the row preserves
its keyboard focus. Settings, the shortcut reference, preset dialogs and
Models dialogs keep this row visible but inert. Their backdrops start below
it. Wide Settings panels leave
20 pixels of clearance beyond the row and the same total inset below. On
narrow windows Settings uses the full space below the row.
Application opens a native menu with New Session, Settings, Keyboard
Shortcuts and Quit. Edit in a focused terminal and the terminal's
context menu use Copy, Paste and Select All for that terminal.
Edit preserves the active text selection on pointer activation or when focus
moves from an editor into the bar by keyboard. It opens the system editing menu.
Arrow keys move between the menu headings and through the application items.
Escape dismisses a popup. Only the unoccupied background is draggable.
The trailing buttons minimize, toggle maximization and close the window.

Keyboard shortcuts resolve against six explicit `(desktop|web):(macos|windows|linux)`
profiles, using Command on Apple devices and Control elsewhere. Windows displays
modifier keycaps separated by `+`, whereas Linux and macOS show adjacent keycaps
without `+`. On Desktop (`desktop:*`), primary+`N` starts a new session,
primary+`K` searches sessions, primary+`O` adds a workspace, primary+`,` opens
settings, primary+`B` toggles the left sidebar, primary+`P` finds workspace
files, primary+Alt+`G` renames the active session, primary+Alt+`F` forks the
active session, primary+Shift+`A` archives the active session, and primary+Alt+`B`
toggles the right sidebar. On `web:windows` and `web:macos`, browser-safe defaults
use primary+Alt (`N`, `K`, `O`, `B`, `P`, `G`, `A`), primary+`,` for Settings,
and primary+Shift (`F`, `B`); three- or four-modifier combinations, primary+`,`,
primary+`\`, Control+`` ` ``, primary+Alt+key, primary+Shift+key, primary+`/`,
primary+Shift+`,`, and primary+Shift+`.` are admitted for recording. On
`web:linux`, only primary+`/` (`Ctrl /`), primary+Shift+`,`, and primary+Shift+`.`
are admitted on Web; other editable commands default to unassigned (`No shortcut`
/ `暂无快捷键`) and remain accessible from their ordinary controls.
In a conversation with at least one Turn, choosing its title or pressing the
effective rename shortcut opens the rename dialog. The dialog selects the
current title. When the current directory has no usable row, the workbench reads
the selected Session's summary by ID. Saving compares the title it displayed
and preserves the current pin and archive settings. A competing title change
leaves the draft open. Reloading the current title updates the editor, the
listed Session and its heading. Cancelling the editor keeps that observed title.
Fork session branches through the most recently ended Turn in the active
conversation, including when a later Turn is still running. Until a Turn ends,
the workbench explains why a branch is unavailable.
The Settings shortcut closes Settings when it has focus, including from an
editable field. A dialog opened over Settings handles its own shortcuts.
The primary modifier with slash opens the keyboard shortcut reference on all six
profiles, including from Settings. The effective shortcut closes the topmost
shortcut dialog and returns focus to its opener. The recorder retains its own
input. The shortcut row in General identifies the shortcut editor and links its
description to the Edit shortcuts button. The button exposes the current binding
to assistive technology and in its tooltip. Dismissing the editor returns focus
to the button. Clearing the binding removes both indicators.
The shortcut reference renders four semantic command groups (`Application` with
an accessible section label and no visible heading, plus visible headings for
`Message input`, `Menus and dialogs`, and `Approval area`), omitting groups with
no matching rows. Command labels stay single-line with ellipsis while keycaps
stay non-wrapping (`26px` pill badges for editable commands; unboxed `26px`
keycaps for fixed commands). The search field keeps `13px/18px` typography
across pointer types, receives automatic focus without a focus ring on open,
and filters commands by label, displayed keys, or alternate names (`workspace`
and `inspector` match the left and right sidebar commands). The filter lasts
until the dialog closes. Escape in the search field closes the dialog and
restores focus to its opener, even with a nonempty filter. During recording
Escape cancels only the recording. If New Session requires a default model, the workbench
directs the user to model settings.
Choosing anywhere on an editable command row opens the inline shortcut editor
(`Press a shortcut`, `Restore default`, and `Remove` when assigned). A `12px`
edit icon marks editable rows on touch/coarse-pointer devices, on hover, and on
keyboard focus. On coarse pointers the dialog's close and clear controls
have separate 44 × 44 CSS pixel targets. Search, recording controls and footer actions
are at least 44 CSS pixels tall. The footer keeps 52 CSS pixels for its
controls below the divider. Each editable command fills its 42 CSS pixel
row up to the boundary with the next command. Keycaps stay compact.
Escape dismisses an open navigation drawer while the browser is still reading
custom shortcuts. An open modal keeps keyboard priority even if a disabled or
removed control temporarily leaves focus on the document. Rebindable commands
wait for the saved bindings.
On Desktop, the primary modifier with Equal or Plus increases the conversation,
code and terminal font sizes together. The primary modifier with Minus decreases
them. Primary with 0 restores the three initial sizes. Each role stops at its own limit. A gesture saves the changed sizes in
one Profile edit. These fixed keys leave composition and terminal input alone.
In an ordinary browser these gestures retain browser zoom.
Commands and the recorder resolve the primary modifier on the current
platform. Dispatch, keycaps, accessible shortcut labels and conflict
checks use those same physical keys. A conflict names only the commands
using those keys at save time. Suppressed bindings stay out of the message.
On Desktop hold two distinct physical keys together with the same modifiers
to record a chord. Release the first key alone to record a single key. The
order of the two keys has no effect. A single key conflicts with either
member under the same modifiers. Two different chords may share one key.
On Windows the two non-modifier keycaps stay adjacent. Omit
`aria-keyshortcuts` for simultaneous pairs. Web keeps single-key bindings.
Shift variants of fixed commands reserve both forms.
The recorder reserves Escape for cancellation and keeps text entry, composition and Tab
navigation available. Reserved or browser-unsupported combinations, conflicts
with another command, or write failures show status feedback and keep the
recorder focused so another combination can be recorded. If a peer has changed
this command, recording ends so its new binding can be reviewed before another
edit.
An edit in another window updates the affected rows in place. Keyboard focus
stays on the current control when that control is still available.
The shortcut reference shows how many bindings are customized. Restoring all
defaults requires confirmation with Cancel initially focused. Cancelling returns
to the reference with the current bindings and search intact.
Composition keystrokes belong to the input method, including the key that
confirms a candidate. A dialog handles its own navigation keys. Sending a
draft from the keyboard requires focus in the composer.

Inline `@` workspace file completion in the composer queries the
[Files service](../../../crates/rsi/session-files/README.md) against the attached
Session's authorized workspace. Typing `@` shows the workspace root. A directory
prefix narrows suggestions to its immediate children. A bare name searches
the workspace. The service owns [ranking and exclusions](../../../crates/rsi/session-files/README.md).

The composer reads selectable models, defaults and configuration access at startup.
The browser follows the exclusive cursor through the final
[model catalog page](../../../crates/rsi-ai/models-api/README.md).
It checks strict route order and the display names for each page before
publishing choices. A failed refresh preserves the previous choices and
labels together. A later model description can supply a valid label for
its route. An invalid label leaves the existing name in place.
Subagent settings reuse the loaded catalog or share the current read. Leaving
Subagent settings cancels only a read that page started. A newer Models refresh
retires either kind of read before older routes can replace the active choices
or invalidate descriptions. An editor waiting for its first catalog follows
the replacement read.
Opening Models during startup takes over the initial reads. A later startup
step cannot displace the open page. The provider directory and credential
badges load independently of catalog paging. Request the badges once the
current grant and directory are known. Wait for the conversation defaults
before opening a new provider editor so its initial default choice is
accurate. Keep an open editor, its draft and focus intact when catalog
choices appear or disappear. A newer Models refresh retires the
earlier configuration access check, catalog pages, defaults, provider list
and credential badges. A current access check or an authorization refusal
from the provider configuration API can report lost access. Either clears
provider details and key statuses. Older reads cannot restore a refused
grant. The default model and effort selectors remain read-only
without access. A previously admitted write still reports its outcome.
Its reply cannot restore those details or start a new credential or default
write after access is lost.
Confirm a replacement against the [managed-provider receipt contract](../../../crates/rsi/configuration-api/README.md#managed-models)
before saving or clearing a key or changing the default model. An unmatched
receipt leaves the outcome unknown and preserves the displayed configuration
until refresh. A confirmed edit retires any older read before publishing its
receipt. If a newer provider revision is already visible, retain that
revision and the earlier save receipt. Skip further key and default changes
from the superseded edit. Descriptions completed against a replaced catalog cannot supply
reasoning efforts for the new one.
The closed composer picker keeps its selected model label and contributed
renderer across equivalent route updates. Only a successfully loaded empty
catalog can turn the picker into a direct setup action for a user with
configuration access. Access arriving ahead of the catalog leaves an open
picker in place. Its status distinguishes an unavailable list from an
empty result. When the setup action disappears with focus, transfer focus
to the available choices or back to the trigger if the list is empty.
When the Session reports its selection unavailable, the
trigger invites the user to choose a model.
Opening it explains the Host's reason and offers the current catalog choices.
The stored selection is preserved until a replacement is chosen.
Build the menu controls on first open. Only the visible model list
groups the catalog and owns option rows. Returning to the root keeps
the search and keyboard position for a return to the list. Reopening
the list uses the current catalog. Closing the menu clears the search.
Choosing a model or effort in the composer updates the active Session.
When settings writes are permitted, the same choice becomes the default
for new conversations. In a contributed
detail pane, Escape or Shift+Tab returns to the invoking option and preserves
the search. A second Escape closes the menu. Switching composers closes the
menu. Retired choices cannot change a model. In search, the current matching
deployment and model start highlighted. Otherwise the first match does.
Arrow navigation stays with that exact pair across catalog updates. If it leaves the results the
highlight returns to the current selection or the first match. Keep the
active option in view. Enter in model search selects the highlighted route
or does nothing with no match. It
never sends the draft. IME composition keeps its own confirmation keys.
Model choices are at least 34 CSS pixels high. Only the selected choice
shows a checkmark. Reserve the same space beside each model or effort
label so selection leaves text alignment and truncation stable.
The choice list scrolls independently. When the menu fits above the
trigger, keep the root controls fully visible. The picker reuses visible
options when the selection changes.
Filtering the current catalog uses no Host requests. On touchscreens the
list opens with the active option focused so search summons the keyboard
only on request. The search field uses at least 16 px type, and both the
field and each choice offer a 44 px minimum target height.

The model, permission and queued preset menus open above their buttons
when space allows.
The permission menu focuses the selected mode or first choice as it opens.
While the Host catalog is pending, focus the loading status. Fit a loading
or error notice to its text without reserving space for the choices. Tab and
Escape work immediately, including after a read failure. Move focus to the selection
on arrival only if it is still in the menu. A new Session revision alone leaves
the options and focus intact. A changed list keeps
focus on the same preset or exact saved decision. If that decision goes
away, return to the selected mode or first choice. Actions use the latest
revision. A risk confirmation still belongs to the revision that opened it.
When listing several saved decisions, keep the SSH target revision next
to the remote target. Include short request IDs only when they distinguish
different requests.
The blank view's workspace and Session mode choices prefer the space
below their buttons, 4 px from the trigger when the card fits, including
after a short window
returns to full height. At 384 px high or less all four pickers use the
window directly. In a short blank conversation keep the whole composer
seat and its bottom inset in view so every picker anchors to its actual
button. Include that inset when [deciding whether the seat can stay
pinned](runtime.md#shared-reading-positions). In the inline layout, bring
the focused composer control fully into view. Each menu keeps a 12 CSS
pixel inset from the window edges and Desktop menu bar, scrolling
internally when space is tight.
Broken presets keep their diagnostics visible in a disabled row.
Resizing leaves the current picker open and Escape returns focus to its
trigger, including from model search. Closing a picker after focus has
moved outside leaves that focus alone. Home, End and arrow keys bring
permission, workspace and preset choices back into view after a resize,
even when the target already had focus. The workspace search box keeps
Home and End for editing text.

On the Web, offer a welcome dialog once per page when a connected, empty
conversation has configuration access, a successfully loaded empty model
catalog and no default model. Do not cover an existing modal. Use the startup
reads and skip the offer if settings are unavailable, a model is already
configured, or the user has opened the Models editor. Desktop owns its own
startup. The welcome explains where prompts and file content may go and how
to return later. Focus the title first. Escape and Later dismiss it without
writing a preference or discarding a draft. Set up a model opens the same
Models section used for subsequent edits. No second key form or copy of
provider state is needed. Use the Settings backdrop for the welcome and
Models dialogs. Dim the workbench without blurring it.

Opening Models shows its section heading, intro, optional default conversation
model selector, configured provider rows and a full-width dashed add action.
The Auxiliary models card follows the provider list and uses the same model
catalog. Use a 22px heading line, 12px/18px guidance and 10px between
sections. Keep both selector labels visible. Stack the model and effort
selectors when the card is too narrow for both, so the inherited effort
stays readable beside the Installed list. Route options stay mounted
across saves. Unrelated setup updates leave the selected reasoning level and
its options mounted. Loading effort choices
for another route preserves a provider draft and its focus. If the saved
default model leaves the catalog or its effort is no longer supported,
keep the saved value visible as unavailable. A writer can choose another
model or clear the default even when the catalog is empty. Changing the
route resets its effort and leaves active Sessions alone. Choosing
`No default model` removes the saved model and effort in one
[Settings reset](../../../crates/rsi-settings/api/README.md) under the
current revision, preserving unrelated overrides. If another editor
changed the settings first, load the accepted default for review and
leave any retry to the user.

After a keyboard edit, return focus to the same conversation or
auxiliary model control when the save finishes. An auxiliary conflict
offers Reload. A successful reload returns focus to its model selector.
Keep any later focus choice and leave retired panels alone.

The auxiliary default follows the primary conversation model. The Installed
pages for Session titles, Auto permission mode, Timeline reports and Translation each
offer the shared, primary and fixed routes. Effort choices preview the
[selected route](../../../crates/rsi/auxiliary-models/README.md) using the
default conversation model outside a Session. An unavailable saved model or
effort stays visible until replaced or reset. Changing a model clears that
row's effort in the same operation. Each direct choice, including the title
generation switch, applies immediately with the revision from the settings
read. A conflict or uncertain result offers Reload before another edit.
Show the relevant sharing, cost and review implications beside these choices.
Keep the shared hint short enough to see both selector labels at desktop
width. Explain the default for titles and that Auto permission mode follows the
conversation by default. When a read or save finishes, the controls and
read-only notice reflect current access. Preserve a confirmed save when
access changes during the write. The timeline
and translation settings choose models for tools that request those tasks.
Selecting a model does not run either task.

The custom form offers
OpenAI Responses, Chat Completions, Anthropic Messages and Gemini. Only the
OpenAI-compatible request shapes have an editable path. Anthropic and Gemini
use the chosen API root. Gemini exposes its fixed reasoning levels, without
a custom wire mapping. The default route has more space than its shorter effort
choice, and long labels end with an ellipsis. Selects show keyboard focus
and a dropdown mark under the workbench content security policy.
The page reads the provider deployments and requests credential status once for the
distinct provider and slot pairs on the page. An invalid revision, provider
family, deployment name or duplicate deployment leaves an authorized page
intact. No credential lookup starts from a rejected list.
Editors can open while the batch
is pending. They share that read even on first setup or when the status service
fails. Reloading the page checks those addresses again. An empty list opens
the DeepSeek API setup card with its default slot and keeps the full-width add
action available below it. On wide cards the folded rows show catalog names
beside the model IDs for the default DeepSeek endpoint. These hints never
write aliases. A supplied display name takes precedence, and narrow cards
leave room for the ID and row controls. With configured providers, editing a row
expands its editor in place on the module surface while hiding that row's Edit
button, and opening the add card switches between built-in providers and a
custom model API through a segmented control that keeps drafts across mode
switches and locks switching while a write or model fetch
is in flight. Refreshing the editor during discovery keeps that lock tied
to the current request. Either mode is available again once it settles.
A failed status read leaves the provider list usable and does not
assert that a key is missing. A malformed [credential status](../../../crates/rsi/configuration-api/README.md)
leaves only that slot unknown. Keep the other slots in request order.
Only a confirmed editable stored key offers Clear or automatic cleanup
with the last deployment. A confirmed credential change takes precedence
over an earlier status read.
Every provider editor names the key slot it will use inside Advanced settings
(or beside the custom Provider ID). The field trims outer whitespace and an
empty name selects `default`. Status, key storage, staged key removal, model
discovery and the saved provider all use that same name. Typing changes the
displayed status immediately. Report an invalid [credential slot](../../../crates/rsi-credentials/protocol/README.md)
at the name field without truncating the draft or requesting its status.
Discovery and Save return focus to that field, opening Advanced settings
when necessary, and keep the unsaved key. Leaving the field checks an
unknown valid name once.
Changing the provider retires the previous provider's key lookup, typed key
and staged removal. This includes changing a custom route's API protocol.
Keep the route's endpoint, slot name and model rows across that change.
The API key and reasoning level labels have separate help buttons. At first
setup, put authentication help beside the API key label on the same line.
Keep the 44px touch areas clear of the inputs and switches around them. Hover
or keyboard focus previews the explanation. Activating the button keeps
it open for reading. Tap again, click outside, press Escape or tab away
to dismiss it without closing Settings or changing the draft. The text
describes the button to assistive technology and fits the viewport.
Authentication help follows the edited slot and explains the priority of a
saved key over a configured environment variable. Reasoning help distinguishes
fixed protocol mappings from editable API values.
At first setup with the default API endpoint, offer Fetch available models
when the current slot has a key or the user enters a nonblank value. Changing the slot
updates the action immediately and when its check finishes. Neither event
contacts the provider.
The result belongs to the edited address. A check follows that draft through
refreshes and updates the live field and its actions in place. Changing the
address or discarding the draft cancels the check. It neither adds typed
names to the list of configured credentials nor restarts unrelated controls.
A result for an old address cannot
replace the current status. When a writable saved key exists, the API key row
shows a masked preview with Replace and Clear icon actions; replacing opens a
password field with a reveal toggle for non-empty drafts and clearing stages
removal until Save (Cancel discards the staged removal). Name the full
provider and slot in each pending replacement or removal notice, including
when Advanced settings is closed. The action affects every route sharing
that key. The masked view uses a fixed placeholder. It distinguishes a pending replacement from a saved
key without disclosing key characters or length. The editor trims surrounding
whitespace before Save or discovery. An untouched empty field keeps the
current credential. Whitespace-only input, quoted keys, pasted environment
assignments and keys outside the [provider input contract](../../../crates/rsi/configuration-api/README.md)
show a field error before any discovery or write, including a deployment write.
Padded keys such as `ABCD==` remain valid. An environment
fallback identifies the variable and cannot be cleared here. The empty
editable field and status name the same Host-reported variable, including for
named slots. Only offer that fallback when the Host detected it. Hide the
fallback hint while a typed key takes precedence. When the
default slot is missing a key, the warning explains how to set the family's
conventional variable. Keep its name readable on a phone. A removal receipt
distinguishes an already absent key from a deletion.

The Models page owns its setup updates while mounted. Catalog labels and
reasoning levels update the default model controls in place. They leave the
provider editor, its keyboard focus and text selection, and any provider
card contributions intact. Refresh the provider list and key statuses on
each visit. Updating a receipt, diagnostic or the progress of applying a
revision leaves the editor mounted. Keep the form busy for the entire save,
including dependent key and default-model writes. A key status change updates
its badge and relevant key controls. Discard a staged removal if the slot no
longer has a saved key. Discard unsent edits when its store becomes read-only
or unavailable and explain the current status. Apply these rules up to the
credential write, including while saving the route. A confirmed route change
keeps its receipt even if the key cannot be changed.
Refresh a provider card contribution only
when its configured status changes. The model picker and default model setting retain each catalog row's exact
deployment and model. Both identifiers can contain slashes. A spaced slash
separates them in the displayed route. Model IDs in the editor accept the AI
protocol's 1–255 non-whitespace printable ASCII characters.
The provider overview shows each deployment's name, custom/family tag, endpoint
and credential status dot (with explicit text when a key is missing).
Model identifiers appear in the route selector and the deployment editor.
Long identifiers fit within the settings panel at desktop and phone widths.
Visible field labels also name the provider controls for assistive technology.
On touch screens the provider editor offers 44-pixel targets. Extend the hit
area vertically while keeping 10px between the text and the inside edge
of the input border. Preserve the visible button width, including the
outline of Cancel and Add model. Model rows start
folded (showing the model ID followed by its optional display name, and
supporting drag-and-drop reordering while folded) and expand on demand for
Model ID and optional Display name side by side (stacking on narrow cards),
capacities, input types and reasoning levels; newly added blank rows start
expanded. Leaving Display name blank omits `model_names` for that row so the
model ID is displayed. Discovered models adopt any distinct reported name as
their initial display name. Adding or removing a model focuses the corresponding
row or the add action. Refreshing the dialog can restore focus to an action for
any valid deployment name, including names with quotation marks.
Secondary provider fields—endpoint, DeepSeek wire protocol (showing `/responses`
or `/chat/completions`), request path, family, deployment name, key slot and
retry policy—sit inside a collapsed-by-default Advanced settings fold on catalog
and existing-provider cards, while custom route creation exposes Provider ID,
API protocol and Base URL directly. Each model can inherit or declare image
input via Text/Image checkboxes, and toggle ordered reasoning levels via a
switch plus level/API-value rows and optional default. Text is always enabled.
Model, connector and plugin switches share a 36×20px track and moving
16px thumb. The thumb and track retain at least 3:1 contrast in each
state. In forced colors, invert the system canvas and text colors when
checked. Touch targets, including associated labels, measure at least
44×44px and stay inside their row.
Custom reasoning API values use the same 1–255 printable, non-whitespace
ASCII characters as model IDs. The shorter [managed deployment name](../../../crates/rsi/managed-providers/README.md)
limit applies only to deployment names.
The API value for Off can be customized on routes with configurable wire values.
A blank Off API value selects the protocol's disable instruction. A literal
`off` remains a literal value across edits. DeepSeek shows the fixed mapping
for its selected protocol. A model with no reasoning levels sends no effort.
Only edited values are written. After adding, editing or removing a reasoning
level, focus stays on the affected level or its nearest neighbor. Removing
the last level focuses Add. Protocol changes update the visible mappings.
Replaced controls cannot edit the draft.

Mount the retry editor on the first expansion of Advanced settings. Closing
and reopening it preserves the inputs. A policy remains effective when the
editor is never opened. A retry validation error reveals the invalid draft.
The optional retry editor distinguishes inheritance,
no automatic retries and a bounded custom policy, placing delay and jitter
fields inside a nested Backoff disclosure. It explains the cost of regeneration
after dispatch, groups failure kinds as checkboxes with the retry limit,
and accepts exact provider codes. Code selections can stand on their own.
Keep unchecked custom codes visible during the edit, identify duplicates and
invalid entries, and never truncate the selection. Keep Add on one line and
meet 4.5 to 1 for field labels, hints and the regeneration warning against the
card in either theme. Restoring the deployment
default clears the custom policy. The controls follow the
[managed model contract](../../../crates/rsi/configuration-api/README.md#managed-models).

Each model row identifies its numbered fields and removal action in the active
language. Setup confirmations announce the completed action in that language.
A provider form saves against the revision the operator opened from a sticky
footer with Cancel and Save/Create actions. Refreshing the list keeps the draft
at that revision. A conflicting save preserves the draft and the other editor's
configuration. When the normalized definition still matches the fully applied
revision shown in Settings and no key or default change was requested,
Apply closes the editor and returns focus to Edit without contacting the Host
or announcing a save. A refused form save unfolds any closed section containing an
invalid field and focuses the explanation beside the footer actions. Creating a
deployment requires an unused
[managed deployment name](../../../crates/rsi/managed-providers/README.md).
New drafts suggest a free name and a key name unused by other deployments of
the same provider family. Operators can still choose to share a key. Changing
the family in an existing editor keeps the deployment being edited and clears
the previous family's key input and provider-specific fields.
Saving the form writes an entered key or removes a staged cleared key only after
the Host accepts the provider definition.
The editor offers to make its first model the default for new conversations.
Only first-time setup with no configured default preselects that option.
Changing the provider family keeps the user's choice. Saving the same default preserves its reasoning effort and avoids another settings
write. Saving a different default in Settings leaves the current session untouched.
Only an explicit selection in the composer changes the active session model.
Deleting a provider opens a native modal confirmation dialog with Cancel focused
by default. A pending confirmation expires when the provider revision changes
or the editor loses access. Retired controls cannot confirm or dismiss a
later dialog. Only a confirmed request to the
[deployment owner](../../../crates/rsi/configuration-api/README.md#managed-models)
can remove a provider and its exclusive stored key. A stale request leaves
the key intact. Show the provider and credential outcomes separately.
When the Host attempts cleanup, discard the retired key badge. A later
editor that uses the same address checks its status on demand.
If the reply is lost, flag both requested outcomes as uncertain. Include
the non-secret key address so the operator can check the right entry.
The password field owns the unsubmitted key for one visible editor.
Refreshing that editor keeps the field. Changing or cancelling the editor,
losing edit access, leaving Models or closing Settings clears it. Leaving
Models releases its panel and controls. Other draft fields survive a visit
to another section. Detached controls cannot
edit the draft, start a discovery or submit changes. Leaving a section
does not cancel a save the user has already submitted.
Fetch available models in the Models section header reads a single listing for
the open editor, endpoint and key name. An entered key is used once without
persisting it, and changing endpoint, key or editor, leaving Models or closing
Settings retires any open picker and cancels a pending read. Other settings
remain usable. Check the [configuration discovery reply](../../../crates/rsi/configuration-api/README.md#managed-models)
before opening the picker. An invalid candidate or repeated ID makes the
whole listing unusable. Empty, invalid and unsuccessful listings report
inline under the Models heading and leave the draft, retry and manual entry
available. Returned models open in a
native modal checklist with search and select-all/deselect-all for visible
matches. Search and selection keep the same checkbox controls. Only the
current picker's confirmation creates model drafts. Dismissing the picker
retires its actions and returns focus to Discover. Confirmation preserves edited limits on
kept rows, keeping unlisted rows intact and refusing to empty a non-empty list.
New rows use decimal capacity notation just like manual entry. A discovery
result never becomes a provider setting until saved.

A new provider quota failure announces a non-modal notice without
taking focus or covering navigation. It sits below the workbench panes
and becomes inert while a compact drawer is open. A user with provider
settings access can open Models
from the notice. Dismissal leaves the turn outcome in the conversation.
The notice makes no account request.

On coarse pointers, Models keeps buttons at least 44px in both dimensions
and gives text fields and selectors at least 44px of height. Its saved
providers and account readings remain visible through model row edits.

Check balance in Models requests a one-time account reading for a saved
provider. A balance requires the provider's explicit decision on sufficiency
and at least one decimal amount with its unit. Show the original decimal
text. An incomplete or malformed reading reports balance unavailable. Unsupported
providers, unavailable results and rejected keys have distinct messages.
Closing the editor or leaving Models discards account readings. They do
not enter preferences, transcripts or exports.

Unedited provider fields keep their values, including model identifiers
that match JavaScript object property names. Model display names (`model_names`),
reasoning profiles (including an explicit empty list and an omitted default),
image input overrides and default output token limits belong to their exact model
ID. Removing or renaming a row drops that ID’s overrides. Opening an image-only
OpenAI deployment keeps its language model list empty and the provider cannot
be set as the default conversation model until a model is added.
The Settings header offers “Open configuration file” in `settings.action`
only when the Host reports an editable document for this local operator.
Opening it asks the Host to launch its native editor. A failure or unknown
outcome is announced inside the dialog. No URL, local path or document body
appears in the workbench. Closing the dialog retires the control.

While Settings is open, the background workbench cannot take focus. Opening
Keyboard shortcuts from Settings gives the foreground dialog focus and
closing it restores the active Settings control. The dialog accepts
Escape and Close while its controls load. Dismissal cancels focus transfer
and the controls stay closed even if the download finishes later. A failed
download shows reload guidance inside the dialog. Tab and Shift+Tab wrap
between visible controls, including a collapsed disclosure's summary.
Remote connection shows address reachability above Access address and
Pairing requests. A single origin remains selectable and shows its full
address on hover if it overflows. Copy address and Create QR code share an
action row beside the selected origin. On compact screens, place both
actions below it with equal space and separate touch targets. Copy
address writes only the selected Web origin. A loopback address can invite
another browser on this host, so keep both actions alongside its warning.
A single click creates a locally rendered QR invitation. Copy invitation
uses the same fragment link. Opening it prefills a six-digit invitation
code on the sign-in page. A browser without an invitation uses Request to
pair and receives an eight-character comparison code. Both paths display the
comparison on the requesting device and in Settings. The owner must check
that it matches before approving the corresponding row. Pairing requests
and the owner's QR invitation remain independent. The requesting browser
supplies the automatic family and platform label. No sign-in credential
appears in either link.
The named device management list identifies the current local device separately
from paired browser registrations. Use the same browser family and platform
as Device information, including Chrome on iOS and in headless sessions.
Keep the live status and current-device badges aligned
with the name even when the line wraps. Only paired registrations offer revocation.
Submitting a revocation closes its confirmation immediately, including while
the device list is catching up or the result is uncertain.
The local owner row needs no space for sign-in history. No history is stored.
When the focused device or request disappears, return keyboard focus to
the section heading. Keep focus there during an owner action. When it
finishes, follow an invitation to its next control or a failure to Refresh
only if focus is still on that heading. A device change or a direct pairing
decision must leave an unrelated invitation alone.
The owner compares the number on the requesting browser before approving.
Both screens identify pending, cancelled, exhausted and expired invitations.
The owner can review and revoke registered devices. Show Refresh only
after a recoverable observation failure or an unconfirmed change. An owner
restriction explains where to manage devices. If the focused controls
disappear, keep keyboard focus in the section. An open invitation updates
while the panel is visible. Closing the panel releases the view without
deleting the invitation.

Settings renders one ordered root `settings.section` list. General and Models
register at orders 0 and 10. The owner-only preset editor uses 20 and
Remote connections uses 30. Other sections participate in the same order.
The dialog, tab selection and focus are available as soon as the launcher
reports expanded. Escape during a section load dismisses the dialog and
cancels placement. Only the selected section loads its editor. Each visit
uses the [view loader](runtime.md) and reads the current settings under its
own registration. While the editor loads, its host announces progress.
A failed import leaves the other tabs available and can be retried by reopening
the section.
A section owns its visible panel and receives a close action for that mount.
Background updates and changes to other sections preserve its form and focus.
When a new configuration revision replaces the focused text field, restore its
selection range and direction in the corresponding field.
Finishing a provider save refreshes the model editor only while Models is
visible. An open General disclosure keeps its input and keyboard focus.
Replacing the selected registration opens its replacement. Removing it returns
to General. Removed tabs and close buttons cannot navigate or dismiss a later
dialog. Leaving Remote connections stops observation. Its retired controls
cannot subscribe, invite or decide on a device.
Settings focuses the selected tab on entry, including when opened directly
in Models. The [Desktop update indicator](#desktop-update-channel) links to
its row inside General. Closing releases the panel and restores focus to the opener. Arrow keys, Home and End navigate the tab list. Selecting a
section keeps the tab buttons mounted and moves keyboard focus with selection.
Focus reveals the tab in the rail. When focus stays in the header or section,
the rail keeps the selected tab visible through programmatic navigation and
width changes. A focused navigation action takes precedence.
Settings tabs use medium-weight section icons. The Models tab and the
compact model picker share a database and gear outline. The picker
uses regular weight alongside the other composer controls.
On phones the settings navigation lays out cells horizontally with their section
icons and full single-line labels (`min-width: 108px`, `4px` gap), scrolling
horizontally so the next cell peeks past the viewport edge and reveals the
selected or focused tab or action in view. Resizing the dialog keeps
that target in view without moving focus out of the panel or remounting
its contents. On coarse pointers the navigation buttons provide at least
44 CSS pixels of hit height (`40px` visual pill on fine pointers) with four CSS
pixels between them. The Settings header
also keeps 44 CSS pixel targets on touch devices.
General offers [shared preferences](../../../crates/rsi/client-preferences/README.md)
for coding views, Chat suggestions and link opening. A preference with
descriptive text keeps its row layout as the text or locale changes.
With Coding Tools off,
Chat hides Trajectory and file change summaries. Files, approvals and original
messages remain accessible. A window with the sidebar browser enabled can
choose where to open HTTP(S) links in Chat. An ordinary click or keyboard
activation opens an admitted address in a fresh sidebar tab by default.
Modified clicks, downloads, mail and workspace links keep their own actions.
Without a sidebar browser, Web links use the external destination.

The sidebar connection indicator offers an immediate retry during an
outage, shows a pending attempt and briefly confirms recovery. If the
navigation pane is hidden, the recovery control remains in the main pane.
An expired sign-in replaces retry with a reload notice. A healthy
connection requires no persistent badge.
Closing Settings releases its navigation actions. Leaving General releases its
preference controls. Retained controls cannot open another panel or change a
preference after release. A save already sent can still complete.
The Plugins button follows the tab list in Settings. Tab reaches it and
Enter or Space opens the My plugins view. Arrow keys stay within the settings
tabs. Plugins also opens a full-bleed main-panel workspace (`[data-plugin-panel]`)
from the sidebar or rail, topped by a 52px sticky bar (`0.5px` bottom border)
carrying a Plugins heading. Enabling Custom plugin indexes reveals My plugins
and Discover tabs. The selection underline appears only when another tab is
available. Refresh and Add plugin share the right side on My plugins
with a 12px gap between their visible edges. The split menu trigger is
32px wide and the desktop controls share a 32px height.
Add plugin has a `320px` split menu for plugin indexes and MCP servers.
Opening it by touch, click or Down on the split trigger focuses its first action.
Up, Down, Home and End move among available actions. Escape closes the
menu and restores its opener. Keep the focused action in view through
window resizes. Align to Add where supported and center the menu within
the viewport otherwise.
Back stays visible without hovering and returns to the conversation.
Arrow keys move focus across the top tabs. Enter or Space selects a tab.
On compact screens the navigation toggle and Back use 16px outlines
in a separate 48px row above the plugin panel. Closing the drawer restores focus to its toggle.
Tabs wrap before they can push actions offscreen. The compact split
button keeps its 32px appearance. Refresh and Add use the same medium
corners as the search field. The Refresh outline sits inside its 32px face. On touch screens the header controls, Clear
search and Save each provide at least 44 × 44 CSS pixels of touch area.
Refresh, both Add actions, Clear search and Save keep their rounded
appearance inside separate rectangular targets. Save keeps its 31px face.

My plugins (`#rsi-plugins-installed`) presents a two-column split workspace
(`grid-template-columns: var(--mine-sidebar-width, 228px) minmax(0, 1fr)`,
collapsing to a single column with a mobile back bar below 768px): a sticky left
navigation rail resizable between 228px and 320px via an 8px `role="separator"`
handle, containing a 32px `R12` search box with an 11px Search outline and 34px `R12` entry rows (`22×22px`
artwork icon, title and an update dot or enabled switch only when supported) grouped into
`data-mine-group="installed"`, `"builtin"` (Subagent, Web search and fetch,
Agent loop, Shell and Session titles), `"connectors"` (with a `+` `Add MCP
server` header action and configured server entries), and `"experimental"`.
The separator responds only to the captured pointer. Apply its release
position even if the last motion was coalesced. Cancel further updates on
capture loss or cancellation. Keyboard and pointer changes share the same bounds.
Experimental offers Session search for the [agent history tool](../../../crates/rsi/history/README.md)
and model selectors for Auto permission mode, Timeline reports and Translation.
The Session search switch writes `rsi.history.agent_search_enabled` for
the Host owner. Manual searches stay available. Use the actual hidden
count for Show more and reveal matching rows while filtering. Keep the Connectors shortcut visible in the initial phone
view of a clean profile. Use the sparkle icon for official enhancements.
Distinguish [running capabilities from permission to change the profile](../../../crates/rsi/configuration-api/README.md#enhancements-catalog).
One expandable guide above the cards contains the command for copying a
read-only Host profile. Each affected card links to the profile. Explain
automatic Local discovery on Program and the explicit path on Shared
Node.js. A configuration check does not establish that a binary was found.
Present each missing prerequisite once. Name the exact operation for a
missing grant, including a change in the opposite direction after a save.
Show the desired state alongside the observed one only when the
distinction matters.

A single profile edit has one preview. Starting another replaces its
pending or displayed predecessor. Refresh can retain a preview only while
the Host epoch, target, proposed change and edit permission still match.
Starting a write retires earlier reads. A pending or unconfirmed receipt
requires a successful read started after the reply before another preview.
A failed reload cannot leave controls in the saving state. Preserve
focus across a matching refresh. Changing a preview or saving one item
keeps unrelated controls and disclosures mounted. The Plugins header
owns Refresh for this catalog. Keep keyboard focus there while reading,
expose busy state and coalesce repeated requests. Show each outcome
once beside its action and reserve panel-wide status for catalog reads.
If saving removes the edit action, focus the result. Leave focus alone
when the user moves on before the response arrives.

Filtering inside the left rail matches names, summaries, package IDs, and English setting keys locally without
fetching Host data. The padded search label focuses the field. A nonempty
query puts Clear search next in the tab order. Clearing restores the
groups and returns focus to the input. On touch devices the label and
Add MCP server each provide at least 44 × 44 CSS pixels of hit area.
On touch phones, center the separate Refresh and Add icons 44px apart.
Keep Add and its menu visually joined with separate touch targets.
Use the regular single-pixel chevron inside the phone row button,
so tapping the arrow opens the same detail as tapping the label.
The server switch stays a separate target. A rail button identifies the current detail
with `aria-current="page"`, including a custom server opened from the server
overview. Only tabs use `aria-selected`. The collapsed Connectors list keeps
six official services visible, including the selected one. Custom server
switches remain available outside the disclosure. Experimental has a
separate disclosure for Host profile, Timeline reports, Translation,
Session search and direct links to the six built-in capability cards
in Enhancements. A fresh profile shows **Show 10 more**. These links
load the catalog on demand, using the same detail and review controls
as Enhancements. Keep Session search in the collapsed list while enabled.
The selected item stays visible and the count reflects the remaining choices.
Auto permission mode and Session search share their respective live
settings with their details. Give enabled rows regular text contrast and
include known switch states in keyboard and screen reader descriptions.
Open the history settings stream only while Plugins is mounted. The two disclosures retain their state
across tab visits. A direct link reveals its target and focuses the detail,
including Host profile opened from Enhancements. Back reveals its origin
when needed to restore focus. While filtering, collapsed entries in an enabled group
participate and disabled groups contribute no matches. Tab follows the displayed
order. A keyboard-focused settings entry shows its summary below the name.
Reuse this description on ordinary configuration pages. Where a task
may share data or incur charges, explain that in the detail.
Back restores focus to the originating row, or to search if the row was
filtered out. Escape clears a nonempty filter and Enter opens the first visible matching
entry outside text composition. With no item selected, the right detail pane
displays a centered theme-adaptive inline SVG illustration and prompt.
An open detail has a maximum inner width of 960px. Desktop keeps 40px
side insets and phones use 20px. Narrow enhancement cards use 12px inner
padding. Returning to Installed restores the full phone width. Hidden
pages must leave other details and the list at their original widths.
Selecting an entry
mounts `UnifiedPluginDetail` in the right pane (`48×48px` `R12` icon tile, `22px`
title with version/status tags, description, `36px` action controls, `Settings |
Overview` underline tabs, flat hairline-divided settings fields with `34px`
controls, and an optional `260px`
metadata/facts rail on wide containers) while keeping the left rail visible on
desktop. Use the same illustration in an Installed row and its detail,
including the checked shield for Auto review. Plugin illustrations use
the full 22px row and 36px detail canvases. Plain action glyphs use a
smaller canvas to keep their visible size consistent with the illustrations.

The Installed pane owns one labeled Back button for every selection,
including Workspace plugins and extension details. Keep it and its focus
when a detail refreshes or its label changes language. Hide it in the
overview. Its chevron points left. Back remains visible in the top margin
without covering the detail header. Its entire keyboard focus ring stays
inside the scrolling pane, including on touch displays. Below 768px
Back stays at the top of the pane as its contents scroll. Reselecting the current row focuses the detail
heading without discarding edits. Host plugin status
is an on-demand disclosure, visible without hover when no detail is selected.
Below 768px the list and disclosure scroll together under the search field.
The disclosure follows the last group without covering its actions.
On phones its summary fills the row and gives touch users at least 44px
of height. Opening Plugins or a settings page does not query the Host
inventory. Closing Plugins cancels any
in-flight inventory read and releases all tabs, shortcuts, disclosures, and
retired callbacks.
A configurable Host instance opens its own page with the observed status,
module and instance name. Back returns to the originating control. Removing
its renderer restores the inventory and focuses the disclosure if the
control is gone. These actions need no inventory refresh.

Expanding the disclosure reads its first page on demand. Collapsing it and
returning in the same workspace preserves the current page. Refresh reads
that page again. The header Refresh action names Host plugin status in its tooltip and
accessible label when it opens the disclosure. It requests one page,
even when the first read fails immediately. If a detail is selected,
keep the summary visible while focused so a keyboard user can collapse
and reopen the same page without leaving the detail. While that
read is pending, the header action indicates it is busy without losing focus.
Sections with their own refresh action remain available.
Keep the last successful rows visible while refreshing or paging and on
failure. Before replacing rows or their configuration links, check the
[Host page](../../../crates/rsi/configuration-api/README.md) source, requested
slice, ordered identities and lifecycle labels. A malformed reply leaves
the same controls available for retry. Show progress or a localized error
alongside the controls. Only one read runs at a time. After turning a page, focus the
list only if focus is still on the paging controls.
The plugin tab list wraps when its labels cannot fit a narrow window.
Arrow keys, Home and End only move focus. Enter, Space or a click selects
the page. Passing through a tab never starts a Host request, dismisses a
credential draft or cancels an authorization. Selecting another page
dismisses secret inputs and pending credential confirmations. Other settings
drafts, including MCP import choices, remain available while the page is
hidden. Returning to Connectors in the same Plugins view keeps the current
server list and its settings revision. Reopening Plugins reads a new list.
With no repository or installed packages, Discover offers Add index source
as its single action. The source form and populated catalog each offer
Refresh. Adding a source reveals the repository fields without contacting
the publisher. The Add plugin shortcut waits for the Host's initial catalog
read, then focuses the source name. Verifying the form or selecting a saved source requests
a signed listing. Saving a source is explicit. Forgetting a saved entry
keeps installed packages and the launch default intact.
A failed first read leaves Refresh available. If retrying opens an empty
catalog, focus moves to Add source.
Discover shows the selected packages and
lets the owner choose a signed repository, search an authenticated listing
locally and review the package and source before installation. One row per
package combines its installation status and available actions. Loading
more installed packages filters only the new rows against the current
query. Focus goes to the first new matching action, then Load more or
Refresh if there is none. Installed packages absent from the source remain
removable. Matching digests identify
an installed package. A differing digest is a replacement,
without assuming a newer version. The review dialog shows the pinned key,
root manifest and exact transitive dependency digests before acceptance.
While a connector or catalog review loads, the initiating button keeps
keyboard focus and ignores repeat activation. Leaving that page cancels
an arriving review. A hidden page cannot open a confirmation dialog.
A source selection lasts until the service restarts. Selecting another
catalog leaves an admitted operation bound to its original source.
Removal identifies the exact installed generation and asks for confirmation.
Changes affect future launches. The installation status and explicit cancel
control are independent of the source form. Closing Discover releases
observation. Reopening restores the most recent [operation](../../../crates/rsi/configuration-api/README.md#package-selection)
without submitting the change again.
Installed opens individual settings for Shell, Agent loop, Subagent,
Web search and fetch, the four auxiliary tasks, Session search, MCP and local diagnostics.
An extension section starts at least 12px below the preceding
configuration. An empty section takes no space. An Installed detail page offers
`plugins.item.control` beside its title, keyed by the page ID. It releases
the root control on return to the list or when the detail page closes.

Installed groups built-in settings and extension entries separately.
Only groups with matching entries show their heading. Both share the
filter, keyboard selection and Back action. The [detail renderer](renderers.md#reactive-kernel-slot-semantics-and-reusable-component-factories)
can select another entry from the same plugin. Removing the selected
entry returns to the list and restores focus to the filter if focus was in
the removed content. Closing the workspace retires its navigation callbacks.

Numeric controls use their owners' ranges. Built-in plugin settings pages
(Shell, Agent loop, Subagent and Web search and fetch) use one `settings/describe/3`
response for the current values, edit version and user-overridden fields.
These fields are marked with an Overridden badge and an explicit per-field
[Reset action](../../../crates/rsi-settings/api/README.md) that restores
the inherited value without rewriting unrelated overrides. A Subagent
save applies edits and returns fields to inheritance in one revision.
For a mix of assignments and resets, send the remaining explicit overrides
and the new values together as a conditional replacement. The
[Subagent schema](../../../crates/rsi/core/src/settings.rs) has a closed set
of complete, non-secret fields. Inherited limits stay absent. Read-only
settings providers disable editing and reset controls. Settings saves apply only
edited fields under their original registration and revision. Discard restores
the last accepted values locally. One accepted reply updates the displayed
values and controls together. If the Host rejects the values, keep the
draft and edit version so the user can correct or discard it without
reloading. A conflict or uncertain outcome keeps the draft visible and
prevents both Save and Reset until Reload establishes the current version.
When disabling a focused control drops keyboard focus, return it to the
saved field or confirmation after a save, to the affected control after
a reset, and to Reload after a conflict. Reload returns focus to the first
editable field. A pending action cannot take focus from a new destination.
Leaving the plugin retires pending edits and their UI callbacks.
Shell controls describe the [foreground wait and retained output](../../../crates/rsi-shell/native/README.md).
Label the wait as a default. Its hint explains that commands still running
when the wait expires continue in the background. Direct commands and
`run_code` calls have the same behavior.
The output limit hint distinguishes the end of each stream returned in the
result from the full output that may be saved to a file.
Numeric hints and disclosures are associated with their inputs.
The Save label uses the same color as the input surfaces against the primary fill.
The button grows with its label and centers it on the visible face.
On coarse pointers, Save, numeric fields, Help, Reset and provider and model
selectors have separate targets at least 44 CSS pixels wide and high.
Keep compact outlines aligned with their labels. Center the native arrow
inside the visible field and keep the touch area clear of adjacent hints.
The native select owns the full touch area so tapping its edge opens the
picker. While a native picker is open it owns the keyboard. Escape closes
the picker and leaves the surrounding panel or dialog in place. Tapping
a number field's label focuses that input. Help and Reset cannot intercept it.
Subagent settings pair a two-column `Limits` grid (`Maximum recursion depth` and
`Subagent parallelism limit`, each with an inline `?` help disclosure) with
`Model selection`. Side-by-side numeric inputs stay aligned when only one
limit has a Reset action, its header wraps or a help disclosure opens.
Explain when the [delegation model rules](../../../crates/rsi-agent/kernel/README.md)
use the configured default or parent route. Distinguish an explicit choice
by the parent agent from a model supplied by the Subagent's role.
The Host owner can switch explicit selection on or off immediately.
Keep the saved manual list and any draft edits when it is off.
Follow the [selection policy](../../../crates/rsi-agent/turn-protocol/README.md#child-model-selection).
Lock the checked **Default** row to the fixed model, or to **Follow the
parent conversation** if there is no fixed model. When a fixed model
is selected, the parent is a separate choice. Keep an inherited exact
manual list intact until an explicit policy edit. When enabling an
empty list without a parent preference, grant just the automatic
default. Explain when a saved exact list still controls explicit choices.
A locked checkmark never changes the underlying manual choice. Moving
the default restores that choice.

Group exact routes by provider in collapsible sections. Show the model ID
and any distinct display name together so similar names stay unambiguous. **Select all**
and **Clear** affect the current group and keep the default checked.
Distinguish unavailable saved routes from pending or failed discovery.
Keep them editable and retain keyboard focus when the catalog arrives.
A retry restores focus to the default model selector without losing the
draft. Show the Host limit when a manual selection exceeds it. Limit
edits and changing the master switch leave the model list alone. Resetting
the fixed model restores inheritance. Save the parent preference and
manual routes together when editing the allowlist. Enabled selection
needs a parent preference or a nonempty manual list. When Reset would
remove the only one, offer **Turn off and reset**. That action also
restores the switch to its inherited off value in the same revision.

Web search and fetch presents two provider sections (`Web search provider` and
`Web fetch provider`) whose provider selectors map onto `rsi.retrieval`
(`web_search` and `web_fetch`) and read `retrieval/providers/2` dynamically
(with an explicit Retry control on failure) to display the Host's active Search
and Fetch provider descriptions. The available choices follow the
[retrieval owner](../../../crates/rsi-retrieval/README.md).
Show the settings read status and any Reload action before the key
controls until settings arrive. Keep key management available independently.
Display provider selections and their hints only after the Host supplies
the settings. A provider list alone cannot establish that a tool is off.
Each capability
selects one of its published providers or Disabled. Publish both lists
together after checking bounded labels and distinct provider IDs within
each list. An invalid list leaves both selections intact and offers Retry.
Keep an unlisted saved provider visible but unselectable alongside the
available choices. Mark it unavailable only after successful discovery.
Discarding edits restores that selection. Each section and
selector share a heading. The hint follows the selection and explains what
leaves the Host. When search is off, explain how to reuse a saved key or
add a missing one. When fetch is off, describe the public URL requirement.
Neither hint names providers that may be absent. A successful empty list says
that no provider is available for that tool.
Selecting DeepSeek discloses the paid API, the query or
public URL it receives and the dedicated key shared by Search and Fetch.
Changing providers applies to new Sessions and stops the affected Tool
in Sessions pinned to a different provider. Disabling a Tool preserves
the saved key until it is explicitly removed.
The Exa and DeepSeek key disclosures have 44 pixel targets clear of the
hints and stay usable if provider discovery fails. A retry refreshes the available choices
without discarding edits or reading a credential. Enter in a key field saves
only that credential, leaving provider drafts untouched. When a key action
replaces its focused control, move focus to that provider’s status. Tab
continues to the available actions. Opening a disclosure and completing a
request leave later focus choices alone.
Credential controls read availability on demand, erase the
input when saving, collapsing the editor or leaving its page, and confirm
deletion by name. This also applies to MCP bearer tokens.
A retrieval status must match its provider. Connector
status and removal receipts must match the displayed server and the
credential owner and slot. Only a valid, editable status enables changes.
A write receipt cannot represent a removal, and a removal receipt must say
whether it removed a value. An unconfirmed mutation offers a fresh status
read without replaying the write. Collapsing a
server account, leaving its list or switching tabs ends the account
interaction and cancels a pending sign-in, including one whose link arrives
late. Expanding it again reads credential availability afresh. Retired
controls cannot submit a saved or discarded value.
Official connectors open a service detail page with setup, sign-in and
connection actions. Custom server rows show a real enable switch and open an
HTTP or local stdio editor. The Host supplies each caller's available transports.
The initial server read fills the Installed list. Build the overview or
editor when selected. Show the requested heading while the list loads.
Completing a read must leave focus in Search or any other destination
the user has since chosen.
Enabling a server from the list changes only its accepted enable setting.
Keep the list switch focused and retain unsaved editor fields, including an
unfinished new server. If a lost reply reveals a different definition for
the open server, discard the obsolete form and its secrets, then show the
current definition or return to the overview if removed. An enable change
alone updates the switch and editor checkbox. A new server name must still
be free when the user submits the draft. Completion of that save leaves any
newer draft open. A replaced server row cannot reopen its editor or toggle
the server, even when its replacement has the same ID.
Before enabling a local process or changing its launch settings, a confirmation
shows the proposed executable, cwd, argv and environment variable names,
including newly entered secret names, even with the phone editor closed.
It omits environment values. Offer to keep a saved secret only for the same
variable, executable, working directory and ordered arguments. If these
change, require a replacement before confirmation or submission. Restoring
the original command restores the option to keep the value. Keep both
prompts readable in a 320px-wide editor without obscuring the variable
name or shrinking touch targets. The Host
[enforces the binding](../../../crates/rsi/configuration-api/README.md#connector-management).
For duplicate names, focus the later occurrence and keep the draft intact.
Renaming or removing either occurrence permits another submission.
Cancel restores the previous switch state and returns focus without saving.
The owner can [scan known configurations](runtime.md#mcp-server-files), inspect
candidates by source and import selected rows together. Review keeps conflicts,
unreadable files and empty sources distinct and preserves choices on conflict.
Selecting an entry excludes other sources for that name. A relative
executable or working directory needs an absolute path before import.
Editing these paths leaves other choices alone. Deselecting a row keeps
its edits for the duration of this review. All sources must be reachable
by scrolling the list independently of the confirmation controls.
Dismissing an import keeps its submitted request in flight. Keep the
launcher focusable and unavailable until the server list settles. A rejected
import replaces the progress message on the overview as well as in the
open dialog. After dismissal, offer Reload to review the current list
without resubmitting.

At submission compare the proposed server with the displayed definition,
including any accepted list switch. A new secret always counts as an edit.
If there is nothing to save, focus that result in the form, including
on submission with Enter. Restore Test for an enabled server.
Leave the saved version, any pending refresh and the live
connection alone. A real edit still uses the displayed version. Changes
only to Tool selections or resource templates do not change an approved
command or require confirming it again.

A save updates the committed server separately from its live connection state.
Show pending reload and failure with a retry action. Keep Test connection
available after saving a secret. Discard submitted secret text, reconcile a
lost save reply from the Host and never automatically resubmit. Tool selection
starts empty and preserves saved names missing from the discovered catalog.
While live settings are pending, omit readiness badges and extra tool choices
from that catalog. Keep saved selections and the results of an explicit test
of this version. If application succeeded but the observed catalog is already
out of sync, confirm the save and offer Reload to review the current servers.

The Connectors and Custom plugin indexes detail pages explain the feature
and expose a switch using accepted
[Profile settings](../../../crates/rsi/client-preferences/README.md).
Keep the switch beside its heading in both states. It stays focusable
and ignores repeat activation while the setting saves. On touch screens
the rounded switch track sits inside a 44 × 44 px rectangular target.
When enabled, the action to manage the feature follows the description. Hiding a
section preserves its configured servers and saved signing authorities.
Counts are shown only when they describe observed items.

Local diagnostics has an explicit switch and Clear action, and describes
the [short-lived, local record](runtime.md#local-diagnostics). Leaving the
detail releases its controls and event observer without changing the
user's choice. Clear removes the entries and leaves recording enabled.
Open a server's OAuth disclosure to check its saved credential on demand.
Starting a connection provides a browser link to open on the host computer. The page reports cancellation, expiry and loss of
access. Refresh tools inside OAuth contacts only that enabled server using
its saved credential. The matching [refresh response](../../../crates/rsi/configuration-api/README.md#connector-management)
updates the available tools in place, preserving draft fields, checked tools,
the open account and focus. It requires no reread of the server definitions.
The action follows the saved enable switch, including changes made from the
list while the editor is open. The server overview offers a separate,
explicit refresh of all enabled HTTP servers, including fixed ones.
This applies pending settings and removals without starting local or SSH
processes. If activating a saved server is pending or fails, the editor
offers a retry named for that server. HTTP refresh uses the current committed
configuration. Test connection checks the exact saved version. Keep progress
and the result beside Test, including after adding discovered tools. Report
the tool count in the selected language. Leave
keyboard focus on the action unless the user moves it, and accept only one
test at a time. Keep the saved configuration outcome separate from the test
result. Showing progress must leave the action under the pointer.
Reloading from a rejected test brings its heading back into view if the
focus was still on Reload. Editing retires an outstanding test and its message.
A new test clears the previous test's recovery action.
Ignore results for a different endpoint, credential or superseded version.
Changing the saved switch during a test also retires that test. Test is
available only for a clean, enabled server. For a local
process retry the operator must explicitly accept the displayed command.
Bind that confirmation to the [reviewed server settings](../../../crates/rsi/configuration-api/README.md#connector-management).
If they have changed, offer to reload them for review. Never retry the
command automatically. A denied refresh can also mean that an HTTP
endpoint became a command. Report the action denial and offer Reload
without claiming the device lost all settings access.
The Plugins header only rereads saved
definitions. Signing in never initiates discovery by itself.
Removing a saved credential is a separate confirmed action. A delayed
account response leaves keyboard focus wherever the user moved it.
Workspace shows the selected workspace's
plugin declarations and approval controls. Host profile loads the editable
profile and its leaves when selected. More profiles and leaves are loaded on
request. Changing or reloading a profile retires the previous leaf read and
its edits. Only controls from the current selection can edit the next save.
Closing Plugins also retires the selector and both paging actions.
Only granted changes are editable. A list with no available edits reports
read-only access. Each row distinguishes its instance from the owning plugin
and provides at least 44 CSS pixels of hit height. Keep the selector and
Save in view while the list scrolls. If the controls and one row cannot fit
together, the panel also scrolls so each remains reachable. Saving uses each
selected leaf's exact target and plugin. Commit with the Host epoch and
digest from the corresponding preview. Both editing surfaces ask before
enabling a shared Node.js runtime or external plugin host. Explain
[the access granted to that runtime](../../../SAFETY.md) in terms of
the user's account and data. Show the proposed action, profile, entry
and plugin in the review. Keep the Host epoch and digest on the wire.
A retired selection or preview dismisses its confirmation without saving.
Feedback beside Save distinguishes source publication from
activation on the Host and warns when directory sync is unconfirmed. The
editor reads the source again after saving, including partial or uncertain
results. A new edit clears the previous result.
Returning to the conversation preserves
its draft and open inspector. The sidebar Settings action and keyboard shortcut open General with Preferences
(language, appearance, font size), Chat experience (default session permission,
work details, collapse timing, folded replies, and performance/usage detail),
and Interaction and shortcuts (composer submission keys and device shortcuts).
In both built-in themes, font size descriptions and font field hints have at
least 4.5 to 1 contrast against their backgrounds. Select arrows have at
least 3 to 1 contrast against the control. The language selector and font
size stepper have a 36px surface with 44px hit areas on touch screens.
### Permission mode confirmations

Default permission edits the versioned `rsi.agent.permission_default`
setting for future Sessions. The chooser, General settings and `/permission`
share a registry and one confirmation host. The risk introduction for
Full access explains that commands can run outside the workspace without
a sandbox. Auto is experimental. It permits the same reach after a
response-wide review, subject to the Host policy. Identify the review
model, link to settings and explain the typical 30–40% extra token cost.
Name the affected scope. Focus the risk acknowledgement first and require
it before confirming. Disabling Auto withdraws a pending Auto confirmation
for either scope, including a request to remember the choice. It leaves
a Full access confirmation alone. Cancelling, changing the target or closing the
dialog clears the choice. A separate “Don’t remind me next time” option
dismisses only this preset’s introduction. It cannot turn on review.
Changing the current mode leaves the default unchanged. Re-picking the
current default in a private composer creates no Session. A lost save or
conflict reads the Host result once and reports any uncertainty.

Plugins → Experimental offers Auto permission mode. The owner can switch
it on and change “Allow safe calls without review” independently. Disabling
it follows the [Host policy](../../../crates/rsi-agent/permission/README.md).
For new Sessions, show the [effective default](../../../crates/rsi/core/README.md#live-agent-settings)
when the saved Auto default is unavailable.
A pending review fallback shows the total above the ordered list so the
scope of the decision stays visible while scrolling. Separate consecutive
proposals with a rule and 10px on each side. Each numbered Tool
uses the same previews as a direct approval, with literal commands and
program text. The Host supplies the original arguments here. Keep unrecognized
arguments and requested timing options visible as JSON, without inferring
prepared limits or a sandbox.

Use the composer's space in the owning Chat pane during this decision. Keep
the draft mounted. Move focus from the editor to the scrollable proposals
when the batch arrives. Give the scrolling text one Tab stop, including
for prepared approvals. Code previews wrap inside it. Tab from the batch
reaches Reject all first. Keep the countdown and both decision buttons
outside the scrolling text. Only an explicit button choice answers the whole response.
No remember action is offered. A keyboard decision returns focus to the same
editor unless the user moved on while the answer was pending.
Exact prepared approval rules remain separately editable in the permission
menu. Answer receipt and rule persistence report their outcomes separately.

Place review shields on the atomic tool header or the outer program header
for the originating response. A checked shield marks a safe call. Use
the Auto shield for reviewer decisions, and a slashed shield for a
fallback to the user or an unavailable reviewer. Each shield is a help
button. Keyboard focus previews the decision immediately. Hover previews
it after 200 ms unless another popover is open. Tap, click or press
Enter to keep it open. Activate again, move focus, tap outside
or press Escape to dismiss the explanation without changing the call.
Use a 44px touch target and fit the explanation in the viewport.
The accessible name includes the visible status. A shield without text
speaks the full explanation. Distinguish a denied action, its stopped
siblings, a user rejection, failed review and storage exhaustion. Keep
the shield, inspector and other controls 8 px apart in a single accessory
area. When the title and actions cannot fit side by side, move the
accessories below the title and above the output. Keep file links
usable at the largest text size. Blank header space toggles the
disclosure. Accessory clicks and keyboard focus are independent of
the toggle.

The unauthenticated launcher shell detects `en` and `zh-CN` from browser
language preferences.
All connected windows adopt an accepted language, theme or typography edit.
Until a language is selected, each window follows its browser's ordered
languages, falling back to English. The workbench loads the Chinese dictionary
only when the active preference or Automatic selects it. Keep the launcher’s
language until the workbench can present its selected language. If the
dictionary fails to load, use English for this window and show a reload hint.
Keep the saved preference. Dismissing the hint or switching to English
clears only the hint, leaving unrelated errors intact. A late load cannot
override a newer choice.
Both dictionaries cover the same active controls and dynamic messages,
including messages selected by Host status codes.
A language change updates the open General
panel in place, preserving expanded font controls, drafts, focus and selection.
The served workbench uses the Profile color scheme before first paint and its
font choices before mounting. Subsequent changes arrive on the same preference
observation as composer settings.
Preview language and theme changes immediately in the current window,
including after closing and reopening Settings. Each pending choice stays
visible while the other saves. A newer choice replaces an unsent edit of
the same field. Selecting the browser's current language still saves an
explicit Profile preference. Other Profile changes apply during the save.
A failed save restores the last accepted value for that field. Disconnect
discards both previews.
An unedited font field follows the Profile even while focused. A draft
font value stays editable until committed. Each size can be entered directly,
adjusted with arrow keys or stepped by one pixel with the adjacent buttons.
The controls reflect accepted values and disable at their respective limits.
A step affects only its own role, including when several changes arrive
before a save completes. Devices with read access can inspect the shared
values but cannot adjust them.
The three appearance options share a row when their group is at least 360 CSS
pixels wide and stack vertically in narrower groups. Selectors fit their options.
A group with less than 320 CSS pixels for content places selectors below
their descriptions. The remaining rows stack below 280 CSS pixels.
Conversation text, including the draft, uses 10–22 px (default 14). The draft
keeps a 16 px minimum on coarse pointers. Its line height follows the
conversation size while the action bar keeps the interface size.
An adjacent disclosure exposes
inline code, code blocks, diffs and tool output at 10–16 px (default 11), and
terminal output at 10–20 px (default 13).
On coarse pointers General gives each selector, the shortcut button,
the font disclosure, size buttons and editable fields at least 44 × 44 CSS pixels of hit
area. Selectors and editable fields use text of at least 16 CSS pixels.
The disclosure also accepts a comma-separated list of local font families for
interface and conversation text, code, and terminal output. Each family field
describes where it applies and links to the shared list instructions. Enter or leaving
the field applies the list. Enter during IME composition keeps the editor
active. Each list precedes the role's built-in fallback fonts. The interface
and conversation keep the Apple and Windows system faces first, then Arial
or its system substitute. Chinese fallbacks include Noto Sans CJK SC after
the Apple and Windows families. Code and
terminal stacks end in the generic `monospace` family to preserve cell widths
when the named fonts are missing. Clearing a field restores the built-in
fallback in every connected window.
Each size affects its own content. Workbench controls keep their normal size. The
composer's model configuration action opens Models directly. Provider settings
are read when Models is selected. On wide screens the Settings panel has a
vertical section rail and keeps its size as the selection changes. Below 768
CSS pixels the dialog fills the viewport and the sections scroll horizontally.
The header and section controls stay visible while the selected panel scrolls.
The scroll area leaves room above and below focused controls for the whole
field and its focus outline, including when the keyboard opens font options.
Closing Settings returns focus to the current opener even if the session list refreshed.

The Models section
drives revision-fenced [Configuration](../../../crates/rsi/configuration-api/README.md),
[Settings](../../../crates/rsi-settings/api/README.md), and paginated `models/list/1`
operations. Credential writes wipe password inputs immediately before awaiting
the Host. A confirmed receipt identifies the operation. Removal also reports
whether a stored key existed. Missing or malformed receipts leave the result
unknown and never cause an automatic retry. The panel keeps the latest three operation receipts in memory,
newest first, separately from provider convergence diagnostics and the
default model selection. The composer model control updates the active Session's model directly via
`session/select-model/1` (and persists the Host default model in the background
when settings access is permitted, without blocking or failing the Session
selection) without exposing a separate scope selector, or updates the Host
default directly when no Session is active. Reasoning-effort choices come from
`models/describe/1`.
A model-selection reply updates the composer that requested it. Switching
conversations preserves the new conversation's model and errors. A confirmed
write to an inactive conversation is visible when that conversation is reopened.
An uncertain model change keeps its original request ID, selection and
predecessor for an explicit retry. The workbench checks the receipt once
after a lost reply. Opening a conversation reads its model and predecessor
together from `session/model-selection/1`. The workbench opens its live
observation at the control and Fact watermarks of the first history page.
Live control watermarks, projection cursors, and accepted command receipts
advance the active Session's observed command revision (both draft revisions
and durable control sequences) without notifying views. A read already in flight
cannot rewind the observed predecessor. If a model or draft preset command still
encounters `command_revision_conflict` from a concurrent writer, the workbench
reconciles to the authoritative revision and retries once with a fresh request ID.
Usage reduction and command
discovery run when their respective consumers request them.
The composer and Settings share route descriptions for the current catalog.
A returned Session description also serves subsequent picker reads. The
workbench retains up to 128 recently inserted descriptions in memory and
discards them when the catalog is replaced.
After a confirmed change, the composer displays the selection and profile
returned by the picker read. If that read is interrupted, the confirmed
choice remains visible.

## Conversation Reading Width, Session Panel, Process Folding & Rich Composer

Imported messages identify their source. A missing answer leaves the question
alone. The reader explains an omitted reply without offering rating or
execution controls. Archive text cannot supply an action card.

Only a populated Chat uses the saved reading width. The Session panel
uses the width currently displayed when deciding whether to dock.
A preference change in another tab takes effect when Chat is active.
Active Chat conversations mount dual-side reading-width drag handles
(`[data-action="resize-reading-width"]`, `data-side="left" | "right"`) inside
the conversation stage margins (`CONTENT_MIN = 640`, `CONTENT_EDGE_BUDGET = 176`,
`maxWidth = clamp(680, columnWidth - 176, 4096)`, default adaptive
`clamp(680px, 64%, 880px)`). Handles are excluded on blank Hero views, in
Trajectory mode, and in embedded conversation mounts. The scroll port's
size observer supplies the first and subsequent widths
for the reading controls, Session panel and Turn outline. Mounting the
workbench does not force a layout to sample an incomplete column. Until a
visible width is known the panel has no docking space. Transcript
updates reuse the measured width. Resizing within a docking or outline
visibility range leaves the existing controls and keyboard focus in place.
The 24px strips retain a quiet 2px glow with a 16px solid core and 28px
fades on hover or capture. The glow follows the captured pointer once per
frame. Release or cancellation recenters it. Hover alone keeps it still.
Keyboard focus has a distinct accent.
Dragging uses `2x` symmetric scaling while
centered and `1x` scaling while the panel holds the end edge in place.
Each frame applies the new displacement at the current scale. Release
includes the final pointer position. Returning to the origin or cancelling
preserves the saved preference. Wide Markdown tables
(`>= 4` columns) stack their concrete `<table>` element above the handles
(`z-index: 1`) while empty margins stay draggable; vertical wheel events over
handles scroll the transcript while `Ctrl+wheel` passes through untouched to
browser zoom. Each handle exposes `role="separator"`, `aria-orientation="vertical"`,
`tabindex="0"`, `aria-valuemin`, `aria-valuemax`, and `aria-valuenow`, supporting
`ArrowLeft`/`ArrowRight` (`±16px`, `Shift` `±64px`), `Home`/`End`, reset on
`DoubleClick`/`Backspace`/`Delete`, `Escape` drag cancellation with zero storage
writes, click-without-movement zero storage writes, dynamic narrow-viewport
clamping that restores the saved wider preference on widen, and reopen
persistence via `rsi.conversation.readingWidth`.

Performance & usage defaults to Detailed. The `conversation.composer.dock`
places related readings below the composer. Built-in `activity`, `usage`
and `context` have orders 0, 1 and 2. Each yields to a contribution with
the same ID and order. Other contributions keep their own positions.
Detailed activity shows turns and model attempts, including retries.
Show the session token control only when at least one input or output
token was billed. It shows the total in tok and adds the cache hit rate
only when reported. Session and Turn totals abbreviate thousands and
millions as K and M. Round the token count to the nearest tenth of that
unit below 100 units, otherwise to a whole unit. Round ties up and omit
trailing decimal zeros. Breakdowns show the exact grouped integers.
Zero cache reads and an absent reading remain distinct.
The session breakdown omits an unused cache-write bucket. Individual turns
retain all explicitly reported counts, including zero.
Compact mode keeps the speed and cache rate when available. The same gauge
and token icons identify these static readings. They have no button styling
or focus stop. Use tok/s for output speed in both locales, consistent with
the tok total. Let compact readings wrap between words instead of cutting
off the unit or percentage on narrow screens. Updating other metrics
retains the icons and unchanged text. Use the hint color for resting
readings with at least 4.5 to 1 contrast. A long replacement for Activity
must still leave room for Usage and Context.
Each detailed control has a full accessible label. On narrow layouts the activity
button prioritizes turns and speed, keeping the model attempt count in
the breakdown. Size the gaps and padding by the reading row's available
width, so a split pane and phone can show the same readings. Give speed
first use of spare space before the cache hit rate. Let controls wrap
onto additional lines if necessary to keep
primary readings and touch targets intact, including in narrow side
chats or with enlarged text.
On phones with visible usage controls, keep the text editor,
the action strip and the readings in three separate touch rows. Each needs
44 CSS pixels at the default text size. Keep the padding inside these rows,
leaving room below them for the device safe area. Give attachments and
additional content their own space.
An empty conversation has no statistics row. Its optional workspace
cards share the centered width of the composer. Transcript cards follow
the messages in the same scroll area. They leave the input and statistics
controls reachable even in short windows. Chat and Trajectory reserve one compact
row before readings arrive, keeping the docked composer in place. Readings
follow the secondary text size minus 1px, with a 10px minimum. At the
default size a 20px text line sits in a 24px desktop control or a 44px
touch control.
For a fine pointer the docked editor leaves 12px between its 36px minimum
line box and the action strip. The centered empty editor starts at 52px.
The row centers in the transcript's reading column, accounting for the
scrollbar gutter, and keeps the context percentage visible. In narrow touch Chat the
editor and composer actions use adjacent rows of non-overlapping `44px`
targets above the compact readings strip. The rounded surface stops before the readings.
Trajectory floats the full-width composer seat gradient mask (`36px` fade into `--rsi-bg`)
over the ledger's bottom clearance so ledger rows scroll cleanly beneath the docked composer.
Tapping unused space between action groups or the padding of the composer
focuses the prompt without opening an adjacent control. Attachment and
Send show a smaller circle inside their full hit areas. The bottom edge
of the transcript fades as content scrolls toward the composer. End padding
and focus clearance leave the final item fully visible. Empty draft sessions
retain the larger centered layout.
Active terminal tabs and usage breakdowns use the opaque theme surface
so background content cannot obscure their text. In Detailed, a gauge
identifies activity and the same token icon identifies usage for Sessions
and Turns. Keep the icons with their primary readings when space is tight.
Show the secondary speed or cache ratio alongside them only when it fits in
full.
The full reading remains in the button name. Detailed opens one breakdown
at a time with exact available readings. Activating the same reading again
closes its breakdown. Choosing another reading switches directly to its
breakdown and moves focus to Close. Keep the breakdown inside the window
with 12 CSS pixels of clearance from the edges and the application menu,
including during a resize. Dock readings open above their control when
there is room. Turn breakdowns use the available window and fit their
contents. Show all readings on opening when they fit, including before the
first resize. Keep the breakdown in the window as its message scrolls.
If the virtual list unmounts that message or replaces its usage action, close its breakdown,
clear the readings and remove the active state from the action row. If focus was in the breakdown, move it to the
transcript without changing the scroll position.
In short windows only the readings scroll, keeping Close reachable.
An arriving Turn updates the Session readings and any open Session breakdown
in place. Keep text selected in unchanged readings, even when an optional
reading appears or goes away. A token-only update leaves the context breakdown intact.
A change to its composition updates the context bar and estimates even
when the total is unchanged. Keep the selected text of unchanged estimates
and counts. Without a composition, show the total and its plain bar.
The focused control stays mounted. An open completed Turn keeps
its own values. Escape returns focus to the opener. Leaving Chat, switching
Sessions, clicking outside or removing the opener dismisses the breakdown
and releases its contents. Switching between Chat and Trajectory retains
the Session readings and closes an open breakdown. The context meter
provides its own breakdown in either view, independent of the Session panel.
Losing a reading removes its control. Detached controls cannot reopen it.
A completed Turn can open its own token breakdown when the loaded history
includes the Turn's start and all attempts have exact usage. The usage icon
includes the Turn number and token total in its accessible name and tooltip.
Usage and
comparison controls use the Session’s one-based number from the Turn
outline, including earlier pages. Manual compaction consumes no number.
The main conversation labels the total as Usage beside the icon on
wide rows. Side conversations show the icon and count, keeping the
full Turn description in the button name. Below 180 px of side pane
width, show the icon alone and keep its entire hit area in the pane.
Completion
labels, message actions, readings and times grow with the content font.
Touch actions keep at least 44 pixels per target. A narrow row keeps the
full accessible name when only the icon fits. Changing to Compact leaves only
available output speed and cache-hit percentage as plain text. The selection
does not change accounting, reread history, or persist measurements.

Output speed divides reported decode tokens by recorded decode time. Cache
hit uses cache-read tokens as a fraction of inclusive input. Show speeds as
whole tokens per second from 10 up and at most one decimal below 10. Round
the Session cache percentage to a whole number and the Turn breakdown to
tenths, without trailing zeros. If rounding would make a partial hit look
complete, retain the minimum extra digits that distinguish it from 100%.
Neither ratio appears with a zero denominator. Missing or partial usage never
appears as zero or as an exact total. The context meter is independent of this
setting.

Active Chat sessions expose a topbar `SessionPanel` toggle
(`[data-action="toggle-session-panel"]`). A [Chat aside](renderers.md)
can supply the panel body. The built-in details action and its meter give
way to that body while it is visible. Opening the overlay by keyboard
moves focus to the panel so Tab reaches its controls first. Escape from
the panel closes the overlay and returns focus to the toggle. Moving
focus into the transcript dismisses an overlay that could cover it.
Opening side chat from Subagents or a task owner also dismisses the
overlay. A docked panel stays open while there is room.
On touch screens provide at least 44 by 44 pixels for every panel button,
including actions supplied by extensions. Keep the Environment heading visible
above the workspace and folder in a touch overlay. The two lines share
one details button beside Edit workspace. Align the workspace and main
folder text with the task labels below. On touch screens keep both lines
inside one control as tall as the adjacent Edit workspace button. Align
the edit icon with the workspace name. Environment rows use the same
28 px minimum as other folder rows. The heading and folder lines grow
with the font, including a browser minimum text size. The heading and
activity buttons provide their own vertical spacing on touch screens. Keep the divider below
the Environment rows and omit extra space above and below the panel. The Session island groups the
panel toggle with the Jobs shortcut while
work runs. Its border glows for running activity and respects reduced motion.
In closed Chat it summarizes ongoing work with the source icon and count.
Wider headers also name the source when only one kind of work is active.
An open panel or Trajectory keeps the list glyph. Completed work contributes
no count. A running or waiting transition updates indicators without
rebuilding an unchanged Environment section. The Jobs action opens Tasks directly.

Build the Environment controls when the built-in panel first opens.
Reuse them when reopening it in the same Session. Retiring the Session
releases its folder labels and actions. A Chat aside can own the panel
without constructing the built-in Environment.

The built-in panel initially shows the collapsible Environment section with the
registered workspace name and the same Edit workspace action used by navigation,
a compact working folder row (`name · parent`), additional folders as connected
child rows, any SSH target, current activity,
shared tasks and background jobs. Use the available line for the folder
name. Show the separator and nearest end of the parent path together only
when there is room to read them. Always leave room for an SSH target.
Environment stays first. Every section has a button in its heading that
collapses and expands the section, keeping its title and count visible.
Subagents, Shared tasks and Jobs use the same heading treatment as Environment.
Collapsed groups do not count toward the ten-row limit. Collapsing a group
closes its open details and releases outstanding description reads or job
output streams. Reopening Jobs in the Tasks tab keeps that list visible.
When at least two other sections have content, use their separate handles
to drag them, press Up or Down on a
focused handle, or open the handle's move menu.
A line marks the insertion point. Escape cancels the gesture. The
[section order](persistence.md) applies to every Session. Extensions can
add rows beneath the same Environment heading and sections with their own
heading actions. Empty contributions leave no visible heading or spacing.
A focused contribution that is removed returns focus to the panel toggle.
A search result alone cannot open the panel. Wait for the Session's
workspace coordinates or its attached history. If the working folder
or location is unavailable then, Details takes the place of the folder
row and omits the unknown path. Both open compact Session
details with the execution target when known, current permission
preset, context usage, Tools & MCP and a segmented Work details switcher.
Show each complete, selectable folder path there with its own Copy path action.
A directory refresh with unchanged paths preserves keyboard focus. When a
change replaces a focused path, return focus to the details button.
Offer Reveal in file manager only for local folders when the Host offers a
file manager. Use the existing directory launcher and do not change the preferred
application. The
context meter beneath the composer opens a floating breakdown anchored
to its button. Opening the meter leaves the Session panel and its subscriptions
alone. Escape restores focus to the meter. Outside clicks, loss of the
reading and Session changes dismiss it. Its state is local to the view.

The composer meter uses the last finished request's observed input and
context window. Both counts must be available. Use whole percentages, with
`<1%` and `>99%` when rounding would imply an empty or full window.
Show exact localized counts in the details and tooltip. The bar in the
details and the ring in the composer show the same fraction. The floating
meter splits this fraction among the system prompt, tools and messages
using the [recorded byte weights](../../../crates/rsi/conversation/README.md).
Label these token estimates separately from the provider total. When those
weights are absent, display a single occupancy bar and the observed counts.
Session input,
output, cached input and reasoning totals have their own heading and remain
available when the window is unknown. They do not describe parts of the
current context.

The meter refreshes when the selected session reports a completed turn,
including one delivered in its initial history page. Changes to token totals
alone update the open details while keeping the context reading in place.
Use one [bounded metrics read](../../../crates/rsi/session/README.md) by
default. For a published conversation whose control version is already
known, the [initial read](runtime.md) also supplies the model selector. If it returns a partial scan, withhold totals. Only expanded Session
details request the next part, one read at a time while the scan advances.
Closing details lets the current read finish and stops further requests.
Reopening can resume an incomplete scan. A new completed turn supersedes the
read and switching Sessions cancels it. A complete reading needs no further
request on expansion or resize.

A visible panel reads the [Agent subtree](../../../crates/rsi/session-api/README.md)
once the Session history is available. The root's open-turn flag and descendant
activity come from the same snapshot. This read omits the Session Header,
mailbox and activation details. The completed
turn in its first page belongs to this initial read. Closing the panel
cancels the activity read. Only expanding details requests MCP status.
Activity and MCP status reads are independent of the meter. Later completed
turns refresh each visible section independently. Closing details cancels
its status read.
Streaming text and width changes within
the same layout preserve mounted panel controls, scroll and keyboard focus.
Cached input uses the model's reported cache-read count. A ready MCP server
contributes its selected tools. The MCP summary appears once configuration status is available, including
an explicit empty state for zero configured servers. The activity summary counts the current open turn and descendants with open
turns, active activations, waking messages or unfinished programs. The Subagents
section also lists inactive children, grouped under their immediate parent.
The closed toggle shows running descendants even before the first roster
read. A loaded roster can include additional waiting descendants. The
summary never adds a running child twice.
Opening a branch uses its direct children from the same subtree read.
Nested lists keep the first two branch guides and reduce deeper indentation.
The task name wraps, with a secondary status and an independent side-pane
action. The focus ring leaves the task name clear. On touch screens a
direct child without descendants shares a row with its built-in side-pane
action and Details. Expanded content uses the full row. Replacement
actions, branches and nested tasks keep a separate disclosure line so
short labels stay readable through all eight supported levels.
Up to ten siblings appear together. Longer lists initially show up to four
running or waiting rows, then branches with children if there is room.
Each list has its own Show all control before the rows. Its chevron
points down when collapsed and up when expanded. Expanding reveals
every sibling, preserving the order within each group. It never fetches
another subtree or changes a different list's expansion. Folding releases
the omitted rows and their plugin controls. A roster refresh leaves unchanged
labels in place. A moving row keeps its focused control in view. Removing a
focused row moves focus to the fold control or the first remaining row. That
first row also receives focus if the focused fold control disappears. If the
whole section disappears, focus returns to the Session panel toggle.
An active descendant still
counts toward the badge when its branch is closed.
A queued waking message alone shows Waiting. The row's task name opens its
conversation. A separate end button opens it in the right pane without
changing the parent. An entry in `conversation.session.panel.activity.item.actions`
keyed by `subagents` replaces this button for the activity. Opening either
destination dismisses an overlay and leaves a docked panel in place when
space permits. Only an open disclosure creates the Session identity,
item details and expanded content. Keep these parts together before
the child list so that details stay with their owner. Collapsing a branch
releases its descendant rows. Closing the panel or switching Sessions releases
all item outlets. Docking uses the usable scrollport width, excluding any
space taken by its scrollbar and edge. With at least `348px` of end gutter
and `32px` of start clearance the panel follows the [docking preference](persistence.md).
The docked panel sits `8px` from the scrollport edge. Keep `40px` clear
beside the transcript for the width handle. The panel uses the remaining
space between `300px` and `360px`.
The narrower presentation opens a `280px` overlay on request. Both presentations
use the header toggle to show and hide the panel. Its expanded state identifies
the open panel. The workspace and working folder together open Session
details. The adjacent gear opens the workspace editor. The two targets and
the shared-task rows never overlap, including on touch screens. A Session
without a matching registration omits the workspace name and edit action.
The working folder identifies the attached Session's execution target and
uses the current working directory from navigation when available, falling
back to the original directory. The folder and workspace labels use the
last nonempty path segment with either separator. A local folder directly
under a filesystem or drive root keeps the root separator in the parent
label. The root itself stays intact. A clipped parent keeps the end nearest
the folder visible. The folder name has priority over its parent. Additional
folders also show their parent so siblings with the same name can be told
apart. The working folder's tooltip and accessible name retain the full path.
An SSH working folder shows its target alongside the name. Opening Session
details replaces the compact child rows with selectable paths for the
working folder and all additional folders. Long paths wrap within the panel.
It waits for the execution target before
offering the folder, including for search results outside recent conversations
or registered workspaces. Each panel reserves its scrollbar gutter and scrolls within the
transcript area, keeping the composer and Send accessible below it.

Only an open overlay observes outside presses. The toggle, context meter,
panel, open menus and dialogs keep their own gestures. The workbench routes
Escape to the overlay after composition, focused controls, dialogs and drawers.
Dismissing the overlay preserves focus in the editor. When the panel hides
with focus inside, focus returns to the available toggle. Dismissing an overlay
leaves the dock preference intact.

### Inspector documents

Opening a fresh inspector shows a single quiet Start tab. Its Workspace files,
New terminal, and optional Browser cards describe the workspace they act on,
and More tools opens Diff Review, Tasks, Web Browser toggle, and plugins.
Picking a destination opens its tab and closes unpinned Start, and the `+` button in the tab strip opens a new Start
tab whenever none is present. A Session with no open tabs starts on this page.

The right pane keeps each Session's selected tab and open documents while
switching Sessions in this window. A file or plan gets
one tab per source. Opening the same source selects its existing tab.
Close by button, middle click or context menu. Keep the selected tab visible
and restore focus to its neighbor on close. Hidden tabs draw no focus. A delayed file read must preserve the focus chosen after
it began, including the Close control when reopening the inspector. Browser
addresses remain an explicit window preference.

### Conversation evidence

Chat renders GitHub Flavored Markdown, including nested lists, read-only
task boxes, quotes, tables, strikethrough and autolinks. Double asterisks
can open or close strong emphasis between CJK text and punctuation.
Single asterisks and underscores keep their ordinary GFM rules.
Use double tildes for strikethrough. A single tilde stays
literal, including in ranges like `10~20` and `30~40`, while streaming
and after settlement. Literal HTML remains inert. Preserve focused links and
code controls as replies grow. Highlight unified diffs while keeping the
source intact for copying. Complete inline and display math in settled
replies can replace their TeX source with accessible MathML. Keep the
source on failure. A local file mention opens its workspace preview,
including a requested line when available.

Identify context, system, retry, token limit and compaction records where
they occur. Disclosing an inspectable record expands it in place and keeps
focus on its control. An inherited record never reads from the new Session.
Display
recorded Program calls under their own parent in execution order. Show
the first 20 children when a group exceeds 24 and double that window
on demand.
Expanded results use line numbers for file reads, insertions and deletions
for patches, and terminal colors and exit status for commands. ANSI output
cannot execute control sequences. A running terminal can open the session
terminal from its recorded identifier.

Close the turn with its recorded file changes, linked deliverables and
plan when present. Keep a current checklist near the draft, with the
active task visible while folded and progress by status when expanded.
Keep counts readable in compact panes, wrapping when necessary. The
summary has a 44-pixel touch target. The list scrolls separately. The
checklist uses the menu surface, including its opaque fallback for increased
contrast, reduced transparency or missing filter support.
Keep the native plan control in the composer action row. The owner’s
exit action shows a close glyph on hover or keyboard focus, with `/plan off`
in the tooltip. A reopened plan retains that control. Use the reading
column for the checklist and turn receipts. Show task changes in the corresponding
tool result. Plan mode explains the next step, previews the proposed
Markdown in the document panel, and keeps the review decision at the
prompt. Session changes retire those views. Derive all these views from
the loaded session. Opening a file or an individual detail may load its
content. Rendering a summary never replays a tool or scans the workspace.

General and the Session panel offer the same four Work details modes.
The [Profile](../../../crates/rsi/client-preferences/README.md) supplies the
initial view and shares explicit choices across devices. **Compact** and
**Standard** group running steps. Standard previews the first nonempty line
of reasoning. Compact keeps it available inside the disclosure. Each completed
turn can fold the work behind its outcome. Inside the turn a separate
disclosure groups each contiguous run of reasoning, context and tool calls.
An assistant response ends the run, leaving its text outside that disclosure.
An intervening human message stays in chronological order and prevents the
outer fold. While a turn runs, Compact and Standard show the step disclosures
directly. Detailed shows running steps inline and groups them in history.
**Verbose** shows steps and ordered Program subcalls inline without group
controls. Switching modes reuses the assembled turns and preserves manual
disclosures. A failed group starts open. Only mounted rows format their
localized labels, including Source and result. Changing language keeps
the same folded list.

On completion folds eligible historical work immediately. With On next
message the latest human exchange keeps its running layout until the next
human message, including any intervening automated turns. All replies keeps
each assistant reply visible. Final answer only folds intermediate replies
with the completed work. A group appears only when it can disclose content.

A settled Turn shows its outcome above the reply. In Chat and side chat,
a Turn with only a user message or a waking trigger shows the outcome
under that message. Keep it visible when the trigger is collapsed or
expanded. Delivery of a scheduled task and execution of its Turn can have
different outcomes. The existing disclosure
shows the result when steps can be expanded. This underlined row spans
the available width, retains its focus on expansion and gives touch users
a target at least 44px high. Its trailing chevron reflects the disclosure
state. When the outcome is known, the visible row names that outcome and
the accessible name and tooltip include the step count. A reply without
hidden work uses a plain status line. Chat uses the recorded interval from acceptance
through normal completion, in whole elapsed seconds with a minimum of one
second. Missing or reversed timestamps leave a completion label without an
elapsed time. A stop, interruption, failure, blocked request or output limit
takes precedence over duration. Failed and partially failed Turns show a localized cause and an action.
For a rejected credential or HTTP 401, direct the user to check the API
key and base URL in Settings → Models. Missing and invalid keys point to
the same page. Unknown causes get generic retry guidance. Do not render a
code chip.
Show collapsed Details only for nonempty owner diagnostics supplied by
the Host. Balance short failure messages across lines. Details keeps a
visible keyboard focus ring and a 44 px touch target. Display diagnostics
as plain text in the code font. Preserve line breaks and wrap long values
within the banner. Retry rows use only the cause. Successful retries leave the
final outcome unchanged. The reading uses the existing Turn
evidence and requires no additional metrics request.

When the loaded window begins inside an exchange with no visible human
message, its work stays in the running layout under On next message.
A user message inside an already running Turn retains its position and the
surrounding steps stay visible.
When an active Chat
conversation has at least two turns and stage width exceeds 900px, the
turn outline uses the left margin of the transcript. It needs 80px to keep its
buttons clear of the reading width handle. It never covers the composer or
message actions. A narrower margin hides the controls and their preview
without discarding the loaded turn count.

The rail includes earlier Host turns as well as the loaded transcript.
Each accepted turn keeps its own mark and process disclosure, including
successive child completions. A standalone compact command stays inline
without consuming a turn number.
The page carries the earlier count. A mark outside the loaded window reads
its preview only when requested by pointer, keyboard or selection. Loaded
messages supply their own previews. Responses appear only after settlement.
Selecting an earlier turn pages backward to its exact starting Fact and
anchors the transcript there. Session changes retire outstanding requests.
The outline keeps a virtualized 10px pitch and tracks the active turn with
`aria-current`. When all marks fit in one render window, updating the marks
needs no scroll measurement. Read the viewport before changing the active
mark's style. Keyboard navigation still reveals the active mark in a short
viewport. While following the end, the latest loaded turn stays active.
Appending to that reply needs no new outline measurement. While the reader
scrolls through earlier content, the outline checks which turn sits 24px
below the top of the transcript at most once per frame. On first display
and after the outline returns, its initial window and tab stop follow that
active turn. A hidden outline does not need to measure its scroll offset or
mount offscreen marks in preparation.
Hover or keyboard focus builds a one-line prompt and up to three
lines of the reply for that turn. The prompt stops before the first
credential. Neither preview is part of the stored turn. The arrow keys, Home and End move within a single tab stop. Escape dismisses the
preview without moving focus. Enter or a click jumps
to the turn's actual row, even when messages above it have different heights.

View options in the directory header offers the other grouping and Refresh
at every directory size. Workspace groups show five saved Sessions at a time,
keeping the active blank, selected, and pinned Sessions visible when expanded
while hiding non-current blanks. The flat list
virtualizes more than 48 Sessions with a 34 CSS pixel row pitch, or 44 pixels
on coarse pointers. It hides non-current blanks and preserves the order of the
current blank, pinned, then ordinary Sessions (newest activity first, Session ID
ascending for ties) and loads up to 256 more rows per request as the user scrolls.

Offer Session commands, the installed `/permission` picker and `/compact`
only to a confirmed Host owner with an active Session. A paired device
can still use available local actions such as `/file`, `/model`, `/clear` and
Session feedback. Refresh an open slash menu when ownership changes. Keep
an already selected command and its input on access loss, with Send
disabled until the owner returns or the command is removed.
Picking a typed command removes its trigger.
Session commands that need text are available only at the start of a draft
without a selected command. They appear as a removable leading label.
The [selection action](renderers.md) anchors to the first visible line
and stays inside the visible transcript, clear of the scrollbar and sticky
composer. Scrolling dismisses the action. It has a 44 px touch target.
Text is read when requested. Clearing or replacing the selection
expires the action, including when formatted content replaces selected
source text. Browser selection and copying remain independent.
Selected transcript quotes stay in the [current draft](runtime.md) as
individually removable inline chips. The selection action keeps Markdown
formatting for the selected content, excluding action controls. Selecting
part of a link label includes the full label and its authored destination.
A linked code span, including a file mention, keeps its full source in
backticks. Touching the edge of a link selects none of it. Ordinary
inline code and fenced code keep just the selected text. File mentions
never substitute a resolved absolute path for the visible code.

A phrase within a heading, a list item or a blockquote keeps its inline
formatting. Include the marker when quoting the entire block. Selected
list items retain their starting ordinal, nesting, task state and the blank
line between items with paragraph spacing. A fence
uses its actual info string, including an empty one. Quoting a short
excerpt from a long message reads the selected blocks without walking
unchosen siblings or copying the transcript. A selection spanning replies
includes only visible message bodies between its endpoints. Hidden rows,
controls and the gaps between replies contribute no text or blank lines.
Use the first and last visible text to decide whether a phrase covers
the whole block, ignoring surrounding whitespace and controls.

Text selected inside one table cell stays inline. For a range across
cells, retain the selected columns, their header and alignment, escape
literal pipes and leave unselected body cells blank. Use only the selected
part of a header when the range includes header text.

A draft chip displays a short single-line excerpt. Hover, focus or activate
the excerpt to inspect the exact quote in a scrollable popover. The
pointer can enter it. Tab moves focus into the preview for keyboard
scrolling. Escape dismisses it. Closed previews keep the full text in the draft. Each
occurrence has its own removal control described by the excerpt, including
repeated quotes. Both actions have 44 px touch targets. Only sending turns
them into Markdown blockquotes.
The message limit applies to the combined input, with no separate chip count
limit. One blank line separates quotes and precedes any body text. At this
boundary typed line breaks survive, as does whitespace at the end of the body.
The composer includes a compact two-level **`ModelSelection`** menu inside
`.rsi-model-menu`,
the [permission chooser](#permission-mode-confirmations), and an accessible native
`<dialog closedby="any">` **`ImageLightbox`** (`showModal()`,
`overscroll-behavior: contain`, dismissal on backdrop press, and
`25%–400%` zoom controls) wired to composer image thumbnails, sent message
images, and standalone Markdown images. Sent image thumbnails follow [attached
files](persistence.md) in order, even when two names match or the same bytes
appear twice. When a local preview expires, retain the filename and remove
its Open action from Chat, Trajectory and Side Chat. Other images remain
available in their original order. When the focused gallery is removed,
move focus to Copy message. Text alone never opens a local preview.
If the browser cannot load an attachment as an image, release that
preview and display an ordinary file card for each copy, including
those that come into view later. Keep each upload, its progress and
its receipt. The file can still be sent with its original bytes.
In both chats, message thumbnails wrap in a separate row above the
bubble with a gap between controls. Each thumbnail has at least a 44 by
44 pixel target, including tiny images. Long filenames in the composer
use an ellipsis.

Closing the lightbox returns focus to the opener. If the viewer reopens
before the close event arrives, keep the new image visible and focus on
its Close button. If the attachment thumbnail disappears while the
viewer is open, return focus to Remove
on the same draft card or Copy message on the same sent row.
At 100% the lightbox fits the image between its controls and caption.
The toolbar stays in place across zoom steps. Zoom keeps the center or
the point under the wheel in place where scrolling allows. Dragging the
image or scrolling by touch or keyboard reaches every edge. Resetting
or closing the viewer ends a drag. Touch controls provide at least 44 by
44 pixels. The Reset button names the current percentage. A long caption
scrolls within the viewer. Browser zoom gestures and horizontal scrolling
remain available.

Markdown images load lazily with asynchronous decoding. Both inline images
and the viewer suppress the request referrer. A failed image becomes a
localized explanation with its alt text, omitting the destination. A linked
image keeps its link. A standalone failure offers no preview. A failure in
the open viewer keeps the explanation and Close, without zoom controls.

When a model is currently selected and routable, opening `.rsi-model-menu` shows
a compact root menu with rows for Model, Effort (when the selected model advertises
reasoning efforts), Agent teamwork (when projected), and any session-scoped
`conversation.input.model.options` entries. Up and Down wrap through available
rows, including buttons that open a contributed pane. Skip hidden and inert
options and leave composition keys to the input method. When no model is selected or the
saved route is unavailable, the menu opens directly to the model list.
The model list groups routes under their provider (deployment) in catalog order,
with one heading per group and model display names (falling back to the model ID
when unset) marked by a trailing check when selected (without capability badge
pills or a separate scope selector). The composer trigger, root Model row,
default conversation model selector, and child composer show the same resolved
display name. The search field appears only when the catalog contains more than
four models; filtering matches display name, model ID, and deployment, and arrow
navigation traverses the visible groups in order. Choosing a
model or reasoning effort closes the menu and returns focus to the trigger
without a focus ring (choosing the already-selected route or effort closes
without issuing a mutation). Escape or Shift+Tab returns from a drilled pane to
its invoking root cell and otherwise closes the menu. As with extension panes,
closing the popover releases the detail controls and list rows. Search uses
cached metadata and leaves the network idle.


The composer lists commands declaring composer input. Keep the Goal controls
unmounted until the Session projects a Goal or the user opens its editor.
Closing the editor discards its draft. With no Goal left to show, the dock
releases the controls. The structured Goal command opens an objective editor
in the input dock when the catalog exposes it. Creating a Goal authorizes
automatic rounds at the Host's configured limit unless the user supplies
a positive maximum. The editor also lets the
user raise an exhausted limit without losing charged rounds. A blocked Goal
shows its reason. The controls use the displayed phase and live activation.
The dock aligns its left and right edges with the composer in both empty
and active conversations. The Goal editor and the queue share that width.
A single-line Goal bar shows the phase, literal objective and labelled edit,
clear and pause or resume controls. The command bubble uses a leading
`/goal` chip where space permits. Include the full chip and its padding in
the line box while ellipsizing the objective. The smallest dock widths
prioritize the objective over the chip. Keep further mentions as plain text.
The editor exposes the full objective and round limit. A completed Goal
leaves the bar.
The bar creates no transcript entry. The collapsed Todo panel shows the
active task and nonzero status counts, yielding space to the task in narrow
columns. Expanding it shows progress counts and each task with a labelled
state dot.
When the keyboard reduces the available height, the conversation scrolls
between the transcript, input dock and prompt. The transcript keeps room
for a touch target between its vertical insets. Its contents and session
panel cannot cover a queue action below it. The dock controls its own
placement independently of changes to message contents. Either Goal field
accepts Enter to submit a valid edit and Escape to cancel, except during
text composition. Shift+Enter inserts a line break in the objective.

A selected Session command displays its catalog name and invokes its registered
ID at the catalog revision. Commands accepting files receive the staged file
references in order. A failed submission preserves the command and its input.
A successful receipt clears only the submitted attachments and untouched text.

## Host release changes

When the connected Host requires a different Web release, the open
document stays on its displayed release. A modal identifies the page
and the Host offer by their abbreviated revisions when available.
It explains the effect of reloading on unsent drafts. Later receives
initial focus, and Escape keeps the page. Dismissing a release suppresses
repeat prompts for it in this document only. Reload is always explicit.

## Desktop update channel

General settings shows the Desktop version from the
[native greeting](../../../crates/rsi/desktop-bridge/README.md).
For a managed package the local owner can choose a configured or
explicitly saved signed repository as its update channel. Check for
updates reads that index only on request. A different digest is an
available replacement regardless of version labels. Review shows the
repository, key, current and proposed digests and dependencies before
the owner can authorize installation. The package market owns admission,
publication and recovery. Web keeps the pending choice in the open
document only. The Host retains the selected package and trust receipts.

A wide sidebar shows update status beside Settings. A connection notice
takes priority. Opening the update status focuses the update group when
Settings opens. The group announces the version and current status even
when the channel and install controls are hidden.
A completed change asks the user to reopen Desktop when ready. The
running process and unsent drafts remain untouched. Direct builds provide
manual installation guidance. Browsers have no Desktop update controls.

## Import from DeepSeek chat

The owner opens Import DeepSeek chats from Data management in General
settings. A modal dialog accepts a version 3 ZIP by file picker or drop
and offers a registered Workspace with its location. Cancel or Escape
discards the pending selection and returns focus to the launcher. During
import, Stop or Escape waits for an admitted save before showing the result.
The [import](runtime.md#deepseek-chat-archives)
identifies the destination, active-branch scope, attachment limitations and
duplicate behavior before submission. Show the current import limit before
enabling submission. A failed limit read offers a retry with the selection
intact. Expose progress, skipped conversations
and completion or failure to assistive technology. Support stopping between
Sessions. Already saved Sessions remain available. Keep archive details out
of errors and let the owner replace a selection or try again.

## Browser presence

Remote connection distinguishes active browser connections from registered
devices with no connected browser. This device shows the local time when
the workbench established its [current Host connection](runtime.md).
Use a static presence label when the connection time is unavailable.
Reconnect refreshes the open section from the owner observation once.
Keep browser, device, preset and warning icons legible on the same
16px grid. Use the medium warning weight beside a reachability notice.
Display available browser, platform and connection details beside the
user-assigned name. Keep the identifier suffix
for disambiguation. Changes to connection details preserve focus, confirmation
and the pairing dialog while an owner is making a decision. A browser
description is a device hint and cannot grant access.

## Conversation and file controls

Long archive confirmations scroll the list within 80% of the viewport, up to
720px. The outcome and actions remain visible. After three lines the composer
offers expansion. Enter inserts a newline while expanded. Collapse restores
the normal send shortcut. Replacing a selection during composition treats
each selected attachment as a unit. User messages fit their widest line with
a 19px corner radius.

The code preview offers Edit for complete writable local UTF-8 files. Save
replaces Copy while editing. The tab marks unsaved text with a six-pixel dot
and an accessible label. Disk changes require an explicit overwrite choice.
An unsaved file keeps its text on permission loss and prompts before closing.

Delete is a destructive action on eligible roots. Confirm any unsaved local edits first. Cancel preserves the open conversation. Remote retirement leaves any unsaved text available to copy in read-only mode.
