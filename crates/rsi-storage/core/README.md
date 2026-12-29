# rsi-storage

`StorageError::Closed` identifies a retired owner, distinct from an unavailable
backend registration. It does not require recovery of the durable generation.

Native directory publication creates missing private components on Unix and
Windows. Unix synchronizes the ancestor chain through the shared
[native filesystem helper](../../rsi-files/native-fs/README.md), including
pre-existing ancestors from an interrupted creation. Windows retains each newly created
directory and changed parent through no-follow handles and flushes only those
namespace changes; existing higher ancestors
remain unchanged and need no write permission. Sync failures prevent success.

`StorageError::Unsupported` reports a missing backend or platform capability
before admission, separately from malformed input and uncertain commit outcomes.
The domain API projects an unsupported backend into `ApiError::Unavailable`.

This package defines the bounded JSON KV backend contract and provides the
ordinary `rsi.storage` hub plugin. Backend plugins depend on
`StorageRegistryContract` and install an exact name in their activation.
The registration lease is unique. A name cannot be replaced until its lease
drops, including while the owner drains admitted work.

Consumers depend on `StorageHubContract`. With null or an empty object
the hub publishes it immediately. With `{"required_backend":"name"}`, the
named backend publishes it in its own activation after registration. Consumers
can precede that backend in a Profile. They wait for that exact name, retire
with its generation and can start again with its replacement. Other backends
remain independently routable and cannot satisfy the requirement. A Profile
isolating a storage family isolates both Local contracts together.

The hub performs exact-name routing only. It does not open files, choose a
default backend, retry failed writes, or expose mutable registry internals.

A backend opens an owned unit from a validated descriptor and returns its initial
bounded snapshot. The raw record map can share the backend's immutable data.
Readers retaining it see the original records through later writes.
For a single decoding pass, `UnitSnapshot::take_or_borrow_records` drains a
private map to release each value promptly or borrows an already shared map.
Either traversal can start at either end of the same table and key order.
The unit retains the descriptor and medium state across mutations.
One backend reserves a unit
name until its final lease is released. Domain close drains its queue and drops
that unit. Actual background I/O retains a lease through completion. Separate
JSON documents leave memory on unit close. The [consolidated layout](../json/README.md)
retains its shared document until backend withdrawal.

A raw mutation batch contains at most 131,072 entries, twice the 65,536-record
capacity. This admits deleting every old address and inserting a full replacement
atomically, while bounding even missing-key deletions before address validation
or backend work. Domain owners apply the same rule at their smaller declared
capacity. Callers own input buffers until admission.

Backend operations acquire one owned slot before dispatching blocking work;
cancelling a caller after dispatch does not release that slot. Opening reserves
its unit name after acquiring the slot, so cancelled initialization can retry
after the actual reader releases its lease. Disposal closes
admission, drains accepted work, then withdraws registration. A registration guard
closes admission even if its cleanup callback or future is dropped. Checking
local health and dispatching work do not lock the registration. Holding a slot
alone does not admit work. Dispatch and close compete for the right to use the
generation. If close wins, the slot cannot dispatch. If dispatch wins, the
blocking worker retains registration until it finishes, including on panic.
Only installation and final withdrawal access the registration lock. Its
destructor runs outside that lock. Old handles stay unavailable. A replacement generation may open only after disposal completes.
The slot bounds dispatched blocking work, not caller-owned futures or payloads.
In-process callers bound their own outstanding requests; API owners apply their
admission quotas before invoking storage. Draining does not impose a syscall
termination deadline: releasing registration while an old worker can still write
would permit overlapping generations.

`KvBackend::ensure_available` is a local, non-I/O health check. `Io` means a
mutation is known not to have committed. `OutcomeUnknown` means commit cannot
be established; that backend generation is permanently fenced, including every
domain routed to it, and all later operations return `RecoveryRequired`.
Recovery recreates the backend, domain
facility and consumers from durable state; there is no automatic retry or reset.
Consumers retaining projections check health before admitting work or serving
cached state, including when the failed write belonged to another domain.
A [Domain authority](../domain/README.md) can additionally fence its own
publication task without fencing a healthy backend or its other domains.

Values have at most 64 levels, counting the root as level one, and at most
16 MiB of UTF-8 JSON without leading or trailing ASCII whitespace. Encoding
produces compact JSON and checks limits before growing its output; durable
readers reject leading/trailing whitespace and depth violations, while
preserving unquoted interior ASCII whitespace verbatim (`EncodedValue::encoded_len()`
equals the exact retained byte length).
`EncodedValue` retains validated JSON bytes with shared immutable ownership.
Typed producers encode directly through the bounded writer; durable readers
admit bounded bytes once, and owning Domain codecs decode directly from those
bytes. JSON syntax and depth belong to this storage boundary. Business schemas
and semantic constructor invariants belong to the Domain declaration. Safe-Rust
codecs must serialize values their own decoder accepts; storage does not rerun
the business decoder on every in-process write.

`DomainRecordAccounting` (`empty == 0`) and `Address::raw_entry_bytes` supply
direct raw byte accounting (`table.len() + key.len() + value.encoded_len()`)
without synthetic JSON object-brace or key-escaping overhead. Invalid restored
accounting (`records == 0 && bytes != 0`) reports `Corrupt`; projection
arithmetic errors report `InvalidInput`. Restored metadata uses bounded stored
value lengths and is verified against durable rows when a unit is opened;
Domain specifications and backend aggregate ceilings (SQLite `v3` and JSON `v2`)
use `DomainRecordAccounting`, while version-envelope bytes belong only to a
medium's separate physical file limit.

`RecordObjectSize` and `encoded_entry_bytes` remain available as a dedicated
logical compact-JSON object sizer (initially `{}` = `2` bytes, including
escaped keys, braces, colons and commas) for business owners such as
[`rsi-navigation`](../../rsi/navigation/README.md) that enforce an exact
logical JSON document byte cap independently of backend storage framing.
