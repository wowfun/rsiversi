# rsi-settings

This ordinary plugin owns the active Settings namespace registry. It accepts one
[provider-validated document](../protocol/README.md) before publication,
validates every namespace
at registration, and resolves objects recursively in `defaults -> base -> user`
order while arrays and scalar values replace as complete values.
Registration admits defaults and base under the section byte limit.
An empty object base over object defaults contributes no fields. Its
exact shape establishes its two-byte bound, so the declaration can omit it.
An empty object over scalar or array defaults still replaces them.
The resolved value shares a single admitted section when upper layers replace
all inherited content or add no object properties. Distinct merges use the
[section size bound](../protocol/README.md) after applying both layers.
The namespace validator still runs on the resolved value, including for
field assignments and [field resets](../protocol/README.md). A reset removes all named
properties in the same user section transaction.
Registration runs the namespace validator once per proposed value, outside the
registry mutex. Writes and recovered publications use the immutable declaration
of the registration that admitted them. Raw sections in the registry have
already passed the section limit. Registration rechecks namespace availability
and its raw snapshot. A raw
value changed by a concurrent namespace generation returns `StaleRegistration`.
Revision exhaustion is rejected before durable write admission.
A read captures the registration identity and revision with its immutable
resolved or raw section under one registry lock. Copying caller-owned JSON
and computing presentation fields happen after unlocking. Only a pending
publication requires write ownership and a provider read. Local descriptions
share validated metadata across edits.
Reads, observers and commit
receipts share the immutable registration identity and resolved section, so producing a snapshot under the lock
does not copy its contents.

The registry creates one [boolean watch](../protocol/README.md) per observed
flag. It publishes a transition alongside the resolved section in the same
critical section. Reconciliation can reactivate the flag after an uncertain
write. No activation or change history enters the provider document.

Validation and definite prepublication failures leave the value and revision
unchanged. An uncertain publication returns `OutcomeUnknown` and marks only its
namespace for reconciliation. While holding write ownership, the service makes
one provider read, bounded to five seconds, and validates the observed section
against the namespace spec. Success replaces that section and advances its
reserved revision even when the value is unchanged. This observation does not
turn the original failure into a durability receipt. Failed reconciliation
leaves synchronous reads and writes returning `RecoveryRequired`.
An explicit asynchronous read or description makes one further attempt. Other namespaces remain
usable. Recovery markers survive registration retirement; an unregistered read
may repair the raw cache but still returns `UnknownNamespace`. Registration must
wait for recovery; asynchronous registration may perform that recovery first.
Once a durable write begins, a service-owned operation completes its
live-state publication even if the requesting future is dropped. A successful
write publishes the same resolved value that passed the namespace validator. The complete
raw document is the sole retained raw-section authority and is updated with the
same commit. CAS captures it after checking registration identity; later registration cannot
reload stale activation-time state. Dropping a registration lease makes all
escaped scopes stale and defers namespace handoff until any in-flight commit
has converged. One guard owns the registration and write permit. A successful
publication updates the raw section, snapshot and revision and releases the
registration in one registry critical section. Cancellation before the provider
starts releases the registration without marking recovery. A provider panic or
task cancellation during publication fences the namespace for reconciliation
before the next write can enter.
Final namespace destruction runs outside the registry lock, both on immediate
withdrawal and after a retained commit converges. Validators may own dependent leases.
Meta withdrawal removes service discovery and does not revoke an escaped typed
registry handle. Namespace leases still own scope validity and handoff as above;
this follows Meta's [local-service lifetime](../../rsi-meta/core/README.md).

The same plugin publishes asynchronous `SettingsAccess` for explicit client
namespace projections. Registration allocates a fresh opaque scope identity;
snapshots carry it alongside their revision. Versioned writes compare identity
within the namespace lookup without copying a resolved value, then retain that scope's generation fence
through validation and durable commit. Re-registration and service restart
cannot reuse an earlier client's revision-zero authority.

The namespace owner supplies validated descriptive metadata at registration.
Discovery omits retiring entries, private registrations and unregistered
provider sections. A lexical page stops after one visible lookahead name.
Descriptions capture the version, resolved value, raw section and metadata
together. Provider writability is advisory and queried outside the registry
lock. Every edit checks it independently. Discovery neither acquires a
registration lease nor changes a revision.

Registration reads the existing section without writing it. If validation fails,
the namespace stays unpublished and the raw section remains untouched. Only
explicit edits to an active registration can change a section.
