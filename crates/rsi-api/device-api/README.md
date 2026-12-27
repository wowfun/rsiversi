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

When the deployment supplies its managed browser slot, device API v6 also
publishes `browser-pairing/{observe,invite,decide,revoke}/1`. Only Local or
the current credential of that managed slot may manage pairing. Decisions
check the original credential before looking up an invitation. Sharing the
browser Session principal conveys no authority to approve or revoke.
The owner sees the active Web origins and non-owner device records from the
existing registry. Revocation uses the displayed device identity, never its
label. The managed owner cannot revoke itself through this interface.

A listener can simultaneously host one owner invitation and up to four
anonymous requests. Every applicant supplies a fresh private 256-bit key,
kept in the requesting page. A repeated request with the same key recovers
the original result without extending the three-minute deadline. Each listener
admits one new anonymous request per second and retains at most four within
that window, including terminal results. Approval, cancellation, status and
the owner invitation remain available when this limit is reached.

An owner selects the listener and creates a QR invitation in one click.
The QR and clipboard use the listener origin followed by `/#rsi-pair=` and
the six-digit waiting code. Following it prefills a claim. The first correct
claim consumes the code and both screens show a fresh six-digit comparison.
Five wrong attempts exhaust the invitation. Another invitation cannot replace
a pending request. The link carries no launch ticket, applicant key or device
credential.

A browser without a link can instead request pairing directly. The listener
generates an eight-character comparison code shown on both screens. The
owner can reject a request or explicitly approve its exact identity and
comparison code. Neither workflow grants access from the code or link alone.
The HTTP adapter supplies coarse browser family and platform for the automatic
device label. This display information conveys no authority and raw headers
never enter the registry.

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

Observation accepts JSON null. One owner subscription yields an initial snapshot
then the latest visible state on invitation transitions, listener changes,
expiry and first or last authenticated browser connection for a guest device.
Writes acknowledge completion without returning another snapshot. A repeated
guest status read does not wake the owner. Manual refresh resubscribes, also
picking up out-of-band registry changes. Admission and credential retirement
govern this read for its entire lifetime.

The existing Device registry owns enrollment and revocation. Browser presence
belongs to the active mux connection. The first connection for an identity
supplies optional browser family and major version, platform, form factor,
transport and the start time of continuous presence. Overlapping tabs share a
single row. The last disconnection discards its display fields. Absence means
no active browser connection, with no inference about other API transports.
The directory omits the owner and exposes neither addresses of clients nor raw
headers. No display field establishes identity, authorization or recognition.
