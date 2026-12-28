# rsi-ai-image

This ordinary plugin owns the exact-route Image service and its private provider
registrar. Provider generations reserve routes behind a shared publication gate,
so a multi-facet provider becomes visible only after every selected registrar
accepted the same generation.

The registrar checks its Image facet on admission. Route description checks
that the exact deployment of a validated `ModelRef` is published, without
resolving credentials, reading Media, or invoking provider code. The adapter
checks model compatibility during Prepare.

Image preparation resolves Credentials once, pins Media read authority only for
edit inputs, freezes a redacted snapshot, and performs no provider request.
