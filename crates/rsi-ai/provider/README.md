# rsi-ai-provider

This provider-author SDK defines Language and Image adapter traits,
`ProviderRegistration`, media resolution, cooperative abort, one-shot
`Prepared<T>`, redacted `PreparedCallSnapshot`, and bounded retry facts. It does
not expose provider HTTP/SSE syntax or perform retry scheduling. Its optional
deferred-language seam carries a closed, validated operation identity, status,
sequence cursor, explicit event-stream terminal, and
bounded parser state; accumulated model output remains caller-owned. Remote
terminal status does not close resumption by itself because polling may observe
completion before the caller has consumed any output events.
The provider SDK directly re-exports the protocol-owned deferred status,
checkpoint, and batch types; it has no parallel representation or conversion
step. Decoded durable checkpoints revalidate the complete protocol contract,
and adapters advance the same typed checkpoint in place.

`Prepared<T>` always owns its executor; consuming Start enforces one-shot use.
Provider registration materializes the default retry policy only when
the deployment supplies no override. An explicit Language policy must select
a failure kind or a provider code. The optional `retryable_codes` list contains
up to 16 distinct provider identifiers with the same 1–255 printable,
non-space ASCII bytes as a provider error code. A match is exact and
case-sensitive. Only the Language call pinned to this registration can
use the list. It shares one immutable copy across active calls. Neither
the error classification nor the [dispatch policy](../protocol/README.md)
changes on a match.

HTTP factories move validated configuration maps into the adapter.
They declare retained state from typed fields at preparation, including
the shared allocation for a configured provider-code list and its strings.
Concrete HTTP adapters share immutable configuration with their prepared and
deferred calls, pinning the selected generation without copying model catalogs.

Capability adapters expose a synchronous compatibility preflight with no
credential, media, filesystem, or network access. Language admission consumes
the model ID and immutable request as a pair. The router checks the pair
once on the selected adapter before resolving effect dependencies. It
passes that `AdmittedLanguageRequest` to the same adapter for ordinary or
deferred preparation. An adapter delegating to a wire adapter preflights
that adapter as part of its own check, then forwards the same pair.
Direct Prepare admits its own input. Image preparation retains its
independent compatibility check.

Language adapters retain the original request and read the effective output cap
through `PrepareContext::language_output_tokens`: an explicit caller cap wins,
otherwise the frozen profile supplies its declared default. This scalar
resolution does not mutate, clone, or release a retained request allocation.
Portable providers apply the same rule to `LanguageInput.snapshot` and `request`.

`PrepareContext` freezes optional `FileRead` access alongside media access.
Concrete request serializers use `file_handle` for verbatim file blocks. It
performs no I/O: local execution resolves the immutable file's path, while
missing or nonlocal access produces an explicit unavailable handle. File bytes
stay outside the Language request and media admission budget.

Starting a Language or Image call returns a normalized raw stream. The
[stream contract](../docs/architecture.md#streams-and-media) defines how
the caller establishes terminal success.

A request with media constructs its `PrepareContext` with a reader and the
sum of its unique declared media bytes. Text-only calls, generated images with
no source image, and deferred status checks require no media cache or admission.
Construction rejects a media request above the 256 MiB process resident bound;
adapters access its media only through `resolve_media`, which retains admission
and verifies the declared body. The context does not expose its raw resolver.
The first Start-time resolution acquires that complete request weight atomically
before any descriptor read. It then coalesces successful resolution of identical
complete media descriptors for that prepared call. A cache hit returns the
existing immutable bytes with one lookup and no allocation or admission work.
Releasing the cache drops its entries and its share of request admission together.
A failed read can be retried. Each waiter observes its own abort signal while
other waiters continue the shared read. Each prepared call owns its cache.
Queued request-weight admission is weakly retained by its active descriptor
waiters: cancelling the last waiter removes the pending descriptor and its
semaphore position. A successfully acquired permit becomes strongly cached only
with the prepared call's resolved media.
Construction validates the public prepared-call snapshot before passing its
call identity and route to the adapter.
Resolved-body digest verification runs behind fixed blocking-work admission.
The worker compares the complete returned bytes with the prepared `MediaId`
without allocating another identity.
The checksum worker owns the complete request's resident-memory permit together
with its bytes, including while queued and after its last async waiter cancels.
The validated result retains both until consumed or dropped.
Resolved bytes preserve the Media body's immutable allocation owner through
provider framing and streaming, including any API receive lease.
An adapter that retains the context for a later control plane releases its
successful media cache after the final Start-time read; in-flight waiters keep
their own result ownership.
Media waiters have no independent wall-clock deadline: the effect owner bounds
the operation by cancelling its `AbortSignal`, which releases that waiter even
if a shared trusted reader remains non-cooperative.

The SDK's `ModelCatalog` owns validated exact model declarations, display names,
per-model capability switches and reasoning-level overrides. Compatible, OpenAI,
DeepSeek, Anthropic and Gemini deployments use the same declaration checks.

`PrepareContext` extracts matching live Tool continuations before giving the
transport its origin metadata. Only the adapter receives the matching response
extensions, via `tool_replay()`. The [AI protocol](../protocol/README.md) owns
their scope and lifetime.

A protocol with a fixed effort vocabulary can restrict its declared model
levels at activation. Such deployments reject API value overrides. Other
protocols may translate an explicit level to a different spelling or a
disable action using the validated model declaration.
