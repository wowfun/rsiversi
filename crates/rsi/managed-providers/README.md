# rsi-managed-providers

A quota check freezes the selected deployment's endpoint and credential
reference at the requested desired revision. It shares discovery admission,
configuration authority, cancellation and the 30-second deadline. A provider
without an account adapter returns unsupported without credential lookup
or network traffic. The result never enters the deployment document.

Reading complete desired provider configurations requires the same configuration
grant as editing them. The public owner and API both retain the actual caller;
the Models catalog remains the separately readable inference-route projection.

Model discovery holds the configuration grant and a separate two-request
admission limit. It checks the caller's configuration authority before validating
endpoint semantics. Each request freezes endpoint and credential reference,
resolves the secret at the Host and performs a cancellable list operation. Paginated
providers follow their own cursor within the same aggregate byte and item
bounds. Redirects are disabled and the whole operation has a 30-second deadline. Concrete providers own URL
and response translation; candidates are bounded to 4,096 within 4 MiB.
Discovery returns no raw response body or secret and changes no durable state.
An explicit discovery input may carry a transient API key instead of resolving
the saved reference. It retains the same configuration authority, destination
policy, bounds and cancellation; it is never persisted or included in the
returned request identity or presentation snapshots.
Its configuration lease lasts until the request completes or is cancelled.
The lease shares one of eight configuration slots and a revocation drain fence;
it is not an exclusive writer lock. Discovery can occupy at most two slots.

A configuration grant is Host-operator authority to select provider destinations
and send a selected provider-owned credential there, including custom HTTP(S),
loopback and private-network endpoints. Discovery has the same destination trust
as managed inference configuration. It is not a restricted network-fetch grant:
the Host imposes no private-address blocklist or HTTPS-only policy. Operators
must grant it only to principals trusted with those credentials and destinations;
HTTP sends the bearer without transport encryption. Session/model read authority
does not confer this grant. Redirects remain disabled.
The declared ConfigurationAccess dependency follows Meta retirement ordering;
API registration retirement cancels discovery reads before draining them, and
owner cleanup cancels direct discovery calls before closing the child Profile.
Closed discovery admission reports `ShuttingDown`; only occupied open admission
reports `Capacity`. Provider rate limiting also reports `Capacity`; connection,
deadline, server and malformed-response failures report `Backend` with safe
diagnostics. Invalid requests and provider credential rejection report `Invalid`.
Shutdown remains `ShuttingDown`; no discovery failure is retried automatically.
Official-endpoint capacity metadata supplements only exact discovered model IDs;
custom endpoints never inherit those facts by model name alone.

Schema 3 stores one typed global document with the five provider kinds. The Domain rejects a prior version before decoding or rewriting its payload. The 1 MiB bound includes its Domain
accounting envelope; decoding validates deployment identities and credential
ownership once, before publication. A snapshot captures the committed
deployment list by shared ownership alongside its revision and convergence
state. New publications leave outstanding snapshots intact. The API encodes
the captured list after releasing the state lock.
The owning `persistence-contract.json` and `persistence` library tests retain
empty and configured schema-2 and schema-3 payloads, including ordered dynamic configuration
values. They check shape and exact serializer bytes without resolving credentials
or contacting providers. Concrete factories still own configuration semantics.
Known pre-commit storage
failures leave the desired revision unchanged and permit a later explicit edit.
Unknown commit outcomes fence storage: reads and further edits fail until Host
restart reloads durable truth. Storage failures use the shared
[Domain API projection](../../rsi-storage/domain/README.md).

This ordinary Host plugin owns form-managed AI deployment configuration. One
`rsi.managed-providers` Storage document holds a desired revision and at most 64
closed provider definitions within 1 MiB. Each definition selects one OpenAI, OpenAI-compatible, DeepSeek, Anthropic
or Gemini factory. Those factories own
configuration validation; arbitrary Profile text, factories, native artifacts and
secret values are not accepted. Credential references must belong to the selected
provider's existing owner identity; arbitrary credential owners are rejected.
A deployment name uses the AI identifier alphabet (printable ASCII without
whitespace). The Host puts it after `managed.` in a Profile entry with a
256-byte ID limit. This leaves 248 characters for the deployment name.

The standard Host and the managed child Host share the same provider factories.
Startup opens the deployment document even when empty. An empty document
already matches the initial routes at its saved revision and needs no child
Profile. The first nonempty configuration, restored or edited, must pass
preflight against the linked Replayable provider catalog before the writer
mounts an empty ScopedProfile with the parent's Language/Image registrars.
Edits complete preflight and any initial mount before durable publication.
The writer then applies the desired routes through the Profile's input
updater. Once mounted, that Profile owns subsequent generations through
retirement, including withdrawal of the last deployment.
The owner requires the enclosing Profile control publication, so the source
Profile completes its initial route publication before saved managed routes are
restored. Generic Host initial convergence can therefore return while this owner
is Pending; standard product startup waits for its Active Profile status.
Desired and successfully applied revisions remain separate through convergence,
rollback and uncertain replies. Provider activation failure remains a visible
configuration diagnostic so the management API can repair it. Malformed
durable configuration is rejected before provider activation.

One non-queued writer owns desired-revision CAS. The plugin retains admitted
writes through durable publication and convergence even if the caller disappears.
Every mutation also holds the shared configuration grant lease, including existing
Settings writes elsewhere. Retirement closes admission, drains writes, then closes
the child Profile. Provider request lifetimes remain with the existing routers.

An explicit [removal](../configuration-api/README.md#managed-models) resolves
the target and its provider-owned key from that exact desired revision.
The same writer guards publication, convergence and optional key cleanup.
Only a fully applied removal with no remaining managed reference to that
owner and slot can clear a stored key. Configuration credential changes to
the same address are excluded during cleanup. Removing an entry never
changes an environment fallback. A failed or uncertain cleanup is reported
separately and does not roll back the deployment document. A lost response
does not trigger an automatic retry.

[Model controls](../configuration-api/README.md#managed-models) are part
of the existing provider configuration. Provider preparation validates
model references and wire choices before publication. Changing a retry
policy or language path does not probe the endpoint or touch the key.

User-Profile deployments are not generated or edited here. The Models catalog
remains the authority for currently callable routes; a collision with a source-owned
deployment fails ordinary Profile convergence and preserves its source ownership.

Cache availability follows [Storage generation health and recovery](../../rsi-storage/core/README.md).
