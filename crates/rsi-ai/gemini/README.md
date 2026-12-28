# rsi-ai-gemini

`rsi.ai.provider.gemini` is an ordinary Language provider using the
[shared deployment configuration](../http-language/README.md). It posts to
[streamGenerateContent](https://ai.google.dev/api/generate-content) using
server-sent events. [Model discovery](https://ai.google.dev/api/models)
accepts `models/` resource names and bare gateway aliases. It skips nameless
rows and entries that explicitly exclude `generateContent`. A missing method
list leaves the model a candidate without granting invocation authority.
A versioned endpoint is used as supplied.
The default version is `v1beta`. The secret is a sensitive `x-goog-api-key`
header and never appears in a URL.

System instructions, model and user parts, inline images, generation controls
and [function declarations](https://ai.google.dev/gemini-api/docs/function-calling)
map from validated Language values. Function responses resolve names from the
matching call. Gemini thinking levels are fixed to `minimal`, `low`, `medium`,
`high` and `xhigh` on deployments declaring them. The decoder keeps text and thought blocks distinct and reports
one candidate's terminal reason and final token counts. Blocked or incomplete
streams do not become successful empty responses.

Each function has a distinct ID across the retained conversation.
The [function response](https://ai.google.dev/api/generate-content) echoes a
nonempty provider ID exactly. A provider that repeats an ID already in
the history or this response fails the stream. Only omitted or empty IDs
receive a local ID, which also avoids prior IDs when a process counter
restarts. Only a completed Tool sequence can supply thought signatures
to the next request. The
[prepared route](../protocol/README.md) binds each original signature to
the corresponding function and result by this ID.

Gemini reports symbolic errors under `error.status`. A terminal
`MALFORMED_RESPONSE` is a server failure. A malformed function call fails
the protocol and grants no execution authority.
