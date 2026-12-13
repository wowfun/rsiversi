---
name: Historical Tool results follow the original invocation
---

## Problem

Human-readable Tool content and the canonical program value can differ.
After a catalog change a declaration with the same Tool name can have a
different schema. A technical view of an older result needs the original
declaration, without replaying the Tool or extending the lifetime of a plugin.

## Decision

The [attached Session](../../../../crates/rsi/session-protocol/README.md)
resolves the intent and result together. The visible timeline carries the
intent sequence across page splits so an explicit disclosure can address
both Facts. The Session reads the historical generation at that cut and
returns a bounded literal preview even if the contract cannot be interpreted.
The controller action and the authenticated Web operation use the same
finite call. The native handle reads bounded pages directly. It retains only
the latest applicable output snapshot while scanning.

## Alternatives considered

An observation subscription also follows unrelated Facts and reserves a
live observer for a finite query. Using the current catalog can mislabel
an old result. Copying output schemas
or rendered cards into the timeline increases storage and couples history to
a renderer. Replaying controls in the browser would ship unrelated Session
data to answer a single question.

## Consequences

Ordinary conversation opens need one extra sequence per Tool intent and
no added request. The explicit detail read can incur historical control
replay. A result with no loaded intent stays readable through its ordinary
disclosure until the matching page arrives.
