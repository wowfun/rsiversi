# Document persistence

The browser document stores only lightweight client view preferences (`localStorage`
for theme and locale, one origin-private file for custom shortcuts), creates zero IndexedDB draft
journals (`0 B` IndexedDB storage), and never retains API credentials or full
exported Session transcripts in client state.

The appearance record stores explicit color and font-size overrides. Restoring
the last default removes the record. Loading preferences and following a system
color change only update the document. Existing records with explicit sizes
retain their in-range integer values.

The origin-private file `rsi-shortcuts.json` maps changed command IDs to key
combinations. An empty string leaves a command unassigned and accessible from
its ordinary control. A saved chord takes precedence over a newly registered
default. Releasing the chord makes that default available again without a
second preference entry. Restoring the last default leaves an empty JSON object,
so an older tab's cached preferences cannot be imported again. A fresh
workbench creates no shortcut file. Existing per-command preferences migrate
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
