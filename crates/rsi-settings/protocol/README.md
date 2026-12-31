# rsi-settings-protocol

This package owns the runtime-independent Settings provider and consumer
contracts. Values are bounded JSON; schema validation is a caller-supplied
safe-Rust function and namespace revisions protect writes from stale clients.

Consumers may request an exact active namespace scope. Lookup does not register
a namespace or reveal unregistered raw document sections. A returned scope keeps
its original registration identity: retirement makes it stale even if a new
owner registers the same name. Reads and CAS writes share the owner's validator
and last committed value. Snapshots retain the immutable resolved section at
the returned revision. A consumer that needs mutable JSON takes an owned copy
without changing other snapshots or the registry.

Revision observations can coalesce multiple edits. Work requiring continuous
permission from a named boolean flag can use `SettingsScope::watch_flag`.
Each receiver observes only transitions of the flag. A receiver that witnessed
true loses its authority on a change or closure, even when the next read sees
true again. Missing flags and uncertain publications count as disabled until
a committed, resolved value enables them. This includes a watch opened while
a write awaits reconciliation. Retirement closes the watch. Consumers
release borrowed values before calling other services or waiting.

A `SettingsSection` owns one immutable JSON value. Construction and decoding
admit its encoded size once. A recursive object overlay can reuse the sum of
its inputs’ encoded sizes as an upper bound. Replacements and duplicate
keys can make the final object smaller. The overlay keeps first-seen key
order and copies only the winning value of each replaced field. When the
sum exceeds the section limit, the fully merged value decides admission.
The size bound is private to the shared value and participates in neither
equality nor serialization. Documents and provider CAS share these sections
across task boundaries, with structural JSON equality for conflict checks.
The durable representation is still the value itself. Providers validate
namespace keys on admission. A provider which opens its document on activation
can transfer that validated value once to the first registry through
`initial_document`. Other providers load on demand. Further registry
activations, explicit loads, conflict retries and recovery read current
state. A provider write or explicit load retires an unused initial value.
The registry owns namespace-specific validation of resolved values.

A file-backed provider may expose a Host-only `SettingsFile` through its
existing Local contract. Presence advertises the native edit action without
I/O or a second service registration. A trusted opener can
prepare that one document on a blocking worker. It cannot choose a path,
inspect the raw registry or modify a namespace through this capability. Its
result stays on the Host. Remote Settings clients have no file capability.

Provider CAS acknowledges that the exact proposed section was persisted.
Removing the section and storing a JSON null are distinct operations.

A scope can wait for its revision to change. An initial read returns the
current revision. A waiter observes a newer commit, a required recovery, or
registration retirement. Repeated changes may coalesce before the consumer
reads the resolved value.

A field assignment updates the current raw user section or one named object
within it in one revision. The optional `parent` is a literal property name.
An absent target starts empty. Each supplied field replaces that whole
property, including an explicit JSON null. Omitted fields retain their layer.
An existing non-object target rejects the assignment.
A reset names one or more literal top-level fields and removes their
user overrides in one revision. Validate the resulting section once so
related fields can return to inheritance together. Repeated names and
already absent fields have the same effect as a single removal.
An empty result removes the section. Other overrides stay untouched.
Dots in field names do not imply paths.

The package contains no files, environment access, plugin lifecycle, or global
registry.

`SettingsError::Unsupported` identifies a missing provider or platform capability
before admission, not malformed caller input. The Settings API preserves this
category through its closed domain failure code without exposing backend text.

Owning tests cover namespace syntax and bounds plus exact encoded-section byte
admission; provider and registry suites cover the stateful uses of those pure
validators.

`SettingsAccess` is the asynchronous namespace projection for clients. It exposes
list, describe, read, observe, replace, set-fields, reset-fields and clear for registered namespaces, with no registration
or raw-document access. A snapshot includes an opaque registration identity and
a revision. Remote writes compare both: the identity changes on re-registration
and service restart, so revision zero from an old owner cannot authorize a write
to a new owner. Native `SettingsScope` already carries that identity implicitly;
its revision-only methods retain their generation fence.
`SettingsScope::wait_for_change` returns the resolved snapshot with the revision
that satisfied the wait. The initial read accepts any revision. After that,
callers supply the revision they actually used.
An observation yields the current resolved snapshot followed by changes to that
registration. A slow observer may skip intermediate revisions. Retirement or a
failed publication requiring recovery ends the observation. Opening a fresh
observation binds the currently registered namespace.
The registered scope can inspect its own stored section or one top-level field
at a specific version. This lets its owner distinguish an explicit override
from an inherited value and preserve other user fields during an edit.
Remote projections preserve common API errors, including uncertain write outcomes,
without exposing namespace registration or raw-document authority. Section sizing
counts bounded JSON before allocating an encoded payload.

Local descriptions of the same registration share its validated, immutable
metadata. The wire carries the complete declaration as a JSON object. A
client validates it before exposing the description.

A description reports `overridden` only for declared top-level schema
properties present in the current raw user object, in lexical order at the
captured revision. An explicit value equal to a default is still an override.
The list excludes undeclared keys. Ordinary observations carry the resolved
section without the override list or raw layers.

A namespace whose owner exposes a more restrictive protocol can register it
privately. Its scope and lease have the same validation, persistence, recovery
and revision semantics as ordinary registrations. Only the trusted Settings
owner contract can acquire that scope. SettingsAccess omits private names from
discovery and returns UnknownNamespace for description, reads, observations
and mutations, even when the caller knows the current version.

Discovery lists only active public names in lexical order, at most 64 per
page. An exclusive namespace cursor continues enumeration; concurrent registration
may change later pages. Describe atomically captures the registration version,
resolved section, provider writability and the owner's declaration of a bounded JSON
Schema, application timing (live, new Session or restart), explanation and
sensitive field paths. The complete declaration is limited to 64 KiB. It contains
no executable validator or raw provider sections. Sensitive markers guide display;
Settings remains non-secret configuration and never stores credential material.
The existing safe-Rust validator remains authoritative for all writes.

Registration reads the existing section without writing it. If validation fails,
the namespace stays unpublished and the raw section remains untouched. Only
explicit edits to an active registration can change a section.
