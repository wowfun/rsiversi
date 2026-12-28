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

During a live Tool sequence each thought signature remains bound to its original
function call ID through the [prepared route](../protocol/README.md). The signed
function part is returned intact on the next request. A signature is never
synthesized or forwarded to another route.

Gemini reports symbolic errors under `error.status`. A terminal
`MALFORMED_RESPONSE` is a server failure. A malformed function call fails
the protocol and grants no execution authority.
