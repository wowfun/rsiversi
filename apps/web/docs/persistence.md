# Document persistence

The browser document stores only lightweight client view preferences (such as
selected Session navigation route and panel layout) and creates zero IndexedDB
draft journals (`0 B` `rsi-web-drafts` storage).

Composer input lives in memory on the active document and submits directly to
the native Host mailbox (`session/prompt`) without per-turn IndexedDB transactions
or frozen browser request copies. Queued and steered prompts are authoritative
on the Host immediately upon acceptance, and binary file or image attachments
stage directly over `POST /api/session/uploadFileBinary` (`application/octet-stream`)
without base64 JSON inflation.
