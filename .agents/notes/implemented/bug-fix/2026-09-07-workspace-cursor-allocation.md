---
name: Workspace cursor order survives deletion and restart
---

## Problem

An insertion-order cursor outlives the registration at its boundary. Reconstructing
allocation from surviving records reuses deleted orders after restart, so an old
cursor can silently skip a later registration. The empty registry loses every
allocation witness.

The default Workspace also needs a durable identity after deletion. A separate
receipt can fail after registration. Retrying after a subsequent deletion
then silently creates a new registration. Matching by path can assign a
manual registration to this role.

## Decision

The [Workspace registry](../../../../crates/rsi-workspace/core/README.md)
commits each new registration with the allocation high-water mark and
display order. First use records one insertion position in that same batch.
The position identifies a single Local registration across rename, reorder
and restart. A missing registration at that position records deletion.

## Alternatives considered

Computing the next position from surviving registrations loses the boundary
when the highest entry disappears. A random cursor generation would invalidate
continuation after restart. Retaining deleted records would grow storage without
bound. A second receipt would need a transaction across domains. The registry
already has a stable position and a single commit slot.

## Consequences

Failed creation can leave a local gap. Default initialization holds the
mutation slot while the product checks Session eligibility and prepares its
directory. Ordinary reads continue from committed state. An older domain
lacks reliable first-use history. Rejecting it leaves the operator's files
intact and requires a new state directory under the
[pre-release cutover policy](../../../../crates/rsi-workspace/README.md).
