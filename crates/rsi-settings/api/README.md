# rsi-settings-api

The wire distinguishes namespace `recovery_required` from ordinary
failures. An uncertain mutation maps to API `OutcomeUnknown`; prepublication I/O
maps to `Unavailable`. Read and describe reconcile visible state after an uncertain outcome.
Neither acknowledges the failed mutation as durable.

The [Settings contract](../protocol/README.md) owns the shared domain types and semantics.

Ordinary endpoint and client plugins expose the registered-namespace
`SettingsAccess` contract through versioned list, describe, read, observe, replace, set-fields, reset-fields and clear operations.
They do not expose registration, private scopes, validators, raw documents or unregistered
sections. Namespaces and section values retain their protocol-owned bounds.
Finite requests and snapshots use at most 8 MiB including envelope metadata;
snapshot decoding applies the 4 MiB section limit on both finite and streaming
responses. The authenticated `settings/observe/1`
subscription carries one snapshot per item. All finite operations use the Data lane.

All writes carry both registration identity and revision. Successful
responses must retain that identity and advance the revision exactly once.
The `settings/set_fields/2` request can name the parent object of its fields.
The `settings/reset_fields/1` request takes the namespace, expected version
and a nonempty `fields` array of literal top-level names. The complete
request fits within 1 KiB. The application mutation policy receives
the exact assignment or reset. `settings/describe/3` returns the resolved `value`,
the names of overridden schema properties and the exact `version` for
conditional edits in one capture. It uses the same bounded, non-secret
section and public namespace policy as `settings/read/1`.
Retired scope identities and stale revisions remain distinct domain failures.
Malformed mutation responses and uncertain native publication/commit-task failures preserve unknown
outcomes; clients never replay writes. Connection failures retain their API
classification. No secret or raw-document access is introduced by this interface.

List and describe require authenticated access. Clients validate page count,
lexical order, cursor progress, exact namespace binding, metadata and section
value bounds before exposing descriptions. Discovery carries no authority to
register namespaces or to bypass the existing write scope and revision checks.

Writes require an explicitly composed SettingsMutationPolicy. Browser writes
use the authenticated credential's own device, independent of any shared
conversation principal.
The policy receives the trusted connection origin, exact namespace and proposed
change (replacement, named field assignments or resets, or clear), and returns a retained admission lease. The endpoint
holds that lease through the complete domain mutation, including durable commit.
This permits an application-owned grant to close admission and drain existing
writes before acknowledging revocation. The policy cannot be selected or bypassed
by a request field. LocalSettingsPolicy is the explicit Local-only policy for
standalone composition. Product-specific namespace rules remain with the product.

Tests exercise namespace isolation, validation, last-good state, exact CAS and
re-registration through the public API with isolated Settings providers.
