# rsi-workspace-api

The [Workspace contract](../protocol/README.md) owns the shared domain types and semantics.

The ordinary endpoint plugin registers version 7 Workspace get, find, list, registration,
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

`workspace/update/7` takes `{id, name?, folders?}` and returns the committed
record. `workspace/check-folders/7` takes `{id, folders}` and returns ordered
directory statuses. Folder payloads and record replies allow up to 2 MiB
including JSON escapes. A list page covers at most 256 directories within
32 MiB. All operations use the Data lane. Registration, update, moving and
deletion transfer mutation ownership to the dispatcher.
Plugin retirement fences its routes and drains admitted work before dependencies
withdraw. Neither plugin depends on Session or native filesystem implementations.

Run package tests against an isolated real Workspace/Storage composition and HTTP
connection. Browser production builds use only these shared protocols and plugins;
native implementations remain outside that dependency closure.
