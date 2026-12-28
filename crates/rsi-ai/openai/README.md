# rsi-ai-openai

The model-discovery helper performs one bounded `GET /v1/models` against an
explicit endpoint and credential snapshot. Its shared OpenAI-list parser accepts
candidate identifiers and optional capacity metadata; this neither creates a
Language route nor proves a model supports Responses or Tools.
Discovery, Responses and Images accept either an API root or its `/v1` base;
the version prefix is appended only once. Custom gateway prefixes are preserved.
The shared list parser reads one gateway row at a time. It keeps the first
non-null capacity for each field, placing explicit limits ahead of nested
gateway metadata. It rejects a list that declares further pages (`has_more`
or a nonempty `next`/`next_cursor`).

This package implements the official OpenAI Responses and Images adapters as
one ordinary deployment plugin. HTTP seams are injectable so default tests use
local deterministic servers rather than live credentials. The plugin requires
the Base credential contract and the enabled Language/Image registrar
contracts; it publishes no service of its own.

Responses also supports explicit background submission, one-shot poll/cancel,
and resumable SSE retrieval. The SDK performs no polling loop or hidden retry;
each normalized batch includes the checkpoint that a durable caller must
commit atomically with its events. The adapter validates the batch against a
candidate checkpoint and replaces its shared checkpoint only after that batch
is accepted. Terminal event kinds are authoritative, and
an embedded status must agree with the event kind. A max-output-token
incompletion is a successful `MaxTokens` terminal in both the event batch and
checkpoint; other incomplete responses are failures. A terminal status from
poll does not prevent resuming historical output; only a durably checkpointed
terminal stream event closes the event cursor. Poll and cancel accept a
bounded complete response object large enough for the maximum Language output,
but stream it through a typed `id`/`status` projection rather than retaining
ignored output content. Deferred parser state uses exact version 1 with
lowercase SHA-256 open-block keys; restore rejects older versions and malformed
keys rather than attempting an ambiguous migration. The parser caches its
immutable extension snapshot and rebuilds it only when the open-block map,
next index, or tool-seen bit changes. Ordinary text and tool-argument deltas
therefore clone shared state without reserializing it; checkpoint JSON remains
byte-for-byte unchanged.

Provider response identities become replay extensions only through the bounded
extension constructor. An identity that cannot fit that durable contract is a
typed output-validation failure; untrusted terminal events never reach a panic.

Typed Responses endpoint options select its path, instruction-role translation
and state mode. An endpoint owner may declare one disabled-reasoning alias,
serialized as Responses `none` while preserving the semantic request and
profile identity. The default uses OpenAI response identities and deferred
operations. Stateless mode uses inline plain reasoning, emits no response-id
replay extension, rejects such extensions on input and rejects deferred work.
These options do not change Images URLs or provider-neutral request identity.

Model-list helpers return typed `AiError` categories for request, transport,
HTTP status and response failures. Their diagnostics exclude raw upstream bodies
and transport text; discovery reads do not schedule provider retries.

## Stream errors

Responses and compatible Chat streams use exact provider codes to distinguish
context overflow, authentication, exhausted quota, throttling and upstream
transport failure. An HTTP rejection retains its separate status classification.
Retry decisions belong to the caller's pinned policy.

## Model settings

The Responses and compatible Chat adapters share one validated
`ModelCatalog`. A DeepSeek deployment transfers that catalog to the
selected protocol. Only provider JSON translation uses the API values.
The Responses and compatible Chat deployments accept optional per-model
maps alongside `language_models`. `model_names` maps an exact configured model
ID to a UI display name (1–256 UTF-8 bytes, trimmed non-empty, no control
characters) exposed through catalog reads without affecting request routing or
provider wire payloads. Text input is always supported.
`image_input` controls both user images and image Tool results. Responses
enables both by default. A disabled model rejects either at Prepare.
`reasoning_efforts` declares the ordered semantic choices and optional
default for an exact model. An empty declaration offers no levels.
`reasoning_values` maps those declared levels to explicit API strings
per model. A mapping names a configured model and one of its levels.
A string value is a nonempty provider identifier. A missing mapping sends
the level's literal spelling, including `off`. Only `off` also accepts an
explicit `null`, which selects the protocol instruction, `none` for
Responses and the [compatible Chat policy](../openai-compatible/README.md)
for Chat.
Prepared requests and the catalog always retain the semantic level.

`path` selects an absolute Responses request path, default `/v1/responses`.
It never changes the Images or discovery paths. A deployment can override
the [retry policy](../../rsi/configuration-api/README.md#managed-models).
Each attempt remains one request.
