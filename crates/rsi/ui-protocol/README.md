# rsi-ui-protocol

Renderer-neutral UI data has a named schema, explicit schema version, a renderer
identity, bounded JSON model, displayed actions and source descriptors. A model
may include a standard declarative view for renderers that support those elements.
The model never chooses an executable module URL. Renderer manifests and governed
`WebBootManifest` module-graph entries (`WebModuleAbi::RsiEsmV1` (`rsi-esm-v1`),
content `entry_sha256`, `module_digest`-addressed
`/document/modules/<module_digest>/<id>/...` URLs, and `core_sha256`) are
admitted separately by the presentation and asset owners. Immutable boot entries
can be shared across in-process generations and serialize as plain module objects.
Nominal names contain 1–128 ASCII letters,
digits, dots, underscores or dashes; a leading dot is valid. Asset filenames
separately exclude a leading dot.
Declarative views, elements, bound views and surface descriptors reject unknown
wire fields, including nested elements of a model's standard view.

The wire carries exact application, target, contribution and presentation
identities plus a snapshot revision. These are staleness fences, not authentication
credentials or durable Fact cursors. Action references name only actions in that
snapshot; the owning registry checks membership before invocation. Source names
have meaning only in that same presentation.

`ExportScope` carries a bounded semantic kind and domain key. A product validates
that selector against actual caller authority and publishes an already narrowed
business client separately; the selector itself grants no access.

A catalog page names declared surfaces in bundle and surface name order. Its
exclusive continuation holds the last returned pair. These logical names do
not identify any live presentation or grant permission to invoke an action.

Each encoded model or snapshot is limited to 128 KiB, including JSON escaping and
its envelope. Actions carry at most 64 KiB. At most 32 actions and 32 source
descriptors occur in a model. This package validates data and owns no runtime,
Session, transport, terminal, DOM or plugin lifecycle. Owners separately reserve
aggregate snapshot capacity before asking a source to materialize a model.

`UiModel::standard` assembles a typed candidate. It lists distinct actions by
name using the first label for each name. Validate the completed view, model
or snapshot at its publication or retention boundary. The form defaults must
fit an action with a null value as well as each actual button payload. Check
the encoded defaults once and use the remaining space for the payloads.

`ModelSnapshot::encode` validates identities, membership and nested action
inputs, then encodes the complete envelope once under the smaller of the
caller's byte reservation and 128 KiB. This also bounds the nested model and
standard view. The immutable output retains its backing allocation's charge.
Failure releases the reservation without publishing partial bytes. Standalone
`validate` methods check both semantics and encoded size.
