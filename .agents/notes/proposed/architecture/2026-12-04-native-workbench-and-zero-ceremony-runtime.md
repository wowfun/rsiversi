---
name: Native workbench and runtime costs
---

## Problem

Shortcuts, live model output and transport buffers cross several workbench
owners. Costs paid on each keystroke or delta accumulate over a conversation.
The browser and Desktop also share code that can receive input from different
document and device contexts.

## Proposal

Port the shipped client interactions onto the native host and document APIs.
Let the owner of an external input perform admission once. Reuse admitted
values and buffers until the operation finishes. Keep session selection,
focus, in-flight actions and plugin retirement observable across live updates.

## Alternatives considered

Embedding the reference application would require another plugin runtime and a
translation layer for session state. Measuring only the native kernel would
exclude browser layout, IPC, persistent data and the host process.

## Acceptance criteria

Compare both release products with the same inputs, device, browser and
session history. Record rendered and interactive behavior in both languages,
per-operation counts, latency, process-family memory and physical storage.
Exercise cancellation, slow readers and interrupted durable writes with the
corresponding owner before changing a transport or storage contract.

## Risks

Browser processes contribute a fixed cost to both products. File timestamps
can coincide across replacements. An optimization that drops witness data
needs an equivalent observable result for a caller recovering from failure.
