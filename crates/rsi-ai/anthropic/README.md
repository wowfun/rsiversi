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
normalizes text, thinking, input JSON fragments and cumulative usage. Each
reported counter replaces its previous value. Input totals include cache
reads and writes, and thought tokens are a subset of output tokens.

Thinking signatures accumulate by block index until that block closes.
An opaque redacted block exposes only a reasoning placeholder. Signed and
redacted blocks retain their original order and payload for a current tool
call through the [live sequence](../protocol/README.md) only. When projecting
an image-enabled history, insert the replay blocks in order before assigning
each image its final streaming slot. A custom
`reasoning_values` map can translate declared effort levels, with `null`
for the protocol disable action.
Only message completion can close a successful stream. A truncated tool call
never authorizes execution.

Messages reports provider errors under `error.type`. An overloaded service
or `schema_enforcement_failed` is a server failure. The
[deployment policy](../provider/README.md) decides whether to retry.
