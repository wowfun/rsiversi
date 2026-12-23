# Document persistence

The [Profile](../../../crates/rsi/client-preferences/README.md) owns language
and appearance. The workbench reads neither preference from browser storage.
The document keeps custom shortcuts in one origin-private file. It creates zero
IndexedDB draft journals and retains no API credentials or full exported Session
transcripts in client state. Unsent side replies belong to the target child
in memory, including a pending submission's retry identity. They survive
sibling switches without sharing the primary draft. Sending releases the
reply and its model override.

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
only application bindings, scoped to the open view. It writes no copy.
On Linux and Windows, Ctrl+L focuses a browser address and Ctrl+R reloads
its page. Ctrl+W closes the active browser or document tab, falling back
to the window's close action when neither is open.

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
The composer uses the Host's receipt for the exact uploaded byte count and
content identity. Browser byte progress is provisional. The draft holds a
retryable file only in memory. Receipt releases the upload source. An unsent
image keeps a handle to its original browser Blob to recreate an evicted
thumbnail on demand. This handle is local to the draft occurrence and released
on submission, removal, disconnection or disposal. A rejected file keeps its
name, size and reason without file contents.
Removing an attachment from a draft removes the selected occurrence. Other
attachments with the same bytes or filename remain available to send.
Image previews use document-local object URLs keyed by the published content ID.
Before submission, removing the last draft occurrence releases its URL.
Drafts sharing the same content share the preview. A successful message or
command transfers it to the document cache until eviction or teardown.
A late receipt cannot retain or revoke another upload generation's URL.
Removing a discarded occurrence makes no draft change.
The composer, submitted message, claimed input and conversation page each supply
the ordered file references. Every occurrence uses its own filename. No URL
enters the submission, persistent Session facts or browser storage. Losing the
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

Presentation-only layout and transcript view preferences live in browser-local
`localStorage` (zero Host disk allocation, zero SQLite columns, zero OPFS locks):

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
  Pinning it again removes the key. A Chat with room docks the panel by
  default. In a narrower Chat, the toggle opens an overlay for that session
  only. Dismissal, switching sessions or views, and gaining room to dock
  clear the overlay in memory.
- `rsi.sessionPanel.order` holds the ordered section IDs for this origin
  across Sessions as a JSON array. Native and currently registered sections
  keep their places when empty. New sections follow their predecessor in
  the default order. Only a completed move saves a change. Returning to
  the default removes the preference. Invalid data uses registered order.
- `rsi.transcript.view`, `rsi.transcript.timing`, `rsi.transcript.replies` and
  `rsi.transcript.usage` each store one explicit non-default display choice as
  a string. A new workbench reads each choice independently. Unknown values
  use the local default. Choosing the default removes only that field.
  The workbench publishes the choice immediately and writes just that field
  in a microtask after the synchronous fold update. Editing one field in an
  older window keeps other windows' choices for the remaining fields. Session
  readings and Turn totals stay in memory for the selection.
- `rsi.workspace.view`: optional JSON object storing non-default sidebar
  workspace view options (`groupBy`: `"workspace"` | `"workspace-tree"` | `"flat"`,
  `orderBy`: `"updated"` | `"manual"`, `archivedFilter`: `"default"` | `"show"` |
  `"only"`), written lazily only when at least one option differs from
  `{ groupBy: "workspace", orderBy: "updated", archivedFilter: "default" }`
  (`+0 B` Host disk, zero writes on boot or in the default view), and removed
  via `removeItem` when restored to defaults.
- `rsi.web.sidebarBrowserEnabled` stores Web opt-in. Only enabled profiles
  read `rsi.sidebarBrowser.tabs.v1`, an ordered list of up to 24 local
  `{ title, url }` checkpoints. Restoring assigns fresh window-local tab IDs.
  Address changes and closing a saved tab update the list. Closing the last
  saved tab clears it. Reload, explicit restore, sandbox changes and blank
  tabs cause no checkpoint writes. Disabling the feature releases all its
  pages and keeps the saved addresses available for re-enabling.

Column widths last for the current window. Neither resizing a column nor
adapting to viewport changes writes a preference.

Session-specific inspector state lasts only for the workbench mount. Keep
the selection and document coordinates (path or Fact sequence) in memory.
Plan and summary tabs re-read their source from the Session. Do not write
them, their bodies or transient tab IDs to application storage. Browser
checkpoints above retain their separate window-level ownership.

## Chat archive ownership

The [chat importer](runtime.md#deepseek-chat-archives) retains its file selection
only while the settings view is open. No archive, account metadata, file bodies,
retry ledger or local copy of converted history goes into application storage.
Only normalized conversations cross to the Host. Reimport creates fresh Sessions.
