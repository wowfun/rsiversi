# rsi-node

Base capability family for bounded operator-configured native Node.js runtime
discovery and verification.

`rsi-node` contains no standard product, Agent, Jobs, program execution, or plugin-host
semantics. It owns only the shared [`rsi-node-runtime`](core/README.md)
configuration, strict environment allowlist, bounded startup probe, and
process-local `rsi.node.runtime` contract. Runtime worker processes continue to
be launched and confined by their consumers strictly through `Process` and
`Sandbox`.
