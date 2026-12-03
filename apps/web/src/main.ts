import { GovernedModuleLoader, readBootManifestFromDocument } from "./kernel/module-loader.ts";
import { bindSystemThemeListener } from "./kernel/theme.ts";
import { mountWorkbenchApp } from "./plugins/workbench-view.ts";

export async function bootOwnedWorkbench(): Promise<void> {
  if (typeof document === "undefined") return;
  bindSystemThemeListener();

  const root = document.getElementById("root") ?? document.body;
  const mounted = mountWorkbenchApp(root);

  await mounted.controller.initialize();

  const bootManifest = readBootManifestFromDocument(document);
  const loader = new GovernedModuleLoader({
    slots: mounted.slots,
    controller: mounted.controller,
    mux: mounted.controller.mux,
    bridge: mounted.bridge,
  });
  if (bootManifest) {
    await loader.applyBootManifest(bootManifest);
  }
  const stopModuleObservation = loader.startLiveObservation(mounted.controller.mux);
  mounted.bridge.onBeforeClose(async () => {
    stopModuleObservation();
  });
}

if (typeof document !== "undefined" && typeof window !== "undefined") {
  void bootOwnedWorkbench();
}
