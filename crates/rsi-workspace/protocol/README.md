# rsi-workspace-protocol

Registrations may carry a custom display name, their creation time and the time
of their latest display-name change in Unix milliseconds. The latter is absent
until the first rename. Reads and unchanged names preserve both times. An
absent name uses the path and an absent creation time remains unknown.
Names are trimmed, nonempty UTF-8 strings of at most 256 bytes without control
characters. Display titles may repeat. The default is the final directory
component or the root path itself. New native registrations record creation time.

An update can name a new display title, a complete ordered folder list, or
both. Omitted fields retain their current values. Repeating the visible name
or canonical folder list does no write. A changed title sets its timestamp.
A folder change increments `environment_revision` exactly once. A single
commit publishes both changes under the existing registration identity,
execution location, creation time and order. Authorization and folder
resolution use that location. Failure leaves both fields unchanged.

The first of one to sixteen distinct canonical directories is the main
directory. Another registration cannot already own that main coordinate.
The remaining directories are ordered `extra_paths`. The folder check
returns one status per supplied path in order, without changing the registry.
An unavailable execution provider remains an error. Folder checks create
no subscriptions or durable state.

Registrations carry mandatory validated execution coordinates. `WorkspaceId`
identifies one registration lifetime. It is opaque and independent of the
path. Local clones share the validated text, including in order and page
results. Its wire representation is a lowercase hexadecimal string.
Deleting and re-registering the same directory creates a new identity, so an old
identity cannot address the replacement. Exact `get` reads by registration ID;
`find` reads by `WorkspaceKey` and returns an optional current registration.
Both operations authorize the record's location without filesystem access.
For a native operation targeting a registration, `WorkspaceIngress::admit_use`
checks the authenticated caller at its current execution location and returns
only an opaque guard. The caller retains that guard through settlement.
No path, connection or transferable execution authority is returned.

After durable deletion the native registry notifies the mounted registration
cleanup service by retired ID. Repeating the deletion may finish outstanding
cleanup. The consumer owns its records and reconciles removed IDs when it mounts.

`WorkspaceKey` is derived only by this owner from validated execution
coordinates. Local identity uses its normalized absolute path bytes; SSH identity
uses a distinct `ssh` domain prefix, stable target identity and target path. Since
a Local path is absolute, it cannot occupy the SSH-prefixed input namespace.
No consumer hashes paths or interprets an SSH path on the Service filesystem.
History and review scopes use this coordinate key; they do not manufacture a
registration identity. Neither kind of identity grants filesystem access.

This library owns validated Workspace identities, exact registration reads and
bounded insertion-order pages. It contains no native filesystem or storage
implementation. A returned path names a directory on the registry's host; it is
not authority to open a directory on the caller's device. Unknown identities
are typed errors. Listing cursors remain usable after deleting a registration.

Workspace paths are UTF-8 and bounded to 16 KiB before registration or durable
loading. Adapter responses validate record identity/path bounds, unique page
identities, requested count and advancing continuation before retention. A path
in a remote response remains opaque host data; client-native path syntax does
not validate another host's filesystem.

The separate order seed contains complete membership from one registry snapshot,
sorted by identity, with at most 1,024 records and 128 KiB of encoded JSON. An
over-limit registry returns `TooLarge`, never a partial seed. Device ordering must
preserve its saved order and pause reconciliation in that case; ordinary pages
remain available. Page completion is not evidence of complete membership.
Construction and validation measure the same encoded envelope; validation borrows
the supplied records without constructing a second membership snapshot.

Remote proxies preserve API failures in `WorkspaceError::Api`, including unknown
mutation outcomes. A failed reply is not proof that registration or deletion did
not happen. The caller reconciles through exact registry identity and reads; the
proxy does not replay mutations or reinterpret API failures as storage failures.

The registry also owns a shared display order, independent of insertion-order
pagination and browser-local view preferences. New registrations lead this order.
`insert_before` moves one visible registration before a visible anchor, or to the
end when the anchor is absent, and returns the committed visible order. Both
identities must exist and admit the caller. Self-anchored and already-positioned
moves perform no durable write and publish no revision. Concurrent moves apply to
the latest committed order. Accepted moves survive loss of their waiter and
retirement drains them. Rename, filesystem activity and Session activity never
change display order. Deleting and recreating the same path creates a new position.
The display-order response contains only unique identities, bounded by the
registry's 16,384-registration capacity; it copies no Workspace records or history.

`WorkspaceKey::from_canonical_path` is an explicitly Local convenience for callers
that already own a native canonical directory. Cross-location consumers derive
the coordinate key through `WorkspaceKey::from_coordinates`.

The authenticated native ingress initializes a Local default at most once.
The product supplies a Session check and an optional directory. The registry
decides eligibility across all locations, including registrations hidden from
the caller. A manual registration never becomes the default by path equality.
After initialization, a retry under Local admission returns the current
record or absence without consulting the directory or Session policy.
During initialization `WorkspaceError::Storage` carries a known preparation
failure. Losing the commit task returns `WorkspaceError::Api` with
`OutcomeUnknown`, as does an uncertain storage commit.

The native ingress can expose a process-local directory revision. Publishing, renaming, deleting or moving a registration changes the revision. Reusing an existing record or an unchanged display position leaves it unchanged.
Caller-bound location grant invalidations are independent of registration changes.
Subscribe to both before reading a baseline. Neither stream conveys a
registration, a grant or authority to open a directory.

Local folder checks report the canonical folders inside the installation
directory in selection order. Registration and folder changes require
that exact ordered list as explicit consent. Each mutation resolves the
submitted folders again. A mismatch reports the current list without
committing. Consent is neither retained nor shared across callers.
SSH coordinates never undergo a host installation check.
