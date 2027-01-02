# Document persistence

The [Profile](../../../crates/rsi/client-preferences/README.md) owns language,
appearance and transcript display. Display controls preview the edit immediately,
then save one field through the same registration and revision as other Profile
edits. A failed edit restores the last accepted field. A new registration discards
outstanding previews. Session readings and Turn totals stay in memory.
The document keeps custom shortcuts in one origin-private file. It creates zero
IndexedDB draft journals and retains no API credentials or full exported Session
transcripts in client state. Unsent side replies belong to the target Session
in memory, including a pending submission's retry identity. They survive
parent and sibling switches without sharing the primary draft. A one-message
model choice stays with its side conversation even before typing. It alone
does not trigger an unsent-work warning. Acceptance releases the reply and
its model override, including when the pane has closed.

The Host also owns `rsi.agent.skip_confirmations`. A confirmed dismissal
appends the preset ID once. Forget the in-memory copy on reconnect. Never
cache a batch fallback or an approval in browser storage.

The Host owns `rsi.client.chat_enabled` and `rsi.agent-presets.legacy_enabled`.
Only a missing Chat preference can be enabled on first use. The window writes
`localStorage["rsi.composer.preset.dismissed"] = "1"` after a user
permanently dismisses the queued mode hint. Read that preference once,
when the hint first qualifies for display. Dismissing it in another
window hides it here too, without a second write. Typing suppresses
the hint only for the current draft in memory.

The browser tab stores only edited answers to still-open ordinary questions
in `sessionStorage["rsi.questions.v1/<session>"]` to survive reload. A draft
must match the Host epoch, device, Session, Turn, request and prompt count.
Drafts keep entered text and multiple-choice option positions, never the
suggestion list or prompt. Keep typing in the field. Save changes once
when selecting an option, changing pages, submitting, leaving the card
or leaving the document. Paging without an answer leaves empty storage
untouched. Read and replace only that Session’s edited answers.
Reconcile drafts on the first interaction snapshot of each subscription
and when a previously live request could have been withdrawn or replaced.
A change to approvals or deadlines alone needs no draft read.
Keep unfinished edits when a pane closes or reconnects. An
authoritative withdrawal must discard them, including edits in a focused
field. A blank answer set or successful submission also removes the entry.
Signing out clears these keys. Closing the tab ends rescue. Closed reviews never
enter storage.

The origin-private file `rsi-shortcuts.json` stores changed command bindings
for the active `(desktop|web):(macos|windows|linux)` profile. An empty string
leaves a command unassigned and accessible from its ordinary control. A saved
chord takes precedence over a newly registered default. Releasing the chord
makes that default available again without a second preference entry. Restoring
the last default removes the file. The workbench never reads or modifies
per-command keys in browser storage. Desktop records simultaneous keys as
two distinct physical codes in ascending order after the modifiers, joined
with `+`. Only a completed, changed binding modifies the file. Partial
input, held keys and the Escape sequence stay in memory. The
[Desktop guest](../../../crates/rsi/desktop-bridge/README.md) receives
only the UI-safe subset of application bindings, scoped to the open view.
Recording suppresses forwarding. The guest writes no copy.
On Linux and Windows Desktop, Ctrl+L selects a Browser address and
Ctrl+R reloads its page. Ctrl+W closes the active Browser or document
tab. These workbench commands follow keyboard focus into a split or
floating page, even with the inspector collapsed. Otherwise they use
the primary tab. Closing a page returns lost keyboard focus to the
selected tab or the inspector opener. Ctrl+W on the primary terminal
requests its normal close. Without an active page or terminal, Ctrl+W
uses the window's close action.

Web defers the first lookup to browser idle with a short deadline, or to
the next frame where idle delivery is unavailable. Desktop starts the same
asynchronous lookup when it connects keyboard input. The first native
accelerator can arrive before the window's first idle callback. A closed workbench or an
earlier update skips the pending probe. A fresh workbench creates no file
or presence flag. Resuming a cached page and receiving a peer notification
refresh immediately. These reads take no Web Lock. A newer read supersedes
an unfinished one, and a local edit takes precedence over a pending read.

An editor takes the origin's shortcut Web Lock, reads the current file,
checks the expected binding and any conflicts, and commits before releasing
the lock. It compares physical keys on this platform, including equivalent
spellings of the primary modifier. A conflicting edit returns the current
owners without writing or broadcasting a change. After a write, other
workbenches on the origin receive a broadcast and reread the file. Restoring all defaults compares the saved overrides with those shown
at confirmation before removing the file. A concurrent change leaves the
newly committed preferences intact.
Keyboard dispatch uses the in-memory bindings. An unreadable,
malformed, or oversized file (over 64 KiB) is preserved when an edit fails.

