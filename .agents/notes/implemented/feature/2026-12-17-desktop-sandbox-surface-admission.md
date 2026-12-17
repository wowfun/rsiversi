---
name: Desktop sandbox surface admission
---

## Problem

One Host can supply Web and Desktop clients. A Host flag cannot determine
which client will display an accepted surface. Suppressing the surface also
prevents a Web client from receiving it.

## Decision

This supersedes the Desktop disable gate in the
[opaque-origin frame decision](2026-12-03-opaque-origin-plugin-sandbox-frame.md).
Both clients use the same [renderer boundary](../../../../apps/web/docs/renderers.md#opaque-origin-plugin-sandboxhtml-execution-frames).
[Desktop](../../../../apps/desktop/README.md) restricts privileged calls to
its top document. A child frame receives only approved operations through
the parent.

## Alternatives considered

Checking the client type before mounting would leave two sets of lifecycle
and revocation behavior. Withholding the bridge token and rejecting child
documents protects native operations even if a frame is created elsewhere.

## Consequences

The [packaged Desktop tests](../../../../fixtures/rsi/desktop-product/README.md)
exercise child-frame bridge refusal, removal on approval loss and focus
restoration. The parent and frame still share a renderer thread. A synchronous
loop can delay frame teardown.
