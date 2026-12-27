---
name: Independent builds and matched release evidence
---

## Problem

An adjacent checkout can hide a source dependency. A fast timing can belong to
different assets from the operation counts. Small differences between two large
durations can also be dominated by the noise in their shared driver.

## Decision

The standalone gate builds a disposable copy of current sources and tests the
absence of adjacent checkout inputs. The paired fixture pins the compared
release and records the ordinary executable separately from its instrumented
companion. It applies a noise check and an absolute ceiling alongside ratios.
The [fixture contract](../../../../fixtures/rsi/parity-bench/README.md#release-evidence)
owns the comparison rules.

## Alternatives considered

A clean archive of HEAD misses local edits. Comparing the two executable hashes
directly would require instrumented and ordinary builds to be byte-identical.
Clamping residuals to a positive epsilon can turn noise into a large ratio.

## Consequences

The standalone build requires a populated dependency cache or registry access.
A noisy baseline can invalidate a run even with a small measured application cost.
