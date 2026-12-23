import { t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

export function createSettingsLauncher(doc: Document, handles: InstalledWorkbenchComposition["handles"],
  open: (section?: string, opener?: HTMLElement) => void, openOnboarding: (id: string) => void, focusMain: () => void) {
  const element = doc.createElement("div");
  const menu = doc.createElement("div");
  menu.className = "rsi-footer-menu";
  menu.popover = "auto";
  menu.setAttribute("role", "group");
  const more = doc.createElement("button");
  more.type = "button";
  more.className = "rsi-btn-ghost rsi-full";
  more.dataset.action = "footer-menu";
  more.popoverTargetElement = menu;
  more.setAttribute("aria-expanded", "false");
  const moreLabel = doc.createTextNode("");
  more.append(icon(doc, "more"), moreLabel);
  menu.addEventListener("beforetoggle", event => {
    more.setAttribute("aria-expanded", String(event.newState === "open"));
  });
  menu.addEventListener("click", event => {
    if (!(event.target as Element).closest("button")) return;
    menu.hidePopover();
    more.focus();
  }, true);
  menu.addEventListener("focusout", event => {
    if (event.relatedTarget && event.relatedTarget !== more && !menu.contains(event.relatedTarget as Node)) {
      menu.hidePopover();
    }
  });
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
    if (wide) menu.prepend(button);
    else host.append(button);
    button.onclick = () => open();
    const content = handles["settings.trigger"]?.mountOutlet(trigger, {props:{wide}, fallback});
    if (!content) trigger.append(fallback);
    return () => {
      button.onclick = null;
      button.remove();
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
      focusOnRemoval:() => more.isConnected ? more.focus() : focusMain(),
    }) : undefined;
    const launcher = handles["settings.launcher"];
    const row = host.appendChild(doc.createElement("div"));
    const release = launcher ? launcher.mountOutlet(row, {
      props:valid => ({
        wide, openSettings:openSettings(valid),
        openOnboarding(id: string) { if (valid()) openOnboarding(id); },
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
    moreLabel.data = t("nav.footerMenu");
    more.ariaLabel = menu.ariaLabel = t("nav.accountMenu");
    button.ariaLabel = t("nav.settings");
    label.data = wide ? button.ariaLabel : "";
  }
  let release: (() => void) | undefined;
  return {
    button, element, more, menu, localize,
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

export function settingsOnboarding(shell: HTMLElement, slots: SlotRegistry,
  openSection: (id: string) => void, closeSettings: () => void) {
  let home = false;
  let request: string | undefined;
  let completed: Set<string> | undefined;
  let mounted: {step: RegisteredSlotContribution; explicit: boolean; dispose(): void} | undefined;
  const refresh = createSlotRefresh(pending => {
    const entries = slots.contributionsFor("settings.onboarding");
    const selected = request && entries.find(item => item.id === request);
    const explicit = !!selected;
    if (!explicit) request = undefined;
    const step = selected || (home && entries.find(item => !completed?.has(item.id)));
    if (mounted && mounted.step === step && mounted.explicit === explicit) return;
    mounted?.dispose();
    mounted = undefined;
    if (!step || pending()) return;

    if (explicit) closeSettings();
    const host = shell.ownerDocument.createElement("div");
    host.dataset.slot = step.slot;
    shell.append(host);
    const release = slots.mountContribution(step, host, "onboarding:" + step.id, valid => ({
      stepId:step.id, explicit,
      complete() {
        if (!valid()) return;
        if (home) (completed ??= new Set()).add(step.id);
        request = undefined;
        refresh();
      },
      openSection(id: string) { if (valid()) openSection(id); },
    }), "root");
    mounted = {step, explicit, dispose() { release(); host.remove(); }};
  });
  const unsubscribe = slots.subscribe("settings.onboarding", refresh);
  return {
    showHome(visible: boolean) {
      if (home === visible) return;
      home = visible;
      if (!home) completed = undefined;
      refresh();
    },
    request(id: string) {
      request = id;
      refresh();
    },
    dispose() {
      unsubscribe();
      request = undefined;
      home = false;
      refresh();
    },
  };
}
