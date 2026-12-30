# rsi-workspace-api

The [Workspace contract](../protocol/README.md) owns the shared domain types and semantics.

The ordinary endpoint plugin registers Workspace get, find, list, observation, registration,
update, check-folders, status, order-seed, display-order, insert-before and deletion operations through the generic API registrar. Closed DTOs,
bounds and read/mutation policy belong here. The endpoint requires a Workspace
registry and grants no additional filesystem authority; registration requires an
absolute path on that registry's host. Deletion removes only the registration.

The ordinary client plugin requires one negotiated API client and publishes the
Workspace registry contract. Each call resolves its exact operation descriptor
through that client. Record identities, paths and page cursors are validated at the
wire boundary; host paths remain opaque to the client OS. Failed semantic
validation after registration or update reports an unknown outcome. API failures
retain their original classification; domain errors use closed bounded codes.
Native storage or commit-task failure remains infrastructure failure. After
mutation dispatch it cannot prove that the durable registration was unchanged.
The first `workspace/list/7` request can set `include_order` to true. With
multiple visible entries it also returns the caller-filtered `display_order`
ID array, avoiding a second client round trip. Registry continuation still
follows insertion order. A concurrent edit may change membership between
reads. Display clients place newly visible entries after the ordered prefix.
Display-order replies validate unique bounded identities; an invalid move reply
reports an unknown outcome. Move requests name the registration and optional
anchor, without supplying or replacing a complete client-owned order.

`workspace/update/7` takes `{id, name?, folders?, accepted_installation_paths?}` and returns the committed
record. `workspace/check-folders/7` takes `{id, folders}` and returns ordered
directory statuses. Folder checks and record replies allow up to 2 MiB
including JSON escapes. Updates allow 4 MiB for the submitted and accepted paths. A list page covers at most 256 directories within
32 MiB. The finite operations retain their version 7 identities and use
the Data lane. Registration, update, moving and
deletion transfer mutation ownership to the dispatcher.
Plugin retirement fences its routes and drains admitted work before dependencies
withdraw. Neither plugin depends on Session or native filesystem implementations.

`workspace/observe/1` accepts `{}` on the Subscription lane. It follows
committed registration and display-order changes and location visibility.
The first and subsequent inventories use the same bounded caller-filtered
pages as a list with display order. A page with `first: true` begins a
new inventory and discards any unfinished pages. Only replace the visible
inventory at the last page (`next: null`). Changes during delivery coalesce
into a fresh inventory. No global revision, hidden identity or path is sent.
Retiring the owner or losing the caller ends observation.

Run package tests against an isolated real Workspace/Storage composition and HTTP
connection. Browser production builds use only these shared protocols and plugins;
native implementations remain outside that dependency closure.

Interface 9 adds optional `accepted_installation_paths` to register and
update. Folder checks return `inside_installation_directory`. An
`installation_directory` failure supplies `paths` for a fresh decision.
These lists share the folder count and path bounds.
