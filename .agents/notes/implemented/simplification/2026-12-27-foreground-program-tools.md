---
name: Foreground program Tools with one execution owner
---

## Problem

Independent program owners duplicated activation, mailbox settlement, history,
cancellation and recovery for work the model could perform in one Step.
Keeping a script alive after the creating Tool retires requires a second
authority graph and a separate completion channel for every child.

## Decision

The [foreground coordinator](../../../../crates/rsi-agent/program/README.md)
retains the exact live parent and ordinary Tool settlement. Local callable
roles narrow the SDK. Its worker executes under the same Sandbox and Process
as other native effects. Transient bindings have no durable resurrection
path. This supersedes the detached execution parts of the
[program authority decision](../architecture/2026-09-24-program-execution-authority.md)
and the [continuation restriction](../bug-fix/2026-11-01-workflow-continuation-codec-authority.md).
The provenance and no-replay requirements still apply.

## Alternatives considered

An in-process interpreter shares the Host's failure domain. A second durable
script scheduler would require storing source, progress and child receipts
even though an interrupted effect cannot safely restart.

## Consequences

The existing Turn determines cancellation and restart behavior. Interrupted
work loses its REPL state while durable Tool settlements stay available for
inspection. Previous development stores fail admission before mutation.
