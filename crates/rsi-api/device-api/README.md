# rsi-api-device-api

The ordinary DeviceApiFactory publishes local-only register, list and revoke
operations over DeviceAdministration. It consumes the existing registry and
authentication owner; it neither opens Storage nor creates another device cache.
DeviceClient is a stateless typed proxy over an already negotiated local API.
Its methods remain asynchronous even though the provider's bounded list is an
in-process snapshot.

Register validates the existing 128-byte label contract and returns one token
with the device identity. Only its explicit wire DTO serializes the secret;
Debug remains redacted and ordinary list never contains tokens. Requests are
bounded to 1 KiB and responses to 32 KiB, covering the complete 64-device roster
even when every label byte requires JSON escaping. The client validates returned labels,
unique identities, the 64-device bound and token shape before exposing values.

Registration and revocation are owned mutations and are never automatically
replayed. If a registration reply is lost, registration may have succeeded but
its one-time token cannot be recovered. The operator can list and revoke the
unwanted device, then explicitly register another. Losing a revoke reply can be
resolved by listing or explicitly repeating that idempotent revocation. A remote
device cannot discover or invoke these operations, including to issue or revoke
another device's credential.

## Owner-approved browsers

When the deployment supplies its managed browser slot, device API v4 also
publishes `browser-pairing/{status,invite,decide,revoke}/1`. Only Local or
the current credential of that managed slot may manage pairing. Decisions
check the original credential before looking up an invitation. Sharing the
browser Session principal conveys no authority to approve or revoke.
The owner sees the active Web origins and non-owner device records from the
existing registry. Revocation uses the displayed device identity, never its
label. The managed owner cannot revoke itself through this interface.

An invitation belongs to one active listener. One outstanding code per
listener makes a mistyped attempt unambiguous. Another invitation cannot
replace a pending request. A six-digit code expires after three minutes or
five wrong attempts. The first successful claim consumes the code. The
applicant retains a private random 256-bit key and can retry a lost reply
using that key without extending the deadline. Both screens show a fresh
comparison number. The owner approves the exact request and number, or
cancels it. Neither displayed number grants access.

The first decision reserves publication before awaiting the registry.
The existing Device owner issues at most one credential for the invitation.
Only its applicant can recover the cookie during the original window,
even after the owner invites another browser on the same listener.
A replacement invitation never extends a previous delivery deadline.
Device lists are observations and can predate an approval. They never
invalidate a delivery. The HTTP listener checks the current credential
when issuing the cookie.
An admitted approval finishes even if the owner disconnects. After listener
retirement or timeout a lost approval can be reconciled in the device list.
Revocation remains effective even for previously approved exchanges.
Expiry, cancellation and exhausted attempts release unclaimed authority.
Invitation state is volatile and expires on access, without a polling task,
click log, additional verifier store or persisted guest secret.
