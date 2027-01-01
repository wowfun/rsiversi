---
name: Native workbench and runtime costs
---

## Problem

Shortcuts, live model output and transport buffers cross several workbench
owners. Costs paid on each keystroke or delta accumulate over a conversation.
The browser and Desktop also share code that can receive input from different
document and device contexts.

## Decision

The workbench uses native Host and document APIs. Product state and identifiers
belong to the corresponding owner. The reference defines interactions. Native owners
admit external and durable inputs once. Consumers reuse typed values,
immutable handles and buffers over their actual lifetimes. A change to a
trusted handle, a selection or a grant can require a fresh decision.

The caller can retain a Tool intent while the provider executes it. Both
hold the same [admitted arguments](../../../../crates/rsi-tools/protocol/README.md).
A Tool can decode its own input directly from that value.

Live updates preserve selection, focus, pending actions, distinct subagent
tabs and plugin lifetimes. [Document viewers](../../../../apps/web/docs/renderers.md)
render structured and sanitized previews in the main document. HTML,
legacy XLS and executable third-party modules need separate opaque origins.
This keeps the extra renderer cost at the trust boundary.

The [paired suite](../../../../fixtures/rsi/parity-bench/README.md#release-evidence)
uses matching inputs, device, browser and history. It retains raw process-family
measurements alongside costs adjusted for the browser engine, navigation
and automation driver. Operation counts use the
[observation boundary](../../../../fixtures/rsi/parity-bench/ceremony-spec.md)
with child and worker reports. Black-box OS tools stay outside observation.
The reference and native releases must have comparable coverage.

## Alternatives considered

Embedding the reference application would require another plugin runtime and a
translation layer for session state. Spawning an opaque-origin iframe for plain
text, code or image previews adds an entire out-of-process browser renderer per
preview. Measuring only the native kernel would exclude browser layout, IPC,
persistent data and the host process, whereas gating unadjusted WebView totals
charges application budgets for fixed browser-engine baselines before running
product code.

Giving each Tool its own mutable argument tree copies every nested value
before policy can even refuse a call. A borrowed reference alone cannot
outlive an orchestrator that stops waiting for settlement.

## Consequences

The [Linux full suite](../../../../fixtures/rsi/parity-bench/README.md#release-evidence)
gates interaction and RGB agreement in Automatic, English and Simplified
Chinese. Each full view and each component must meet the pixel threshold.
Operation counts, latency, memory and physical storage also have independent
gates. A faster path cannot offset an inaccessible control, an unknown
count or an unstable baseline. A change to the measurement method requires
new paired evidence.

Sharing the tree adds a small allocation even for an empty object. A
consumer that changes its input must take independent ownership. Reading a
durable record establishes a fresh admission.

Changing a transport or store requires checks for cancellation, slow readers
and interrupted writes. Equal file timestamps can conceal replacement.
Removing a durable witness requires an equivalent observable result for a
caller recovering from failure.
