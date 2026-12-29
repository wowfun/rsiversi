# rsi-approval-protocol

Prepared-review working directories use the
[host-path grammar](../../rsi-workspace/path/README.md), independently of the
reviewer's platform. Reviewing a path grants no filesystem authority.

`ApprovalRequest` admits its fields at construction or deserialization. The
bounded JSON writer measures the arguments and the surrounding request
separately so neither needs to be encoded twice, even at the argument limit.
Clones share the immutable request, including
prepared arguments. Answerers and live observers borrow those fields.
`ApprovalRequest::encoded_len` gives the same exact byte count to each aggregate
admission without encoding another payload.

This package owns minimal approval requests, their typed Session/Turn/effect
subject, decisions, non-secret provenance, answerer registration, and resolver
contracts. It contains no UI, stdin, durable facts, policy engine, tool
registry, or Runtime. Local registrar calls require the caller's narrow Meta
registration credential; they do not borrow Portable invocation authority.
The protocol-owned `MAXIMUM_APPROVAL_ANSWERERS` bounds live registrations. The subject lets a product-level live broker
route one request without making the Approval family own Agent durability.

Requests and outcomes enforce field bounds during deserialization. A live
answerer can return an outcome directly, so the resolver checks it before use.

An optional review describes the exact prepared effect with at most 4 MiB
of compact JSON Tool arguments, absolute working directory, one of the requested modes `read-only`,
`workspace-write`, or `danger-full-access`, and canonical request SHA-256. The consumer freezes preparation before asking and executes that same
prepared call after permission. The review is evidence of requested policy;
actual enforcement remains part of the Tool result.

`AllowOnce` and `Deny` settle exactly this request. Its live
[Host deadline and hold](../../rsi/service-host/README.md) are outside the
prepared effect. A decision cannot create a permission rule or change a
Session's approval policy.

`can_remember` is an optional presentation hint for a prepared Tool whose
scope the current Session can remember. The Executor sets it only within
the existing sandbox, with a local directory or an exact execution binding.
It grants no command authority. The [permission editor](../../rsi-agent/permission/README.md)
independently admits every change.

The Tool registry owns the [request digest encoding](../../rsi-tools/core/README.md).
The digest binds Tool name and arguments. The executor separately freezes cwd
and sandbox from its immutable Session Header and resolved Turn policy; they
are displayed alongside the digest and are not additional digest inputs.

When a live execution lease is present, review also carries its separately typed
execution binding: Host epoch, location, target revision, provider generation,
connection epoch and lease generation, plus workspace and optional prepared-plan
sequence. The sequence is present for process-producing Tools. This metadata
cannot recreate authority. It prevents equal Tool arguments or equal path strings
on different machines from being represented as the same prepared execution.
