---
name: Native workbench and runtime costs
---

## Problem

Shortcuts, live model output and transport buffers cross several workbench
owners. Costs paid on each keystroke or delta accumulate over a conversation.
The browser and Desktop also share code that can receive input from different
document and device contexts.

## Proposal

Port the shipped client interactions onto the native host and document APIs with
zero external runtime or identifier coupling. Let the owner of an external or
durable input perform admission once at its owning boundary, then trust typed
in-process values without repeated validation passes or fine-grained lock
amplification. Reuse admitted values and buffers until the operation finishes.
Keep session selection, focus, in-flight actions, multi-instance subagent tabs,
team coordination and plugin retirement observable across live updates.

Render trusted structured document previews (plain text, code, diffs, images,
spreadsheets, PDFs, OOXML and sanitized Markdown/MathML) directly in the main
document DOM to avoid spawning out-of-process iframe renderers, while keeping
untrusted HTML previews and executable third-party `sandbox_esm` surfaces inside
opaque-origin `CSP sandbox` frames (`/preview-local.html` and
`/plugin-sandbox.html`).

A release baseline exposes the fixed cost of the browser, WebView and automation
driver and distinguishes it from work the application owns. Keep raw
full-process-family observations in every report while evaluating the `>= 10x`
memory, `>= 10x` per-feature latency and `>= 50x` end-to-end latency gates
against application-owned cost after subtracting matching blank engine and
driver floors (`about:blank` Chromium, blank `WebKitGTK` or `WebView2` and blank
Electron shells, bare loopback `<iframe>` navigation, and no-op Playwright CDP
or WebDriver automation round trips). Count operations separately with the
[paired observation boundary](../../../../fixtures/rsi/parity-bench/ceremony-spec.md),
excluding black-box non-Node OS tool subprocesses (`git`, `rg`, `sh`) as
`out_of_scope` while flushing Node worker and child counts before exit.

Follow each interaction from intent through the owning protocol to the state
visible after a reconnect across the [paired surfaces](../../../../fixtures/rsi/parity-bench/README.md#release-evidence) at `<= 3%` exact RGB
and interaction-detail parity (excluding brand artwork, product name and
official cloud-account surfaces).

## Alternatives considered

Embedding the reference application would require another plugin runtime and a
translation layer for session state. Spawning an opaque-origin iframe for plain
text, code or image previews adds an entire out-of-process browser renderer per
preview. Measuring only the native kernel would exclude browser layout, IPC,
persistent data and the host process, whereas gating unadjusted WebView totals
charges application budgets for fixed browser-engine baselines before running
product code.

## Acceptance criteria

Compare both release products with the same inputs, device, browser and session
history across `Automatic`, `en` and `zh-CN` (`<= 3%` pixel and interaction
difference on every paired surface), per-operation counts (`native <= reference`
with zero `unknown` across all 8 categories and 10 lifecycles), engine-adjusted
latency (`>= 10x` per feature and `>= 50x` end-to-end), process-family memory
(`>= 10x` mean and peak reduction) and physical storage (`<=` reference fields
and allocated bytes with zero new SQLite tables or columns). Exercise
cancellation, slow readers and interrupted durable writes with the corresponding
owner before changing a transport or storage contract.

## Risks

Browser processes contribute a fixed cost to both products. File timestamps
can coincide across replacements. An optimization that drops witness data
needs an equivalent observable result for a caller recovering from failure.
