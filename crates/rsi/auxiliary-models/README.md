# rsi-auxiliary-models

The standard Host selects existing language deployments for automatic
titles and response review. Timeline reports and translation have saved
route preferences and a selector for callers. This package does not start
either operation.

The `rsi.auxiliary-models` namespace in Settings holds a shared `model` and
`reasoning_effort`, optional per-task overrides, and `generate_titles`
(default true). No route selection writes Settings. A missing shared model
uses the conversation's selected route. Each task may choose `primary`,
`auxiliary` or a fixed deployment and model. Tasks never chain. The choices
apply when a request starts and leave the primary route unchanged. Omit a
choice to inherit its default. An explicit null model or effort is invalid.

Session titles, timeline reports and translation default to the shared model.
Auto review defaults to the producing Step's primary model. A task effort
overrides all defaults. Without one, titles and translation prefer the lowest
supported effort. Reports and review on the auxiliary route inherit a supported
shared effort. Other requests use the provider default. A missing explicit route
or unsupported task effort prevents dispatch. For every task, a protected
Session may switch models only within its primary deployment. The
reviewer route includes the resolved language profile's calibration.
The [response gate](../../rsi-agent/auto-review/README.md) owns decisions
and the one-time fallback for an unavailable reviewer.

For a new, unseeded root, a first human text input can produce one short title
in its own language. The ordinary first-prompt label remains available during
generation. Disabling Navigation skips titles and leaves the other selectors
available. The title request contains up to 4 KiB of human text, no tools,
attachments, working directory, previous transcript or hidden reasoning.
Select the effort and the output limit (up to 4096 tokens within the model's
reserve) before measuring the two messages against the request limit.
Frame the text as a single JSON string after an explicit request for a title
in the message's original language. The model should name the topic without
translating or answering the message. A language mismatch does not trigger a
second model call. The request runs off the conversation path with a
60-second deadline. Only a valid
[language stream](../../rsi-ai/protocol/README.md) ending at a normal stop
is eligible. The reader joins visible text in block order, retaining up to
256 bytes and discarding reasoning. Tool calls, late errors and multiline
titles leave the fallback in place. The [navigation writer](../navigation/README.md)
claims the attempt durably before dispatch and applies the result conditionally.
Shutdown cancels pending work. A dropped, denied, interrupted or unsuccessful
attempt leaves the prompt label or the user's title in place. Auxiliary calls
can incur provider charges and send content to the selected endpoint.
