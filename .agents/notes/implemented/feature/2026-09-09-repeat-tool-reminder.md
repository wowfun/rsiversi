---
name: Repeat advice as an ordinary Agent contribution
---

## Problem

Repeated identical calls can waste a coding Turn. The executor already owns
settled-result ordering and immutable context publication; adding a special
heuristic there would mix business policy with effect scheduling.

## Decision

The standard preset selects an ordinary Agent contribution. The
[owning contract](../../../../crates/rsi-agent/repeat-tool-reminder/README.md)
defines complete argument identity, transparent filters and thresholds.
[Turn-local observation](../simplification/2026-12-31-turn-local-tool-advice.md)
owns the current lifetime and replaces the separate cursor Domain.

## Alternatives considered

A special case in the executor would couple a heuristic to Tool scheduling.
Copying arguments into results would expand the canonical format solely
for advice. Rescanning history after each batch would grow work without
bound. A process-local weak map would complicate generation replacement.

## Consequences

The model sees source-attributed advice after the unmodified Tool results.
New Turns and forked Sessions start independent streaks. The plugin has
no authority to block a call or change a refusal.
