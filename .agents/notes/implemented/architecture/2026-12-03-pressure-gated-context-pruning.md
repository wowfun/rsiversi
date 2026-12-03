---
name: Latched pressure-gated context pruning and v26 checkpoints
comment: Preserves byte-identical historical Tool-result prefixes below 70% input-window pressure while keeping canonical compaction projections pruned and non-oscillating across replay
---

## Problem

[`rsi-agent-context`](../../../../crates/rsi-agent/context/README.md) previously
pruned every historical completed Tool result above `8,192` Unicode code points on
every ordinary request projection regardless of context pressure. As soon as a
large Tool batch ceased to be the latest complete unit, the middle of that older
message mutated in place (`\n\n[... tool result middle pruned ...]\n\n`),
invalidating the shared prompt prefix in provider Prompt KV-Caches even when the
conversation occupied a small fraction of the model's context window.

## Decision

- **Dual `PruneMode` (`Expanded` vs. `CanonicalPruned`) in `DefaultContextBuilder` `2.19.0`**:
  Below pressure, ordinary request emission (`prepare` and `build`) uses
  `PruneMode::Expanded`, keeping historical Tool-result text intact (while still
  appending typed `SpillRef` retrieval notices) so consecutive requests retain a
  byte-identical prefix. All compaction selection, `view_digest`,
  `replacement_view_size`, `ensure_protected_fit`, installation validation, and
  replay continue to use `PruneMode::CanonicalPruned`.
- **Shared usage eligibility and `70%` / `80%` hysteresis**:
  `eligible_conversation_usage` governs both the `70%` pruning latch and the `80%`
  compaction trigger. When eligible `ConversationUsage` for the target `ModelRef`
  is present, `pruning_latch = Some(model)` arms iff `peak_input_tokens >= ceil(0.70 * W)`
  of the remaining input window `W` without applying any raw-byte heuristic, so
  `1M`-window models retain `Expanded` fidelity at `4.5 MiB` while within `70%`
  tokens and `emission_limits`. Only when eligible `ConversationUsage` is absent
  does the fold fall back to `retained_message_bytes >= retention_limits.max_bytes / 2`.
- **Single-transition emission-limit fallback and non-oscillating latch (`CONTEXT_CHECKPOINT_VERSION = 26`)**:
  If `Expanded` exceeds `emission_limits`, the fold latches `pruning_latch = Some(model)`
  and emits `CanonicalPruned` in at most one extra pass on that transition request
  without requiring a summary when `CanonicalPruned` fits. `pruning_latch` and
  `peak_input_tokens` persist in `SemanticState`, refuse `v24`/`v25` checkpoints so
  callers rebuild from canonical `SessionFact`s, and reset only on summary
  installation (`commit_replacement`) or `ModelRef` change.

## Alternatives considered

Unlatching when `input_tokens` drops below `70%` after pruning shrinks the prompt
was rejected because `71k -> 63k -> 73k` would oscillate between `Expanded` and
`CanonicalPruned`, thrashing provider KV-caches on alternating turns. Triggering
the half-byte heuristic even when token usage is reported was rejected because it
prematurely pruned `1M`-token models at `4 MiB` (`~20%` window utilization).

## Consequences

Multi-turn tool trajectories keep byte-identical historical prefixes for Prompt
KV-Cache hits until `70%` window utilization or emission limits, transition once
without oscillation across live execution, checkpoint restore, and cold Fact replay,
and preserve canonical summary determinism.
