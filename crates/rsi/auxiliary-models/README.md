# rsi-auxiliary-models

The standard Host binds four tasks to existing language deployments. The
`rsi.auxiliary-models` namespace in Settings holds a shared `model` and
`reasoning_effort`, optional per-task overrides, and `generate_titles`
(default true). No route selection writes Settings. A missing shared model
uses the conversation's selected route. Each task may choose `primary`,
`auxiliary` or a fixed deployment and model. Tasks never chain. The choices
apply when a request starts and leave the primary route unchanged.

Session titles, timeline reports and translation default to the shared model.
Auto review defaults to the producing Step's primary model. A task effort
overrides all defaults. Without one, titles and translation prefer the lowest
supported effort. Reports and review on the auxiliary route inherit a supported
shared effort. Other requests use the provider default. A missing explicit route
or unsupported task effort prevents dispatch. Protected Sessions cannot change
deployments. An unavailable reviewer denies the action. The
[executor](../../rsi-agent/executor/README.md) owns the review decision.

For a new, unseeded root, a first human text input can produce one short title
in its own language. The ordinary first-prompt label remains available during
generation. When Navigation is disabled the Host skips titles. Other tasks
remain available. The title request contains up to 4 KiB of human text, no tools,
attachments, working directory, previous transcript or hidden reasoning.
It runs off the conversation path with a 60-second deadline. Only a complete
plain-text result is eligible. The [navigation writer](../navigation/README.md)
claims the attempt durably before dispatch and applies the result conditionally.
Shutdown cancels pending work. A dropped, denied, interrupted or unsuccessful
attempt leaves the prompt label or the user's title in place. Auxiliary calls
can incur provider charges and send content to the selected endpoint.
