---
name: Tool-bound model origin for child Sessions
---

Partially superseded by [model attempt settlement](../../implemented/architecture/2026-10-14-model-attempt-settlement.md).
Model completion evidence is superseded by a single attempt settlement; exact complete ToolCalls provenance remains required.

## Problem

A claim identifies a Turn, which can contain several requests and concurrent
Session selection changes. It cannot identify the settings that produced a
particular Agent control Tool call.

## Decision

ToolIntent names its producing model effect. Kernel authenticates a completed
Conversation in the same Turn and the exact call ID, name and decoded arguments.
Only then may it issue a Tool-bound caller with the producing request's actual
model and effective effort. Child creation freezes those settings; an explicit
child model replaces the route and resets inherited effort unless supplied.
This narrowly supersedes route inheritance and spawn admission in the
[recoverable tree decision](../feature/2026-09-03-recoverable-subagent-tree.md).
Claim-only authority remains for internal domain and supervision operations,
but cannot create children. Tool authority expires when its effect settles.

Kernel retains only the latest request's bounded Tool call proofs, never its
ordinary prose. A complete settlement already contains every fragment and
block boundary. Its admission builds the outstanding call set locally before
publishing it. Speculative branches share only completed proofs and never
synchronize on partial strings. On a live response the settlement owner can bind
the admitted value directly to its source block. Checking that identity
lets the Kernel avoid a second decode and two hashes per call. Only the
settlement owner can issue that identity. It cannot cross a serialization
boundary. For independently supplied or restored records, fixed SHA-256
fingerprints of typed JSON equality let the Kernel check later ToolIntent
arguments without retaining up to 32 MiB of raw output per waiting Turn
or the larger decoded trees.
MaxTokens closes the source without authorizing any calls, including complete
siblings. A recovery marker consumes that exact truncated source before a new
Conversation intent can replace it; source-bound recovery cannot be reused.
The [output recovery decision](../bug-fix/2026-10-10-model-output-recovery.md)
owns the bounded replanning policy rather than a second Tool authority path.

Both ordinary publication and mixed domain commits enforce Kernel ownership of
supersession. Mixed domain commits also reject executor-owned recovery markers,
so a domain mutation cannot consume the executor's recovery ordinal. A
source-proven pre-start rejection does not require prepared execution settings
because it conveys no execution or child authority. Historical
bare rejections without source evidence are rejected rather than silently trusted;
pre-release operators preserve the old Store and initialize a fresh one.

## Alternatives considered

Reading the current selection races with delayed Tools. Reading the parent
Header ignores Session and explicit Turn selection. Trusting an Executor-supplied
model without checking its source weakens the durable admission boundary.

## Consequences

Tests reject wrong effect, purpose, call, arguments, unfinished source and stale
Tool authority; prove source settings survive later selection changes and
explicit child overrides; and exercise parallel calls and recovered histories.


Source proofs add bounded live control memory and durable replay work. Calls are
limited by AI block/output and Tool argument bounds, and the Turn's generated
record budget remains authoritative. No old-format compatibility is provided.

The current owning contract and implementation are in the [owning package](../../../../crates/rsi-agent/kernel/src/tool_origin.rs).

At a next-Step message boundary, Kernel atomically records ToolCallsSuperseded
for remaining calls of the exact completed Conversation before entering the new
Step and claiming its input. ToolRejected consumes its source proof just as an
intent does. The marker needs no prepared Tool identity and consumes no Tool-call
budget; it is still a generated record. Executors cannot publish it directly.
Cancellation and budget exhaustion take precedence over entering new work.

Preparing every superseded call merely to reject it would invoke preparation for
work the new input displaced and would fail on malformed model arguments. A
single source-bound marker keeps this decision at the owner of atomic message
entry. The Context owner derives provider-only non-execution text without
claiming external effects or changing canonical history.
