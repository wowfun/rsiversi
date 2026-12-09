import { GovernedModuleLoader, readBootManifestFromDocument, type WebBootManifest } from "./kernel/module-loader.ts";
import { MuxClient } from "./kernel/mux-client.ts";
import type { ClientPreferenceSnapshot } from "./models/client-preferences.ts";
import { WorkbenchController } from "./models/session-store.ts";
import { mountWorkbenchApp } from "./plugins/workbench-view.ts";

export interface WorkbenchBootPayload {
  endpoint_id?: string;
  device_id?: string;
  host_epoch?: string;
  profile_preferences?: ClientPreferenceSnapshot;
  boot_manifest?: WebBootManifest;
}

function applyBootPreferencesToDocument(doc: Document, prefs: ClientPreferenceSnapshot): void {
  doc.documentElement.dataset.rsiPreferences = JSON.stringify(prefs);
  const theme = (prefs as { value?: { appearance?: { theme?: unknown } } })?.value?.appearance?.theme;
  if (theme === "light" || theme === "dark") {
    doc.documentElement.dataset.theme = theme;
  } else {
    delete doc.documentElement.dataset.theme;
  }
}

export async function bootOwnedWorkbench(bootstrap?: WorkbenchBootPayload | null): Promise<void> {
  if (typeof document === "undefined") return;

  if (bootstrap?.profile_preferences) {
    applyBootPreferencesToDocument(document, bootstrap.profile_preferences);
  }
  const rawPrefs = document.documentElement.dataset.rsiPreferences;
  const bootPreferences =
    bootstrap?.profile_preferences ??
    (rawPrefs ? (JSON.parse(rawPrefs) as ClientPreferenceSnapshot) : undefined);

  const mux = new MuxClient();
  if (bootstrap?.device_id && bootstrap?.host_epoch) {
    mux.seedIdentity({
      deviceId: bootstrap.device_id,
      hostEpoch: bootstrap.host_epoch,
    });
  }
  const controller = new WorkbenchController(mux, bootPreferences);

  const root = document.getElementById("root") ?? document.body;
  const mounted = mountWorkbenchApp(root, { controller });

  await mounted.controller.initialize();

  const bootManifest = bootstrap?.boot_manifest ?? readBootManifestFromDocument(document);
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

if (
  typeof document !== "undefined" &&
  typeof window !== "undefined" &&
  document.documentElement.dataset.rsiManualBoot !== "1"
) {
  void bootOwnedWorkbench();
}
