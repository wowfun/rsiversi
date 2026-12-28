# rsi-ai

This package owns the ordinary Language router. It publishes
`LanguageCallContract`, admits exact generation-bound provider registrations,
and resolves each `ModelRef` without aliases or fallback. Prepare performs no
provider I/O; Start consumes the prepared call and performs one attempt.
Language providers may additionally expose explicit deferred submission: the
caller polls or cancels once per method call and commits each normalized event
batch with its monotonic checkpoint before resuming.

Provider generations are pinned by prepared calls and cannot be silently
replaced. Route lookup checks the publication gate and retains only the
selected registration. The registrar checks its Language facet on admission.
`rsi-credentials` resolves credentials. The router stores
only a redacted credential source in a snapshot. Call identifiers are opaque
checked decimal sequences and fail closed permanently at exhaustion.

Direct and deferred Prepare each resolve one model profile and use that same
value for request defaults, output-cap validation, requested and effective
reasoning effort and the frozen snapshot. An undeclared effort fails before
credential or Media access, even when an adapter accepts the request syntax.
The router forwards the [admitted pair](../provider/README.md) intact for
preparation. The caller's request and retention weight remain immutable. The snapshot
identifies the prepared call by its router-assigned ID. Output defaults belong to the captured profile, not a rewritten
request; adapters resolve them through `PrepareContext::language_output_tokens`.
Request validation counts every media occurrence, including images and
audio in Tool results. It retains the total bytes of unique descriptors
alongside the canonical weight. Prepare uses this in-memory total to check
resident capacity and decide whether a Media reader is required. These
checks precede credential resolution and Media-service access.
