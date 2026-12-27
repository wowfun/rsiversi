# rsi-agent-model-selection

The ordinary Agent-only plugin owns durable Session model and reasoning effort
selection through a typed domain, Session command and projection. The initial
state is absent and falls back to the frozen Header baseline. Fork initialization
resets that domain; a child uses its own request-derived Header baseline.

The command is structured-only (`composer_input: null`). Model and effort controls
supply a `ModelSelection` object directly. A string containing JSON is not an
invocation. Generic composer menus and completions omit it.
`ModelRef` and `ReasoningEffortId` check identifiers during construction and
decoding. Applying an immutable selection to child settings copies the other
settings and preserves the parent. Adapter support is checked separately.

Each Step captures one complete selection before preparing context. An explicit
whole-Turn override has priority, then the current domain, then the Header.
Retries reuse the Step capture. Ordinary UI inputs have no override, including
queued messages; Steer and Goal continuations use the next Step capture. A change
does not alter an in-flight provider call or an existing child Session.

The owning LanguageProfile supplies supported effort identifiers and defaults.
Selecting another model without an explicit effort requests that model's
default. Unsupported selections fail before provider I/O. Saving startup defaults
is an independent product operation with its own receipt.

The [decision](../../../.agents/notes/implemented/architecture/2026-09-14-session-model-selection.md)
records the alternatives and required verification.
