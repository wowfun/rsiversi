# rsi-configuration-access

This ordinary Host plugin owns explicit configuration grants for registered
DeviceIds. Local callers retain configuration authority. An authenticated device
starts without a grant; Session and navigation operations remain independent.
Schema 2 of `rsi.configuration.grants` uses a typed revisioned global,
at most 64 devices and 64 KiB, routed to the configured backend. One writer owns
its revision CAS. The durable codec checks the device bound once at open; reads
share the immutable value. API revisions are canonical decimal strings.

The owning `persistence-contract.json` and `persistence` library tests retain
schema-2 empty and populated grant payloads, checking shape, field order and exact
serializer bytes. Older Domain versions require explicit reset or fresh state.

The Local-only grant API checks the requested ID against the device registry
before copying the grant document and persisting the new revision. Removal
also works after the device has left the registry. Revocation first closes
admission, then drains all admitted configuration mutations and durably removes
the grant before replying.
A browser authorization can observe the lifetime of its current grant without
holding a configuration slot open while the user decides. Closing admission
signals those observers immediately. A new grant never reopens an old observer.
Only a fresh admission can publish the resulting credential.

Local browser startup observes the typed revision before selecting a principal.
Under the same single writer, a registered device with a live grant at that
revision needs no mutation. A missing grant or one closed by a failed
revocation needs a successful publication. Explicit [grant API](../configuration-api/README.md)
mutations always advance the revision.

A failed revocation stays closed in this generation and reports the failure;
restart reads the durable state. Admitted writes are retained by the plugin
when their response waiter is dropped. Unknown outcomes must be reconciled with
the Local grant snapshot; callers never automatically replay mutations.

The Settings API holds a grant lease throughout each mutation.
Granted remote callers may edit `rsi.agent`, select an existing default
through `rsi.agent-presets` while preserving its roots, and edit
`rsi.client`, `rsi.retrieval` and `rsi.auxiliary-models`. Auxiliary task settings
select existing models and control generated titles. They do not change provider
credentials, the approval mode or the [protected deployment boundary](../auxiliary-models/README.md).
MCP servers require the separate configuration review and save operations.
Granted devices may change the `rsi.agent-loop` and `rsi.shell` limits.
The [live Agent settings](../core/README.md#live-agent-settings) belong to the Local owner. These limits confer no authority to run a
command, approve a Tool or change the Host executable or environment.
Clearing preset settings is Local-only because it can
change roots. For a field assignment on the preset namespace a device can set
only `default`. Other namespaces require a Local caller. Namespace validation, exact
registration identity and revision CAS still belong to Settings. Endpoint and
provider forms use the same grant admission when composed by their owning plugin.

The [preset API](../configuration-api/README.md) retains the grant in the
worker that owns the operation, including after the caller disconnects.
Authoring grants access to the catalog's writable user presets. A device
cannot select a filesystem root, change root trust or edit packaged sources.

There are eight non-queued configuration mutation slots across all callers and
one non-queued grant writer. Each device gate retains only its active lease count;
closing it rejects new leases before waiting. Device-authentication revocation
also rejects further admission through previously authenticated origins; it does
not undo already admitted operations. Retirement closes all admission and
drains retained grant writes and configuration leases. No secret is stored here.

The finite plugin-status read uses the same eight-slot ConfigurationAccess
admission and holds its lease through source observation. Ungranted or revoked
origins fail before the source runs. Grant revocation and owner retirement drain
these reads along with admitted configuration writes. Its response contains only
the closed redacted Configuration API projection; inspector.* remains Local.
The handler checks page bounds before calling the source and checks the
returned page against that request before serializing it for the caller.

The same plugin exposes redacted credential status and separately receipted
set/unset operations for the closed managed provider owner identities.
There is no remote resolve operation. One authenticated
[status read](../configuration-api/README.md) passes the validated list to
[Credentials](../../rsi-credentials/protocol/README.md) in one operation. Mutations require
the same trusted-origin grant lease. Secrets are bounded to 64 KiB and moved into
the existing zeroizing credential value; mutation errors never echo store text.
Environment-provided credentials may be replaced by a saved file entry. Each admitted credential write
is retained through completion independently of its response waiter. A successful
receipt confirms only that credential operation; provider apply and default-model
selection are separate operations. An uncertain store result is never replayed.
Direct provider credential writes and [managed deployment
cleanup](../managed-providers/README.md) reserve their exact owner and
slot while admitted. A competing write to that address returns
`Capacity`. Other addresses and status reads keep their normal admission.

A determinate credential store failure uses the credential API's closed domain
failure payload; invalid caller input remains `Invalid`. A writer lock timeout
reports `Capacity`: the write was not published and may be retried. Unknown
publication outcomes remain `OutcomeUnknown` and must be reconciled before any
new mutation. The domain payload preserves a known failure through the API's
mutation dispatcher, which treats an ordinary `Backend` error as uncertain.

`retained` keeps a granted operation's admission and capacity until its owned work
finishes, including after reply loss. Credential writes and MCP connection refresh
use this seam. [Connector management](../configuration-api/README.md#connector-management)
retains the same authority while staging credentials, committing private Settings
and converging connections. Device grants permit HTTP management only. No caller
can access `rsi.mcp` through the generic Settings API.

Directory listing and creation hold the same admission lease through their actual
filesystem worker, including after a caller timeout. This stronger grant is needed
for Host-wide path discovery; registering an already known workspace remains a
separate operation. Revocation waits for admitted filesystem syscalls to return.

The status query propagates storage failure instead of reporting an absent grant.
Cache availability follows [Storage generation health and recovery](../../rsi-storage/core/README.md).

Settings for subagent routing, history search and automated review require
the Local owner or the managed local Web slot with a live configuration
grant. Other granted devices cannot change these policies. A generic preset
replacement must preserve both root authority and Legacy visibility.
