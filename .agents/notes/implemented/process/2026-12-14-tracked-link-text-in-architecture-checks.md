---
name: Tracked link text in architecture checks
---

## Problem

A tracked link may point to a local directory excluded from version control.
Opening its target during source scanning makes a clean checkout fail on one
platform while a checkout storing the link as a text file passes. It can also
pull unrelated local content into a tracked-source decision.

## Decision

The [architecture check](../../../../crates/tools/rsi-xtask/README.md)
treats the link's spelling as the tracked source. This matches what Git records
and keeps the scan independent of whether the linked file or directory exists.
Removing the link itself removes its text from the working tree. Checking
the path with link metadata distinguishes those cases without following it.
Manifest ownership still follows in-repository source directories because it
needs to resolve actual Cargo paths.

## Alternatives considered

Skipping links altogether would allow a forbidden name in the tracked target
text. Exempting individual paths would leave other links dependent on local
files and require maintaining a list of exceptions.

## Consequences

A separately tracked target has its own scan under its own path. The link
alone supplies no evidence about untracked files, generated code or the
runtime contents of an external directory.
