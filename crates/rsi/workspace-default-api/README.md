# rsi-workspace-default-api

The standard product initializes its first workspace through one authenticated,
idempotent mutation. It accepts no path or model. The caller needs configuration
authority on its own credential, even in a shared browser session. Clients
without that grant can continue with an empty workspace list. The Service resolves
its captured Documents directory (falling back to `<home>/Documents` on systems
without a configured XDG Documents directory) and creates missing directory
components up to `RSIversi/default-workspace` through no-follow directory handles,
independently of Session creation and provider configuration. An existing workspace or persisted
Session prevents first-use creation. A recorded initialization survives removal
of its registration; it never recreates a deliberately removed workspace.

The version-4 response contains the current registration when available, including
its opaque registration ID and ordered folders. Its 2 MiB ceiling includes path escaping. The ordinary
client validates its coordinates and identity before exposing it to GUI code.
The [native registry](../../rsi-workspace/core/README.md) commits the
first-use marker with registration. Its existing mutation slot orders this
work with manual registrations. The Service supplies the directory and checks
persisted Sessions, including archived ones. With no configured directory
and no recorded default, initialization returns absence without a Store read. Removal leaves directory
contents alone and ends automatic creation permanently, even if the same
path is registered again. Directory failure leaves initialization retryable.
The registered mutation owns admitted work through settlement.

A failed Session lookup or directory preparation precedes registration.
The Service sends a domain diagnostic of at most 512 UTF-8 bytes. The
client exposes it as a backend failure. A later request may retry.
`OutcomeUnknown` is reserved for interrupted admitted work and an uncertain
registration commit. A retry uses the committed registration when present.
