# Document persistence

The [Profile](../../../crates/rsi/client-preferences/README.md) owns language
and appearance. The workbench reads neither preference from browser storage.
The document keeps custom shortcuts in one origin-private file. It creates zero
IndexedDB draft journals and retains no API credentials or full exported Session
transcripts in client state.

The origin-private file `rsi-shortcuts.json` stores changed command bindings
for the active `(desktop|web):(macos|windows|linux)` profile. An empty string
leaves a command unassigned and accessible from its ordinary control. A saved
chord takes precedence over a newly registered default. Releasing the chord
makes that default available again without a second preference entry. Restoring
the last default leaves an empty JSON object, so an older tab's cached
preferences cannot be imported again. A fresh workbench creates no shortcut
file and acquires no Web Lock on boot. Existing per-command preferences migrate
on first load, with their old keys removed after the file commits. If multiple
legacy customizations claim one chord, the first registered command keeps it.

Opening a workbench without legacy keys reads the committed file directly.
If an edit or a peer refresh completes during this first read, its bindings
stay selected. Legacy migration and edits acquire the origin's shortcut Web Lock.
An editor reads the current file,
checks the expected and conflicting bindings, and closes its write before
releasing the lock. Other workbenches on the origin receive a broadcast and
reload the file. Restoring all defaults compares the current file with the
overrides shown at confirmation and commits an empty object in one write.
A concurrent change leaves the newly committed preferences intact.
Keyboard dispatch uses the in-memory bindings. An unreadable,
malformed, or oversized file (over 64 KiB) is preserved when an edit fails.

Composer input lives in memory on the active document and submits directly to
the native Host mailbox (`session/submit/8/mutation`) without per-turn IndexedDB
transactions or frozen browser request copies. Queued and steered prompts are
authoritative on the Host immediately upon acceptance, and binary file
attachments stream directly over `POST /api/v2/media/publish-file`
(`application/octet-stream`) without base64 JSON inflation. The composer accepts
empty files and displays sub-kibibyte sizes in bytes. It publishes a portable leaf name bounded to 255 UTF-8 bytes and
uses the Host's receipt for the exact uploaded byte count and content identity.
Removing an attachment from a draft removes the selected occurrence. Other
attachments with the same bytes or filename remain available to send.
Image previews use document-local object URLs keyed by the published content ID.
The composer, submitted message, claimed input and conversation page each supply
the ordered file references. Every occurrence uses its own filename. No URL
enters the submission, persistent Session facts or browser storage. Losing the
local preview leaves the attachment label visible without a download.
Disconnect, workspace change and disposal release the local URLs. An upload
finishing later still belongs to its original draft and cannot repopulate
the released previews.

Presentation-only layout and transcript view preferences live in browser-local
`localStorage` (zero Host disk allocation, zero SQLite columns, zero OPFS locks):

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
- `rsi.transcript.view` contains only overrides of the local display defaults
  for `view`, `timing`, `replies` and `usage`. Resetting all four removes the
  key. Session readings and Turn totals remain in memory for the selection.
  Interactive mode switches in browser windows coalesce writes via a
  `250 ms` write-behind timer flushed immediately on `pagehide` /
  `visibilitychange` (zero synchronous `localStorage` writes during active
  folding transitions).
- `rsi.navigation.groupBy`: optional string `"flat"`, written only when the
  operator switches the session list out of the default `"workspace"` grouping
  (`+0 B` Host disk, zero writes on boot or in `"workspace"` mode), and removed
  when switched back to `"workspace"`.
- `rsi.web.sidebarBrowserEnabled` stores Web opt-in. Only enabled profiles
  read `rsi.sidebarBrowser.tabs.v1`, an ordered list of up to 24 local
  `{ title, url }` checkpoints. Restoring assigns fresh window-local tab IDs.
  Address changes and closing a saved tab update the list. Closing the last
  saved tab clears it. Reload, explicit restore, sandbox changes and blank
  tabs cause no checkpoint writes. Disabling the feature releases all its
  pages and keeps the saved addresses available for re-enabling.

## Chat archive ownership

The [chat importer](runtime.md#deepseek-chat-archives) retains its file selection
only while the settings view is open. No archive, account metadata, file bodies,
retry ledger or local copy of converted history goes into application storage.
Only normalized conversations cross to the Host. Reimport creates fresh Sessions.
