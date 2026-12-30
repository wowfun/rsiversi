# rsi-agent-repeat-tool-reminder

An ordinary Agent PostTool contribution detects consecutive exact calls and
adds source-attributed advice after their unchanged settled results. Configuration
is null or a closed object containing `thresholds` (default `[3, 5, 8]`), optional
`include` exact Tool names, and `exclude` exact Tool names. Thresholds contain
1–32 unique integers in 2–1,000,000; each name list contains at most 64 unique
Tool-protocol names. Invalid configuration fails before activation. Excluded
calls neither increment nor reset the tracked chain.

Identity covers the complete Tool name and JSON arguments. Recursive object
key order is ignored. Array order and exact arbitrary-precision numbers are
preserved. The callback borrows settled requests in model order, including
refusals and errors. Nested program calls neither count nor reset the chain.
One reference to the last tracked request and its count suffice. Repeated
calls beyond the last threshold give no further advice.

The [Executor](../executor/README.md) owns a fresh callback for the active
Turn and composition. A new Human input clears its chain before the next
Step. Agent, completion and plugin inputs leave it intact. A new Turn,
child, fork, recovery or replacement generation gets a fresh chain. The
framework publishes only emitted advice with this contribution's identity.
It leaves Tool results unchanged. History reads and replay never reenter
the callback. No signature, cursor or count is a Session Domain.
