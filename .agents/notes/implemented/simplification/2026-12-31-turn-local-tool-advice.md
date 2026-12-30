---
name: Keep advisory Tool state within the active Turn
---

## Problem

A reminder about identical calls used to write a Domain control for each
batch. Its cursor was useful only during execution. Resuming a Session with
a changed cursor invalidated an otherwise reusable generation. A fresh Turn
immediately discarded that comparison state.

## Decision

The [repeat contribution](../feature/2026-09-09-repeat-tool-reminder.md)
uses a Turn-owned observer. The Executor hands the
[settled batch](../../../../crates/rsi-agent/composition-protocol/README.md#execution-contributions)
to the frozen callbacks in order. Direct refusals participate. Nested
operations belong to their coordinator. The existing context publication
path records advice alongside other admitted outputs.

## Alternatives considered

A process registry would need synchronization, retirement and keys for
concurrent Agents. A durable cursor would require session references,
encoding and mutation receipts. Replaying earlier calls or copying their
arguments into results would repeat work the Executor already did.

## Consequences

One reference to the last tracked call keeps its exact arguments available.
A drive restart loses the streak. It preserves any published advice and
never replays a Tool. A Human message or a replacement generation starts
a fresh observation. The historical payload remains in the refusal corpus.
Execution policy, approval, automatic review and Goal evidence retain
their own durable contracts.
