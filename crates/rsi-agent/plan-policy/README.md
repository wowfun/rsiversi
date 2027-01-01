# rsi-agent-plan-policy

An ordinary Agent-only plugin combines a typed `rsi.plan-policy` version-1 bool
domain, draft-safe `/plan` command, step instructions, monotone Tool policy and
complete projection. New drafts default to disabled; preset selection resets
that default. Durable commands use the shared revision/request receipt contract.
Forks inherit the canonical state at their declared boundary; recovery never
replays a command callback. No Kernel, Store or UI dependency belongs here.

Configuration is null for defaults or a closed object with optional `review_tools`
(default true) and `allow_tools`. The allowlist admits up to 1,024 unique names,
the registered Tool limit. Defaults are `ask_user`, `directory_list`,
`file_read`, `glob`, `grep`, `output_read`, `plan_write`, `read`,
`request_plan_execution` and `todo_write`.
Session surface mutation Tools (`ui_mount` and `ui_unmount`) are excluded from
the default Plan-mode allowlist. The Todo Tool changes planning
state only; it grants no file or process authority.
An empty allowlist permits no Tools. Names use the Tool protocol's model-name
grammar. Preparation rejects malformed and duplicate names, even for a Tool
that policy will hide. Activation consumes the
sorted, filtered names and the review switch. The desired configuration stays
unchanged. Neither the allowlist nor the enabled state can relax an already
prepared call's approval or sandbox constraints.

Bare `/plan` enables the mode, including when it is already enabled. The exact
trimmed argument `off` disables it. Every other nonempty argument is a user
task. The command accepts ordered image and file attachments, including an
attachment-only task. It publishes the verified attachments followed by any
task text, once together with the enabled state. An attached `off` is rejected
before the mode changes.
It steers a running conversation or starts work in an idle or new one. Before each model
retry series, the plugin uses the existing
[`StepPrepared` instruction slot](../context/README.md). A disabled baseline
needs no guidance. An active Step asks for a concrete plan, with a handoff
only when the preset offers both review Tools and policy allows them.
The model's selected Tools already describe its available operations.
Disabling Plan during the Session replaces active guidance with explicit deactivation. Retries reuse the prepared guidance, and
terminal cleanup clears it. Repeated preparations therefore do not accumulate
copies of plan instructions in model history or request evidence.
An exact allowlisted name is outside the policy in both modes. For every
other Tool the policy reads the current mode and denies it before intent
or start when enabled. Existing approval and sandbox requirements still
apply. The projection exposes `enabled` and the frozen ordered allowlist.

The allowlist restricts available Tool calls. It cannot add a missing Tool
capability or classify arbitrary shell commands as read-only.


## Saved plans and human handoff

The same plugin owns a second version-1 `rsi.plan-review` domain, reset on fork.
`plan_write` replaces its saved title/body (complete encoded arguments at most
32 KiB), identified by Session, exact producing Tool effect and SHA-256 digest.
The size and digest cover the same compact JSON bytes. Publication checks the
result against its intent, Session and effect. The domain codec checks the
document and digest at proposal and recovery.
It is root-only and Exclusive. Saved plans are data; saving grants no execution
authority. The complete projection includes the current plan and last decision.

`request_plan_execution` is root-only, ExclusiveFinal and uses the Human interaction category.
It requires enabled plan mode, no initial structured-output contract, and the
exact current plan reference. Before parking, it freezes both domain revisions
through the started-Tool settlement seam. The human sees that plan with closed
choices `approve_execute`, `request_changes`, and `decline`; feedback is limited
to 4 KiB. The [question protocol](../../rsi-user-questions/protocol/README.md)
admits the request before parking. The broker checks the answer's binding and choices. The Plan Tool acts
on that closed choice. It releases captured domain views and the decoded plan
before waiting. Settlement rechecks both revisions against a fresh capture.
Suggested answers and arbitrary prose cannot approve
a plan.

The settlement callback runs on successful saves and review requests.
For a review it verifies the exact intent, plan reference and both
revisions. One atomic Tool settlement saves the decision and, only for approval,
disables plan mode. Request-changes retains plan mode; decline concludes the
Turn without a structured output. Cancellation, a replaced plan, stale revision,
or an intervening off/on change cannot approve. Review settlement requires an
uncancelled Turn at Kernel mutation admission, serialized with cancellation;
later cancellation does not undo an already admitted commit. The broker receipt means only
that an answer was delivered; the durable domain commit is authoritative.
Recovery does not replay human answers. ACP exposes neither handoff Tool.

Plan mode removes `run_code` even if an allowlist names the coordinator.
Its Step filter and Tool policy use the same allowlist. The model can call
permitted tools directly, including in Agent Mode.

The ACP internal preset sets `review_tools = false`; its plan command, domain,
context and policy remain available while both human handoff Tools are absent.

When `review_tools = false`, context and the effective allowlist omit the unregistered review Tools. Plan mode still requires `/plan off` before execution.
