# Web document bundle

The Web package supplies the shared zero-WASM RSIversi browser and Desktop
workbench bundle, connecting directly to the native [Serve gateway](../serve/README.md)
over `/api` and `/api/remote.mux`.
The [runtime contract](docs/runtime.md) owns bundle assembly, connection
bootstrap and Desktop bridge integration. [Presentation](docs/presentation.md)
owns layout, interaction and the graphical brand; [renderer hosting](docs/renderers.md)
owns client module mounting and disposal.
[Document persistence](docs/persistence.md) owns lightweight browser view
preferences without IndexedDB draft journals.

Build with `node apps/devtools/build.mjs web ABSOLUTE_PACKAGE [--debug]`,
then install using `rsi plugin install --local ABSOLUTE_PACKAGE` and launch with
`rsi web`. The producer builds the static Web bundle independently
from the native core without requiring a WebAssembly toolchain. The [development guide](../../docs/development.md) explains
ordinary `--watch` recipes and Vite supervision.
Dependency installation keeps lifecycle scripts disabled. The [pnpm policy](pnpm-workspace.yaml)
explicitly denies esbuild's install script; its locked platform package supplies
the executable. This also keeps repeated installs consistent with pnpm's recorded
build decisions.

The document test command verifies every adapted DSH file against its recorded
SHA-256, including the retained license. CI runs both this command and TypeScript
checking before the product browser fixture. With `RSI_DSH_REFERENCE` pointing to
the DSH checkout, the test verifies the upstream Git blob at each file's pinned revision.

The document Node tests require Node 22.18 or later for direct TypeScript imports.
The composer labels an active Goal with a disarmed Host driver as “Inactive Goal”.
It reads activation from the pane's existing Session observation. Paused and
blocked Goals keep their own phase labels, and a completed Goal has no strip.
The terminal resource owner retries an uncertain shell create once using the
same allocation key and pane generation. If the retry also loses its result,
the existing unresolved cleanup notice remains visible.
