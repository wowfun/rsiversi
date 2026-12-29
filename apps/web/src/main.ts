import { deviceLocale, ensureLocaleLoaded } from "./kernel/i18n.ts";
import { GovernedModuleLoader, readBootManifestFromDocument, type WebBootManifest, type ActivationProgress } from "./kernel/module-loader.ts";
import { MuxClient, type MuxPreconnection } from "./kernel/mux-client.ts";
import type { ClientPreferenceSnapshot } from "./models/client-preferences.ts";
import { WorkbenchController } from "./models/session-store.ts";
import { mountWorkbenchApp } from "./plugins/workbench-view.ts";
import { hostReleasePrompt } from "./plugins/service-status.ts";

export interface WorkbenchBootPayload {
  endpoint_id?: string;
  device_id?: string;
  host_epoch?: string;
  profile_preferences?: ClientPreferenceSnapshot;
  boot_manifest?: WebBootManifest;
}

export async function bootOwnedWorkbench(bootstrap?: WorkbenchBootPayload | null,
    launcher?: {
      mounted(): void;
      activating: ActivationProgress;
      desktopHello?: Promise<unknown>;
      preconnected?: MuxPreconnection;
    }): Promise<void> {
  if (typeof document === "undefined") return;

  const rawPrefs = document.documentElement.dataset.rsiPreferences;
  const bootPreferences =
    bootstrap?.profile_preferences ??
    (rawPrefs ? (JSON.parse(rawPrefs) as ClientPreferenceSnapshot) : undefined);

  if ((bootPreferences?.value?.locale ?? deviceLocale) === "zh-CN") {
    await ensureLocaleLoaded("zh-CN");
  }

  const mux = new MuxClient();
  if (bootstrap?.device_id && bootstrap?.host_epoch) {
    mux.seedIdentity({
      deviceId: bootstrap.device_id,
      hostEpoch: bootstrap.host_epoch,
    });
    void mux.connect(launcher?.preconnected).catch(() => {});
  }
  const controller = new WorkbenchController(mux, bootPreferences);

  const root = document.getElementById("root") ?? document.body;
  let mounted: ReturnType<typeof mountWorkbenchApp> | undefined;
  try {
    const app = mountWorkbenchApp(root, {controller, desktopHello:launcher?.desktopHello});
    mounted = app;
    launcher?.mounted();

    const bootManifest = bootstrap?.boot_manifest ?? readBootManifestFromDocument(document);
    const loader = new GovernedModuleLoader({
      slots: app.slots,
      openSettings: app.openSettings,
      openPlugins: app.openPlugins,
      mux,
      sessions: {
        activeSessionId: () => controller.store.getSnapshot().activeSessionId,
        subscribe(listener) {
          let last = controller.store.getSnapshot().activeSessionId;
          return controller.store.subscribe(() => {
            const next = controller.store.getSnapshot().activeSessionId;
            if (next !== last) {
              last = next;
              listener(next);
            }
          });
        },
      },
      panels: {
        isRightDockOpen: () => app.dock.store.getSnapshot().rightOpen,
        openRightDock() {
          if (!app.dock.store.getSnapshot().rightOpen) {
            app.dock.toggleRight();
          }
        },
        closeRightDock() {
          if (app.dock.store.getSnapshot().rightOpen) {
            app.dock.toggleRight();
          }
        },
      },
    });
    const notifyRelease = hostReleasePrompt(root.ownerDocument, () => controller.hasUnsentDrafts());
    await Promise.all([
      controller.initialize(),
      bootManifest
        ? loader.applyBootManifest(bootManifest, notifyRelease, launcher?.activating)
        : Promise.resolve(),
    ]);
    const stopModuleObservation = loader.startLiveObservation(mux, notifyRelease);
    app.bridge.onBeforeClose(async () => { stopModuleObservation(); });
  } catch (error) {
    if (mounted) mounted.dispose();
    else controller.dispose();
    root.replaceChildren();
    throw error;
  }
}

if (
  typeof document !== "undefined" &&
  typeof window !== "undefined" &&
  document.documentElement.dataset.rsiManualBoot !== "1"
) {
  void bootOwnedWorkbench();
}
