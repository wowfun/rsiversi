import { t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

export function createSettingsLauncher(doc: Document, handles: InstalledWorkbenchComposition["handles"],
  open: (section?: string, opener?: HTMLElement) => void, focusMain: () => void) {
  const element = doc.createElement("div");
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost rsi-full";
  button.dataset.action = "open-settings";
  button.setAttribute("aria-haspopup", "dialog");
  button.setAttribute("aria-expanded", "false");
  const trigger = doc.createElement("span");
  trigger.inert = true;
  trigger.setAttribute("aria-hidden", "true");
  const fallback = doc.createElement("span");
  const label = doc.createTextNode("");
  fallback.append(icon(doc, "settings"), label);
  button.append(trigger);
  let wide: boolean | undefined;

  function mountButton(host: HTMLElement) {
    host.append(button);
    button.onclick = () => open();
    const content = handles["settings.trigger"]?.mountOutlet(trigger, {props:{wide}, fallback});
    if (!content) trigger.append(fallback);
    return () => {
      button.onclick = null;
      content?.dispose();
    };
  }

  function mountLauncher(host: HTMLElement) {
    const openSettings = (valid: () => boolean) => (id?: string) => {
      if (valid()) open(id, host.contains(doc.activeElement) ? doc.activeElement as HTMLElement : undefined);
    };
    const notices = wide && handles["settings.notice"];
    const notice = notices ? notices.mountOutlet(host.appendChild(doc.createElement("div")), {
      props:valid => ({openSettings:openSettings(valid)}),
      focusOnRemoval:() => button.isConnected ? button.focus() : focusMain(),
    }) : undefined;
    const launcher = handles["settings.launcher"];
    const row = host.appendChild(doc.createElement("div"));
    const release = launcher ? launcher.mountOutlet(row, {
      props:valid => ({
        wide, openSettings:openSettings(valid),
        get settingsOpen() { return button.ariaExpanded === "true"; },
        get settingsShortcut() { return button.ariaKeyShortcuts; },
      }),
      mountFallback:mountButton,
      focusOnRemoval:focusMain,
    }).dispose : mountButton(row);
    return () => {
      notice?.dispose();
      release();
    };
  }

  const outer = handles["sidebar.settings"]?.mountOutlet(element, {
    visible:false, mountFallback:mountLauncher, focusOnRemoval:focusMain,
  });
  function localize() {
    button.ariaLabel = t("nav.settings");
    label.data = wide ? button.ariaLabel : "";
  }
  let release: (() => void) | undefined;
  return {
    button, element, localize,
    show(next?: boolean) {
      if (wide === next) return;
      wide = next;
      localize();
      if (outer) outer.show(wide !== undefined, {wide});
      else {
        release?.();
        element.replaceChildren();
        release = wide === undefined ? undefined : mountLauncher(element);
      }
    },
    dispose() {
      outer?.dispose();
      release?.();
    },
  };
}
