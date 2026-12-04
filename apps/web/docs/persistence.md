# Document persistence

The browser document stores only lightweight client view preferences (`localStorage`
for theme, locale and explicitly changed keyboard shortcuts), creates zero IndexedDB draft
journals (`0 B` IndexedDB storage), and never retains API credentials or full
exported Session transcripts in client state.

Changing the theme preference writes it once. Applying the current theme,
including a system appearance change, only updates the document.

Each edited workbench shortcut occupies one origin-local storage key. Clearing
a binding stores an empty string and leaves the command accessible from its
ordinary control. Restoring its default removes the key. Tabs on the same
origin observe changes through storage events. Explicit edits serialize their conflict check and write using a
Web Lock. Ordinary keyboard dispatch reads the in-memory bindings.

Composer input lives in memory on the active document and submits directly to
the native Host mailbox (`session/submit/7/mutation`) without per-turn IndexedDB
transactions or frozen browser request copies. Queued and steered prompts are
authoritative on the Host immediately upon acceptance, and binary file
attachments stream directly over `POST /api/v2/media/publish-file`
(`application/octet-stream`) without base64 JSON inflation.