Composer input lives in memory on the active document and submits directly to
the native Host mailbox (`session/submit/8/mutation`) without per-turn IndexedDB
transactions or frozen browser request copies. Queued and steered prompts are
authoritative on the Host immediately upon acceptance, and binary file
attachments stream directly over `POST /api/v2/media/publish-file`
(`application/octet-stream`) without base64 JSON inflation. The composer accepts
empty files and displays sub-kibibyte sizes in bytes. A long attachment name
keeps the longest complete Unicode prefix of its sanitized leaf that fits
255 UTF-8 bytes, subject to the [portable name rules](../../../crates/rsi-media/protocol/README.md).
After publication the visible filename, tooltip and removal control use the
same portable name as the Host receipt and the submitted message. The receipt
also supplies the exact byte count and content identity. Browser byte progress
is provisional. The draft holds a retryable file only in memory. Receipt
releases the upload source. An unsent
image keeps a handle to its original browser Blob to recreate an evicted
thumbnail on demand. This handle is local to the draft occurrence and released
on submission, removal, disconnection or disposal. A rejected file keeps its
name, size and reason without file contents.
Removing an attachment from a draft removes the selected occurrence. Other
attachments with the same bytes or filename remain available to send.
Image previews use document-local object URLs. A single image can show
immediately. When several cards appear together, each image waits for
its card to enter the visible row or open in the viewer. A visible upload
owns its temporary URL by draft occurrence. Its receipt transfers the
preview to the published content ID or reuses that ID's existing preview.
An unseen image keeps its local file without creating a URL at receipt.
Cancellation and failure release the temporary URL. Pending and published
previews share a limit of 64 URLs. Only a visible card or the viewer can
displace another preview. Opening a draft image renews its URL if needed
from the local file. Sending a message or command prepares any remaining
image previews that fit for display in the conversation.
Before submission, removing the last draft occurrence releases its URL.
Drafts sharing the same content share the preview. A successful message or
command transfers it to the document cache. Reopening the Session in the
same document can reuse the preview until eviction or teardown. A fresh
document gets the durable file reference without a preview URL.
Rendering history in either chat reads an existing preview without claiming
draft ownership, even if a previous message used the same bytes.
A late receipt cannot retain or revoke another upload generation's URL.
Removing a discarded occurrence makes no draft change.
The composer, submitted message, claimed input and conversation page each supply
the ordered file references. Pending and accepted messages display one
filename label per occurrence in content order, including in Side Chat.
Prompt recall uses the original text without those labels. No URL enters
the submission, persistent Session facts or browser storage. Losing the
local preview leaves the attachment label visible without a download.
Disconnect and disposal release local URLs. Switching workspaces releases
URLs outside the selected draft. An upload finishing later still belongs to
its original draft and cannot repopulate the released previews.

Directory picker listings, selection, prefix filter and hidden-entry choice
live only in the open form. New folder changes the selected filesystem.
Registration alone adds a workspace to the Host catalog.

Only explicit submission saves feedback. Session feedback appends one
`feedback/record` to the owning Session with the selected category and
trimmed comment when provided. Unsaved edits and acknowledgements stay
in the open document. See [runtime](runtime.md) for retry behavior.

The Host owns experimental switches and the Subagent model policy.
Approval of [installation paths](../../../crates/rsi-workspace/api/README.md)
lasts for one registration or edit. The client keeps no record of consent.

Sidebar launcher visibility belongs to the open workbench. All launchers
start pinned on reload. Unpinning a stable launcher moves it into More
even if its plugin temporarily withdraws it and returns with the same ID.
A Session’s personal page keeps its choice only while mounted. Changing
launcher visibility never accesses browser storage.

Device layout and Files search choices live in browser-local
`localStorage` (zero Host disk allocation, zero SQLite columns, zero OPFS locks):

- `rsi.open-in-app.choice` records only the application ID after an
  explicit, acknowledged local launch. Reusing the choice leaves it
  untouched. File paths and workspace targets stay out of this preference.
- `rsi.files.search.v1.<workspace-id>` stores only non-default Files search
  choices after an edit. Hidden entries default to off and ignore files
  to on. The custom rule list includes disabled entries. Restore removes
  the key. Queries and results stay in memory.
- `rsi.conversation.readingWidth`: optional integer CSS pixel reading width
  (`640..4096`), written only when the user completes a horizontal drag with
  non-zero movement or commits a keyboard width change; never written on boot,
  default state, `Escape`-cancelled drag, or zero-movement click; removed when
  reset to default. Repeating a selection already in effect leaves storage
  untouched.
- `rsi.sessionPanel.pinned` stores `"0"` when the user hides the docked panel.
  Pinning it again removes the key. Read the preference when a Chat first
  has room to dock. The panel docks by default. In a narrower Chat, the
  toggle opens an overlay for that session only. Dismissal, switching
  sessions or views, and gaining room to dock clear the overlay in memory.
