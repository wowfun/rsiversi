# rsi-ai-deepseek

Model discovery reads `/models` under the configured endpoint using the shared
OpenAI-list parser. Authentication and listing success do not prove inference
compatibility, and absent capacity fields remain absent.

On an explicit account check the adapter reads the public
[balance API](https://api-docs.deepseek.com/api/get-user-balance/) at
`/user/balance` under the configured endpoint. It returns only the reported
sufficiency and total by currency. A 401 means the credential needs renewal,
404 or 405 means unsupported, and a failed, empty, oversized (over 16 KiB)
or malformed response means unavailable. No account host is selected separately.

This package defaults to the stateless OpenAI Responses protocol at `/responses`.
Explicit `protocol = "chat-completions"` selects Chat at `/chat/completions`;
there is no automatic protocol fallback. Endpoint, media and setting admission
belong to this provider. The prepared snapshot records the selected protocol.
`DeepSeekConfig::new(endpoint, protocol)` prepares just that protocol.
`DeepSeekConfig::official(protocol)` selects the built-in service endpoint.

A mounted workbench may contribute top-level JSON fields to the selected
DeepSeek request. Both protocols use the same acceptance boundary. A field
provider can inspect the serialized model request, its optional Session ID
and auxiliary purpose. HTTP 2xx confirms the contribution before any SSE
frame is read. A rejected or interrupted send leaves the prefix eligible for
the next call. Cancelling after headers releases a pending plugin callback.
The accepted HTTP status is preserved and the response stream observes cancellation.
Session logs and field values stay outside the canonical
Language request and its persisted model evidence.

The declared effort ID `off` disables thinking. Chat serializes it as
`thinking.type = disabled` and omits `reasoning_effort`; Responses serializes it
as `reasoning.effort = none`. Other declared IDs keep their exact spelling.
Prepared settings retain the adapter's `off` identity. `max` is never aliased
to `xhigh`.

Configured `deepseek-flash` and `deepseek-v4-pro` profiles declare `off`, `low`,
`high` and `max`, defaulting to `high`. Explicit `reasoning_efforts` replaces
that declaration, including an empty profile. Other model IDs require an explicit
effort declaration; capabilities are not inferred from a name prefix. Optional
`model_names` follow the shared [model catalog settings](../openai/README.md#model-settings).

Responses reuses the bounded shared serializer and event parser with stateless
history: no previous-response identity, background operation or stored-response
recovery is advertised. Plain reasoning events remain distinct from visible
text. Responses supports the `apply_patch` custom Tool. Prepare rejects other
custom Tool names and audio input.

The exact `deepseek-flash` model accepts user images and image Tool results on
both protocols. Responses sends Tool images in the function output. Chat sends
them in a user message following the corresponding Tool results. Other models
default to text input. A deployment can declare an exact model's capability
with `image_input.<model> = true` or `false`. Prepare uses the pinned declaration
before credential or media access. Image bytes use the shared streaming request
serializer and the same local media descriptor on subsequent turns.

DeepSeek has no distinct developer instruction role (Responses treats it as
user input). Its adapter translates semantic
Developer messages to wire `system` messages in their original positions,
preserving their text and the original prepared request identity. This does
not claim separate system/developer precedence on that provider. Agent history
and provider-neutral messages retain their original roles.

The ignored `deepseek_streams_a_real_completion` live test uses `DEEPSEEK_MODEL`
when set, otherwise `deepseek-flash`. It configures and requests that exact model
without fallback. Run it explicitly with `cargo test --locked -p rsi-ai-deepseek
--test live -- --ignored --nocapture`. It requires `DEEPSEEK_API_KEY` and explicit
`DEEPSEEK_CONTEXT_WINDOW_TOKENS`, `DEEPSEEK_DEFAULT_OUTPUT_RESERVE_TOKENS`, and
`DEEPSEEK_MAX_OUTPUT_RESERVE_TOKENS` for the selected model. The test reports the
selected model and validated usage, never the credential.

## Generation policy

Each exact model defaults to the smaller of 256,000 output tokens and its
declared maximum output reserve. An explicit `default_output_tokens.<model>`
overrides that choice and must fit the model. Explicit request limits take
precedence, and summary requests keep their own cap. Capacity reserves do not
substitute for the request default. Only explicit caps need storage in
the adapter. It resolves the default from the selected model's profile.

An optional [deployment retry policy](../../rsi/configuration-api/README.md#managed-models)
replaces the default. With no override the language route allows at most five retries after the first
attempt for rate limiting, transient server/transport/timeouts and empty output.
Its explicit regeneration policy permits retry after uncertain dispatch without
changing dispatch evidence; duplicate generation charges are possible. Tools,
Images, deferred work and other provider defaults do not inherit that policy.
Backoff starts at 500 ms, has 10 percent jitter and is capped after jitter at
10 seconds. Valid Retry-After up to 10 seconds is honored exactly; larger
server-required waits end the automatic retry chain.

Streaming requests have configurable connect (10 seconds), response-header
(300 seconds) and SSE idle (300 seconds) limits, without a total stream deadline.
Legal complete SSE events and heartbeat comments reset idle; partial frames and
empty chunks do not. Local admission/backpressure time does not consume provider
idle time. Nonstreaming and other provider requests retain their finite policy.
