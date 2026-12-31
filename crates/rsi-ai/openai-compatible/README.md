# rsi-ai-openai-compatible

Model discovery reads `/v1/models`, using the shared OpenAI-list parser and
bounded transport. It returns candidates without
registering a deployment or inferring missing model limits.

Inference and model discovery accept an origin or a `/v1` API base without
duplicating the version prefix. Custom endpoint prefixes and explicit non-versioned paths are preserved
by the shared OpenAI endpoint joiner.

This package implements one OpenAI-compatible Chat Completions language
adapter. It translates rich messages and settings, streams reasoning/text/tool
calls and usage, preserves replay data, and rejects unsupported hosted tools or
media before dispatch. Retained tool-result messages must form the contiguous
group immediately following the assistant message that declared their call.
The [request contract](../protocol/README.md) already guarantees unique calls
and at most one result per earlier call. Chat checks one adjacent Tool message
per call, in any result order. Unsupported freeform history takes precedence.
Incomplete or nonadjacent histories fail with InvalidRequest during Prepare,
before media resolution, credentials or HTTP dispatch. Each start performs one HTTP
attempt.

The request borrows message text, Tool calls and schemas from the admitted
history while encoding. Consecutive text or reasoning fragments join in source
order. Only assistant calls carry reasoning replay. Text-only requests go
straight to the compact HTTP buffer. For image inputs, materialize the same
wire shape with null slots for the [streaming encoder](../transport/README.md).
Images from a contiguous Tool group follow all of its replies as user messages.

A streamed error ends the attempt even after a choice reported a finish reason.
The adapter preserves the symbolic provider code and applies the
[OpenAI error categories](../openai/README.md#stream-errors). Upstream error
messages stay out of the Chat failure event.

The [per-model controls](../openai/README.md#model-settings) also
apply to compatible routes. An exact `image_input` value overrides
`allow_image_input`. An explicit `null` API value for `off` omits
`reasoning_effort`. A string value is sent verbatim. Compatible
routes select their own absolute Chat path. The deployment's optional
[retry policy](../../rsi/configuration-api/README.md#managed-models)
defaults to the provider-neutral policy.

Typed endpoint configuration selects whether semantic Developer messages use
the wire `developer` or `system` role; the default is `developer`. Concrete
provider adapters own that choice. Translation preserves message order and
content without changing the semantic request or its prepared snapshot.

An opt-in thinking switch maps the provider-supplied disabled effort ID to
`thinking.type = disabled` and omits `reasoning_effort`. Other selected efforts
enable thinking and retain their exact wire ID. The adapter has no built-in
disabled ID or provider-name policy; concrete providers configure the alias.

Usage normalization belongs to this adapter. `usage_accounting` is `inclusive`
by default: prompt tokens already include cache reads and writes. `exclusive`
requires both cache input counters and adds them with checked arithmetic.
The read counter may use any recognized alias (`prompt_cache_hit_tokens`,
`cache_read_input_tokens`, or `prompt_tokens_details.cached_tokens`); write uses
`cache_creation_input_tokens`. Operators must select the accounting declared by
their endpoint; counter values cannot reveal a misconfigured accounting mode.
In `exclusive` mode, no cache activity must be reported as explicit zero counters;
omitting either counter cannot prove zero and rejects the usage report.
Reported aliases must agree; missing optional subsets remain unknown. Within a
single SSE response stream, non-null `usage` chunks are treated as cumulative
per-request snapshots: repeated identical snapshots and monotonically
non-decreasing counters update the pending snapshot, omitted optional subsets
(`cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`) carry forward
their previously observed floor when bounded by the current `input_tokens` /
`output_tokens` totals, canonical `Usage` is emitted at most once after a valid
terminal `finish_reason`, and counter state resets on every new request.
Explicitly decreasing counters, impossible totals, or conflicting aliases
terminate the stream as a protocol failure.
