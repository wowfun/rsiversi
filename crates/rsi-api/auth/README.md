# rsi-api-auth

The native device authentication plugin publishes separate verification and local
administration capabilities. It requires an explicit Storage backend and an
EndpointId supplied by the deployment owner. Storage schema 2 uses a typed
global in `rsi.api.devices`; its codec validates durable inputs once. The public
embedding constructor accepts the Domain facility and backend route, so callers
do not duplicate the private persistence declaration. One bounded global retains
the deployment identity and up to 64 device token verifiers; labels are at most
128 UTF-8 bytes. Loaded records reject unknown fields, duplicate identities or
hashes, invalid labels, and a mismatched deployment identity. A missing global
starts empty in memory with the owner's EndpointId. The first successful
registration persists the identity with the device. Revoking the last device
keeps that stored identity, and reopening always checks it.

`persistence-contract.json` binds this owner to its immutable schema-2 payload
corpus. It covers empty, managed, retired and ordinary device records using
synthetic verifier hashes, never credentials. The `persistence` library tests
check structural shape, actual serializer bytes and current codec replay.

The existing SHA-256 verifier stays in canonical hexadecimal form inline.
Its format and domain separation are independent of the transport.
On registration the owner validates the supplied label and slot. With the
commit lock held, capacity, slot conditions and credential matches use the
current snapshot. Failed conditions do not construct a replacement document.
Only a new ID or verifier needs collision checks against existing entries.
Publication builds the replacement in registration order from the unchanged
prefix and suffix. The existing snapshot stays readable until commit.
Loading a stored document still validates every field and cross-record invariant.

Mutations serialize through one commit owner. Once admitted to that owner, the
explicit executor completes durable publication and updates authentication state
even if the requesting waiter disappears. Revocation cancels live authentication
leases only after the write succeeds. Shutdown fences new calls, drains a commit
already in progress and revokes escaped read/stream leases. The provider never
logs, serializes or persists plaintext tokens. Its public embedding constructor
requires the same exclusive writer guaranteed by the deployment lease.
Factory cleanup acquires Domain-closing responsibility only after both Local
capabilities are published. A failed duplicate activation must not close the
Domain shared by the already-active registry.

Run `cargo test -p rsi-api-auth --all-targets` for persistence, failure and
revocation scenarios with an injected isolated Storage domain. Native credentials,
HTTP authentication, TLS and browser cookies have separate adapter verification.

Local administration can rotate a managed device by a bounded stable slot key.
The slot is persisted with the verifier, so rotation preserves DeviceId across
restarts and cancels prior credential leases only after publication. It shares
the ordinary device capacity and commit owner. Explicit device revocation removes the slot; a
later explicit local rotation creates a new identity. Labels do not identify
managed slots. No managed-device operation is exported to remote callers.

Local rollback can retire an exact issued credential. The comparison and publication
share the registry commit owner; a later rotation of the same DeviceId survives
cleanup of an older failed launch. This operation is not exported remotely.

Failed-launch cleanup retires a matching managed credential without deleting its
slot or DeviceId. A retired verifier cannot authenticate; retirement survives
restart and the next explicit rotation reuses the same principal. Exact cleanup
of an unmanaged credential still deletes its record. Explicit `revoke(id)` deletes
either kind, including a retired managed slot. Failure to persist retirement leaves
the previous credential and leases intact. Retired managed slots still count toward
the 64-device bound and remain visible to local administration.

The [local administration queries](../protocol/README.md) read one admitted
generation. Membership checks borrow registered IDs directly. Slot lookup and
filtered directory reads copy only the requested public fields. The credential
lease set does not establish membership.

Cache availability follows [Storage generation health and recovery](../../rsi-storage/core/README.md).
