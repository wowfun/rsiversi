# rsi-ai architecture

## Ownership

`rsi-ai-protocol` owns provider-neutral Language and Image meaning, including
exact model identity, validated requests, normalized streams, prepared-call
snapshots, dispatch evidence, and finite retry facts. `rsi-ai-provider` owns
provider-author adapter seams. `rsi-ai` and `rsi-ai-image` own the independent
Language and Image routers. Concrete provider plugins translate to their
private wire through `rsi-ai-transport` and register exact deployments with one
or both routers. The ordinary [Portable provider](../portable/README.md) instead
translates the versioned native business protocol through an explicitly injected
Portable capability, using those same registrars and publication gate. It does
not add a privileged Meta adapter.

Credential resolution belongs to `rsi-credentials`; media bytes belong to
`rsi-media`; Tool schemas belong to `rsi-tools-protocol`. There is no AI-owned
credential manager, Meta bridge, ambient provider registry, model alias, or
fallback route.

## Ordinary plugins

Routers publish `LanguageCallContract` and `ImageCallContract` as Local
services. The Language router also publishes the read-only
`LanguageModelsContract` from the same route registry. Provider plugins require the registrar contracts they enable and the
Base contracts needed by their adapters. Their registrations are bound to the
provider Fiber generation. Removing or replacing that Fiber withdraws the
registrations after generation-local prepared calls drain.
Withdrawal removes only the matching registration identity under the registry
lock, then releases the provider outside it. Adapter destruction may withdraw
other provider leases from the same router.

This topology uses the public `rsi-meta` Context/Fiber dependency semantics;
provider packages do not invent a parallel lifecycle or serialize in-process
calls through a private service bridge.

## Prepare and Start

Every call has an explicit two-stage effect boundary:

```text
describe(exact model) -> generation-pinned capability facts
compatibility(validated request) -> provider support check, no external I/O
prepare(validated request) -> redacted snapshot, no provider I/O
durable intent/start commit when required
start(consuming prepared value) -> exactly one provider attempt
```

The router owns the snapshot and rejects a provider adapter that changes it
during Prepare or in a later deferred checkpoint/batch. The snapshot freezes deployment, provider family, protocol, transport,
endpoint fingerprint, config generation, redacted credential source, call ID
and bounded retry policy. A provider attempt never retries
itself. A durable orchestrator may retry only after persisting failure evidence,
only when policy admits the error kind or exact provider code and the dispatch
scope. The default requires
proven non-dispatch. An explicit language-regeneration policy may permit
uncertain pure generation, retaining the original dispatch evidence and possible
duplicate-charge risk; it grants no permission to repeat external tools.
Routers run the selected adapter's compatibility check before credential or
media-service access, then freeze those dependencies only for an admitted
request.
The adapter receives the immutable semantic request. The router uses its
generation-local call ID for direct and deferred preparation.

Provider-managed deferred Language work is separate. Submit, poll, resume, and
cancel each perform at most one request. Each resumed batch pairs normalized
events with the monotonic checkpoint that follows them, allowing an owner to
commit both atomically. A remote terminal status and a consumed terminal event
cursor are independent facts: polling may observe completion before any output
event has been resumed, so a checkpoint remains resumable until its event
stream terminal has been durably paired with a batch. Provider-private parser
state is a versioned durable format: a semantic layout change increments its
namespace-local version, and restore rejects every other version rather than
guessing a migration.
Restore also requires every frozen route fact, including retry policy, to match
the active provider generation. It intentionally supplies no submission-time
Media resolver: the remote operation has already consumed its original request,
and a checkpoint contains neither media descriptors nor authority to reconstruct
that request.

## Model discovery

Exact-route description returns the committed provider generation, redacted
endpoint/protocol identity and LanguageProfile together. The invocation router
and read-only model catalog use the same value. Provider adapters still declare
only their semantic profile; the router supplies registration identity. Consumers
can compare the current description with a prepared snapshot without credentials
or provider I/O, including after a Host restart that reused a numeric generation.

Model discovery is an independent provider operation. Concrete providers own
bounded model-list URL and JSON translation, returning provider-neutral candidate
metadata without preparing inference or registering Language routes. The caller
owns authorization, credential resolution and the request lifetime. Standard RSI
exposes these helpers through its separately authorized
[configuration API](../../rsi/configuration-api/README.md). Discovery does not
establish inference or Tool compatibility; invocation still follows Prepare/Start.

## Streams and media

Language output is indexed start/delta/end content followed by exactly one
Finished or Failed event. Image output uses bounded ordered chunks and a
terminal event. Callers drain every event through the corresponding assembler
and check its final result. A caller retaining only bounded visible text can
use the same [language stream validator](../protocol/README.md) directly.
It must finish validation at EOF and require a normal stop before publishing
the text. A durable owner that persists deferred checkpoints must bind each
checkpoint to its exact prepared-call snapshot and route generation.

Requests carry locator-free media descriptors for untrusted provider input.
Routers sum unique declared media bytes and reject a request above the 256 MiB
resident budget during Prepare, before credential, Media, or adapter I/O.
Start-time resolution acquires the prepared call's complete request weight in
one operation, then verifies the declared length and SHA-256 before provider
translation. It never retains one descriptor's budget while waiting for the
rest of the same call. Pending admission is single-flight only while at least
one descriptor waiter owns it; cancelling the last waiter withdraws that queue
position, while successful admission follows the resolved-media cache. Provider URL
fetching is not part of the contract. Durable `MediaRef` values have the
canonical PNG MIME owned by `rsi-media`; descriptors and refs are different
roles rather than interchangeable MIME claims. Tool execution and durable
session projection belong to their own packages.
