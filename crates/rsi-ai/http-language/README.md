# rsi-ai-http-language

A single deployment adapter owns the common path for JSON requests followed by
an SSE response. A concrete dialect supplies the endpoint suffix, authentication
headers, body projection, event translation and model list. This adapter uses
the [provider SDK](../provider/README.md) for exact model declarations,
one-shot start and registration lifetime. The [transport](../transport/README.md)
owns cancellation, body limits, SSE framing and HTTP errors.
Each dialect selects the provider's symbolic error field when an HTTP
rejection omits a string `error.code`. Stream failures preserve a valid
provider code and the dispatched attempt's phase without copying raw
diagnostics or granting permission to retry.

Configuration requires `deployment`, a provider-owned `credential` reference,
`endpoint` and a nonempty `language_models` map of exact model limits.
Optional maps `model_names`, `image_input` and `reasoning_efforts` apply
only to declared models. Dialects with configurable effort spellings also accept
`reasoning_values`. Optional `retry_policy` uses the
[ordinary language policy](../protocol/README.md). No secret is part of this
document. Configuration and model description perform no provider I/O.

A call translates admitted messages and starts one POST. An image is admitted
only on an enabled route and uses streaming base64. Current tool results are
text. Function schemas, calls, and results use the endpoint's own shapes.
Request projection passes dialect-specific correlation state straight to
the response decoder. The decoder does not retain the messages or credentials.
Unsupported rich input, hosted tools, freeform calls, and private formats fail
before dispatch. Discovery reads complete pages from the same endpoint using
the same header policy. A listing can use 4 MiB and return 4,096 candidates.
The same count bounds raw rows on any page and the number of pages, including
filtered pages. A repeated continuation token or an exhausted budget fails
the entire read.
