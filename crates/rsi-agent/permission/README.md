# rsi-agent-permission

The Session permission plugin stores an owner's selected sandbox mode and
approval prompt policy together. A selection belongs to one Session and
survives reopening it from another client. New ordinary Sessions capture the
Host owner's configured default permission at creation. Changing that default
affects future Sessions across clients. With no configured permission preset,
a Session uses its existing sandbox configuration and can ask for approval.

The native composer accepts the standard preset names `read-only`,
`workspace-write` and `danger-full-access` through `/permission`. The
Workbench passes the resolved name and knob values from the installed preset
catalog through the same owner command.

The Full access preset selects `danger-full-access` and `never`.
When a Tool would require approval, `never` returns a denial before an answerer
runs. The Tool body does not start. Session and Tool rules still determine
which calls require approval. The `ask` policy delegates to the configured
approval service. Selecting a preset does not change another Session or grant
authority to execute Host commands.

An explicitly selected policy survives an Agent-preset change. If the new
preset omits the selector, its sealed generation retains the selected state
for execution. Returning to a preset with the selector makes it editable again.

A delegated child takes its sandbox ceiling from the parent's effective
Session policy at delegation. A child started by a Tool also inherits the
calling Turn's sandbox ceiling and approval requirement. A later change in the parent applies to future
children. With the permission plugin composed, a new subagent denies
required approvals until its owner explicitly selects another policy within
that ceiling.

## Decisions for prepared calls

Version 2 of the same reset-on-fork domain keeps the optional selected
permission, an optional automatic review switch and exact remembered rules.
Empty state needs no durable update. The owner-only `rsi.permission.remember`
command adds, replaces or forgets one rule. A rule selects a Tool name, its
canonical arguments digest, execution location and working directory, target
revision when present, workspace and requested sandbox ceiling. Only the exact
same prepared scope can match. The rule stores no raw arguments, capability,
lease, credential or full review. It neither authorizes another Session nor
substitutes for live execution admission.

An explicit Tool denial and `never` still take precedence. A remembered allow
or denial settles only a matching approval requirement within the permitted
sandbox. One-time answers always settle independently. Saving a rule has its
own command identity, revision check and durable receipt. An unknown outcome
is reconciled against durable state. A failed command cannot change execution.

`rsi.permission.auto-review` enables or disables review for this Session
alone. It never enters a default preset, a fork, or an Agent's delegated
authority. For an unmatched approval the [Executor](../executor/README.md)
consults the selected model without tools. Missing, invalid, interrupted or
late decisions deny the call. No automated decision increases a sandbox ceiling.
