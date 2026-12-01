import { GovernedModuleLoader, readBootManifestFromDocument } from "./kernel/module-loader.ts";
import { bindSystemThemeListener } from "./kernel/theme.ts";
import { mountWorkbenchApp } from "./plugins/workbench-view.ts";

export async function bootOwnedWorkbench(): Promise<void> {
  if (typeof document === "undefined") return;
  bindSystemThemeListener();

  const root = document.getElementById("root") ?? document.body;
  const mounted = mountWorkbenchApp(root);

  const bootManifest = readBootManifestFromDocument(document);
  if (bootManifest) {
    const loader = new GovernedModuleLoader();
    await loader.applyBootManifest(bootManifest);
  }

  await mounted.controller.initialize();
}

if (typeof document !== "undefined" && typeof window !== "undefined") {
  void bootOwnedWorkbench();
}
