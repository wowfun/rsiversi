# rsi-ai-anthropic

`rsi.ai.provider.anthropic` is an ordinary Language provider using the
[shared deployment configuration](../http-language/README.md). The root or
versioned endpoint supplies [Messages](https://platform.claude.com/docs/en/api/messages/create)
and [model discovery](https://platform.claude.com/docs/en/api/models/list).
The API key travels only in the sensitive `x-api-key` header. The adapter
sets `anthropic-version` to `2023-06-01`.

A system instruction precedes the dialogue. Later developer guidance remains
in conversational order. A request uses its explicit output cap or the selected
model's default output reserve. Function calls and results retain their exact
IDs. The [stream decoder](https://platform.claude.com/docs/en/build-with-claude/streaming)
normalizes text, thinking, input JSON fragments and cumulative usage. A
signed thinking block for a current tool call is replayed with its exact
signature through the [live sequence](../protocol/README.md) only. A custom
`reasoning_values` map can translate declared effort levels, with `null`
for the protocol disable action.
Only message completion can close a successful stream. A truncated tool call
never authorizes execution.
