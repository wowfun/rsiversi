---
name: One request identity per admitted Tool invocation
---

## Problem

A human review can suspend a Tool between preparation and dispatch. Approval,
the retained result and recovery must all refer to the same name and arguments.
Passing raw, mutable fields through every stage invites each stage to rebuild
the request to establish that relationship. A second digest of the original
fields cannot show what an independent policy actually approved.

## Decision

The [Tool protocol](../../../../crates/rsi-tools/protocol/README.md) owns an
immutable, process-local invocation. Admission computes its digest before
catalog resolution. Routing passes that value to the selected runtime, which
binds its own owner ID. The executor checks the returned identity against the
admission before review. A digest supplied by a policy after suspension is
compared independently before publishing intent.

## Alternatives considered

Trusting any syntactically valid retained identity would let an incorrect
provider bind the wrong request to a review. A cache keyed by mutable calls
would require invalidation, synchronization and a retention policy. Adding a
digest to the Portable call would make externally supplied evidence look like
an in-process validation result.

## Consequences

Provider implementations consume the same admitted type and raw Portable
calls keep their existing wire form. The executor and the prepared body need
independent ownership of the arguments for the durable intent and execution.
They can share the validity of a frozen request even when the provider has no
native continuation. Independent worker protocols and durable inputs keep
their own checks.