- `rsi.sessionPanel.order` holds the ordered section IDs for this origin
  across Sessions as a JSON array. Native and currently registered sections
  keep their places when empty. New sections follow their predecessor in
  the default order. Only a completed move saves a change. Returning to
  the default removes the preference. Invalid data uses registered order.
- `rsi.workspace.view`: optional JSON object storing non-default sidebar
  workspace view options (`groupBy`: `"workspace"` | `"workspace-tree"` | `"flat"`,
  `orderBy`: `"updated"` | `"manual"`, `archivedFilter`: `"default"` | `"show"` |
  `"only"`), written lazily only when at least one option differs from
  `{ groupBy: "workspace", orderBy: "updated", archivedFilter: "default" }`
  (`+0 B` Host disk, zero writes on boot or in the default view), and removed
  via `removeItem` when restored to defaults. The [shared conversation
  order](../../../crates/rsi/navigation/README.md) stays on the Host.
  The browser saves only the view choice and discards the in-memory
  positions when returning to Last updated. The three choices fit within
  128 characters of compact JSON. A longer value uses the defaults without
  parsing or rewriting it.
- `rsi.web.sidebarBrowserEnabled` stores only explicit Web opt-out (`0`).
  Returning to the default removes that key. Only enabled profiles
  read `rsi.sidebarBrowser.tabs.v1`, an ordered list of up to 24 address
  strings in the same normalized form used for navigation.
  Ignore the whole value before parsing if it exceeds the space
  for 24 fully escaped [guest addresses](../../desktop/README.md) and
  their JSON delimiters. Restoring checks each address against the current
  application origin, derives its tab label from the hostname and assigns
  a fresh window-local tab ID.
  The dock updates saved addresses once per navigation or close operation,
  including a batch that removes restored tabs before they load. Closing
  the last saved tab clears the list. Reload, explicit restore, sandbox changes,
  blank tabs and closures outside the saved set cause no checkpoint writes.
  Disabling the feature releases all its pages and keeps the saved addresses
  available for re-enabling.

Column widths last for the current window. Neither resizing a column nor
adapting to viewport changes writes a preference.

`rsi.sidebar-right.v2` holds optional inspector layout preferences in
localStorage. Keep the 32 most recently used Session layouts in one
atomic write. Each line is a compact ASCII JSON array of at most 4 KiB.
Its first element is the [Session ID](../../../crates/rsi-agent/session-protocol/README.md).
Read only that prefix when locating a layout. Decode the selected line
on demand, leaving unrelated lines encoded. A malformed line cannot
prevent the restoration of another Session.
Save completed user edits to the panel order, split, pinned
Start tab, selection and floating rectangles. A line jump or label change
within an open tab updates the view without serializing a layout. Showing
or hiding an unpinned Start page by itself, opening a fresh session,
reading a checkpoint and adapting the layout to the viewport cause no
writes. Returning to the default removes that Session. Ignore unavailable
storage and malformed or oversized checkpoints.

When another window changes this key or clears storage, drop the cached
checkpoints. Keep live panes in place. The next layout edit or Session
selection reads the current list so an edit in one Session preserves
other Sessions' saved layouts. Opening, moving or closing a temporary
tab without changing any saved tab, position, split, pin or visibility
does not serialize a layout or replace a peer's edit to the same Session.
Switching from a saved tab to a temporary tab changes the saved selection.
Simultaneous writes to this preference use the last value stored by the browser.

Replacing one side chat with another in the same position leaves the
checkpoint unchanged. Skip serialization and discard geometry history
that could restore the retired chat.

If more than one saved layout claims the same Session, ignore those
entries. A saved tab has one identity and at most one placement as a
selected or floating pane. If only the secondary selection survives, restore it in
the primary pane and keep the panel's saved visibility. If neither
selection survives, keep the panel collapsed. When every remaining tab
floats, use Start as the docked fallback, returning Start to the strip
if it was floating. Preserve the other floating rectangles.

The only durable target keys are built-in view names and history document
kinds with their Fact sequence. On activation resolve every target against
the current authenticated Session through its usual Host read. Never use
a saved key as a grant, start a shell or submit a mutation on restore.
File paths, side-chat titles and targets, browser and plugin handles, PTY
coordinates, temporary plan previews, transient tab IDs, document bodies,
drafts and the geometry
undo stack stay out of this record. Browser address preferences retain
their separate ownership.

## Chat archive ownership

The [chat importer](runtime.md#deepseek-chat-archives) retains its file selection
only while the settings view is open. No archive, account metadata, file bodies,
retry ledger or local copy of converted history goes into application storage.
Only normalized conversations cross to the Host. Reimport creates fresh Sessions.

Only an observed null preset paired with an imported first Fact in the current Session generation selects Chat automatically. A missing observation carries no preset decision. Delete progress remains in memory.
