---
name: Session modes and response review
---

## Problem

Routing callable tools through a program can strand read-only turns. A model
can also request several tools together. Reviewing one after another would
let an early sibling run before the reviewer sees the whole response.

## Decision

[Session modes](../../../../crates/rsi/core/README.md) default to Agent Mode
and honor a saved choice. The [composition pin](../../../../crates/rsi-agent/composition-protocol/README.md)
builds one `EffectiveStepCatalog` for projection and response admission.
When Plan or a delegation excludes the coordinator, selected bindings are
directly callable within the same policy. An application reservation cannot
turn private bindings into independent tools.

[Node discovery](../../../../crates/rsi-node/core/README.md#automatic-discovery)
uses the Host startup search path on first Local use. The selected directory
and executable must remain outside every active workspace root and the
temporary home.
[Local sandbox mounts](../../../../crates/rsi-sandbox/local/README.md) follow
executable, installation and image identities. Ownership alone cannot grant
access to a directory under the system temporary root.

Tools classify [prepared effects](../../../../crates/rsi-tools/protocol/README.md#prepared-effects)
through `ToolPreparedEffect`. An unclassified effect requires review.
[Auto](../../../../crates/rsi-agent/auto-review/README.md) assesses the entire
response before execution. `ModelSupportContract` supplies the reviewer and
the provider profile supplies `ReviewCalibration`. Context preserves speaker
boundaries through compaction. The
[enforcement domain](../../../../crates/rsi-agent/session-protocol/README.md#response-reviews)
records an attempt before reviewer I/O and a decision before any start.
Current authority is still required. Disabling Auto narrows to Workspace
write or blocks starts, including on older generations.

## Alternatives considered

A tool-name allowlist misses changed implementations. A product-specific
reviewer dependency reverses ownership. A rolling plugin log can discard
the only replay evidence. Taking all directories owned by the process user
would expose unrelated temporary files.

## Consequences

A denial stops siblings. Reviewer failure can require one user decision for
the batch. Review adds model cost and latency. The dedicated domain refuses
new automatic starts at capacity. Pending and completed decisions cannot
authorize replay after a restart. The Session and store formats refuse
older data without migration.

Verification covers direct reads and refused writes under Plan, delegated
ceilings, workspace admission, batch refusal, withdrawal during a pending
choice, repeated compaction, cold recovery and storage exhaustion.
Filesystem and presentation checks can run without opening a new-format
store. Release acceptance additionally requires the protocol and persistence
checks, byte-preserving refusal in both directions and the
[paired Linux evidence](../../../../fixtures/rsi/parity-bench/README.md#release-evidence).
