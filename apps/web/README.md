# Web document bundle

The Web package supplies the shared zero-WASM RSIversi browser and Desktop
launcher and workbench bundle, authenticating either local launch tickets or
configured Serve device receipts against the native [Serve listener](../serve/README.md)
and transitioning directly into the in-process `/document/` workbench over
`/api/v2/mux` and `/api/v2/upload`.
The [runtime contract](docs/runtime.md) owns bundle assembly, launch-ticket
bootstrap and Desktop bridge integration. [Presentation](docs/presentation.md)
owns layout, interaction and the graphical brand; [renderer hosting](docs/renderers.md)
owns [`WebModuleGraph`](../../crates/rsi/web-assets/README.md) client module mounting and disposal.
[Document persistence](docs/persistence.md) owns lightweight browser view
preferences without IndexedDB draft journals.

Install release build dependencies with `npm ci --ignore-scripts --prefix apps/web`.
Build with `node apps/devtools/build.mjs web ABSOLUTE_PACKAGE [--debug]`,
then install using `rsi plugin install --local ABSOLUTE_PACKAGE` and launch with
`rsi web`. The producer builds the static Web bundle independently from the
native core using Node.js 22.18 or newer without requiring a WebAssembly
toolchain or frontend package install. The [development guide](../../docs/development.md)
explains `--watch` source recipes.

Verify the launcher scripts and bundle contract tests with `node --test apps/web/test/*.test.mjs`.
