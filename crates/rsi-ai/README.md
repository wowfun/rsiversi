# rsi-ai

`rsi-ai` owns the provider-neutral Language and Image capabilities. Each
runtime capability is an ordinary `rsi-meta` Local service: routers and concrete
deployments are independent plugins whose availability follows their supplying
Fiber generation. There is no AI-specific Meta bridge or credential subsystem;
credentials and media come from the Base contracts that own them.

The protocol package owns validated requests, normalized events, stream
grammars, exact `ModelRef` routing, and redacted prepared-call snapshots. The
Language and Image router packages publish their Local contracts. Provider
packages register exact deployments with those routers and remain unaware of
Agent session semantics. Shared transport code performs one bounded HTTP/SSE
attempt and never schedules retries. Deterministic test support is keyless.

The two request schemas are owned by
[`schemas/rsi-ai`](../../schemas/rsi-ai/README.md).

## Contract

Language adapters expose their bounded configured `LanguageModelProfiles` as
read-only declarations. `LanguageModels::list_models(after, limit)` enumerates
committed Language routes in strict `ModelRef` order with an exclusive cursor
and 1–256 models per page. The total across deployments may exceed one page.
Enumeration performs no credential resolution, media read, or provider I/O and
does not promise that a listed route survives later generation withdrawal.
Paging seeks the exclusive cursor in the ordered deployment and model catalogs
without visiting earlier entries. The router reserves model rows for visible
entries and leaves an empty page without a model buffer.
The router publishes `LanguageModelsContract` independently of its invocation
capability. Its asynchronous interface is shared by native and remote clients;
enumerating models requires neither a Session nor provider invocation authority.
The Models API endpoint and client plugins own the versioned remote catalog
operation. They consume only the read-only catalog or a negotiated API connection;
provider wire translation remains with provider adapters.

Each router generation owns an exact deployment table populated by
generation-bound provider leases. `ModelRef` always names a deployment and
model exactly; there is no alias, fallback, or request-level endpoint override.
`prepare` validates request/provider compatibility and
freezes the request, route, config generation, credential source and retry
policy. Its redacted snapshot identifies the preparation by call ID. `start`
consumes that prepared value and performs one provider
attempt. Callers drain the normalized stream and check
[terminal success](docs/architecture.md#streams-and-media) before using a result.

Deferred Language work remains an explicit provider API rather than a retry
mode. It is reachable through the same generation-pinned Language Local
service as direct calls; prepare/restore and each submit, poll, resume, or
cancel operation preserve the frozen route and perform at most one request.

Media JSON contains only bounded descriptors. Prepare rejects a request whose
unique declared media bytes exceed the 256 MiB process resident budget. Bytes
cross a `MediaResolver` at Start time only after the prepared call acquires its
complete request weight atomically. Language and Image assemblers reject malformed order, duplicate
terminal data, zero-progress deltas, excessive event counts, oversized output,
and EOF without a terminal event. Durable Image consumers may move each closed
body out of the assembler before accepting the next output.

See [architecture](docs/architecture.md), [security](docs/security.md), and
[testing](docs/testing.md).

Immutable Language requests cache their exact canonical weight at validation.
Construction from frozen options reuses the options' envelope weight, and
fluent updates refresh the cache.

[Anthropic Messages](anthropic/README.md) and [Gemini](gemini/README.md)
use the same [HTTP Language adapter](http-language/README.md). Each concrete
provider owns its wire formats and authentication. Task-specific routing
belongs to the product layer.

A language profile carries the provider's `ReviewCalibration`. Standard is
the default and is omitted on the wire. DeepSeek profiles use Strict. This describes how a reviewer
should be prompted and how to interpret its verdict. It grants no execution
authority and does not select the model.

Callers share the prepared route's `RetryPolicy` for transient failure
eligibility and delay, including exact provider codes and dispatch ambiguity.
The caller owns cancellation, retry scheduling and any durable evidence.

A provider authentication failure keeps its category and a generic summary
only. Credential rejections may echo even partially masked keys. Error
construction and decoding discard these messages before model stream
retention, export, or UI delivery. Transport status and bounded routing
codes remain available for retry classification.
