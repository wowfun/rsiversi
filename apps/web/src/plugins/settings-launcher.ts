import { t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import type { SetupModelState } from "../models/setup-store.ts";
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
  more.append(icon(doc, "more"));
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
    host.append(button);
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
    more.title = t("nav.footerMenu");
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

function welcomeNotice(host: HTMLElement, complete: () => void, setup: () => void) {
  const doc = host.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-models-dialog rsi-onboarding-card";
  const title = doc.createElement("h2");
  title.id = "rsi-model-welcome";
  title.tabIndex = -1;
  title.autofocus = true;
  title.textContent = t("settings.welcome.title");
  dialog.setAttribute("aria-labelledby", title.id);
  const notice = doc.createElement("p");
  notice.id = "rsi-model-notice";
  notice.textContent = t("settings.welcome.notice");
  dialog.setAttribute("aria-describedby", notice.id);
  const actions = doc.createElement("footer");
  actions.className = "rsi-models-dialog-footer";
  const later = doc.createElement("button");
  later.className = "rsi-models-btn-secondary";
  later.textContent = t("settings.welcome.later");
  later.onclick = complete;
  const configure = doc.createElement("button");
  configure.className = "rsi-models-btn-primary";
  configure.textContent = t("settings.welcome.setup");
  configure.onclick = setup;
  actions.append(later, configure);
  dialog.append(title, notice, actions);
  host.append(dialog);
  dialog.oncancel = complete;
  dialog.showModal();
  return () => dialog.close();
}

export function settingsOnboarding(shell: HTMLElement, slots: SlotRegistry,
  openSection: (id: string) => void, closeSettings: () => void) {
  let home = false;
  let offered = false;
  let removeWelcome: (() => void) | undefined;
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
    syncModels(state: SetupModelState) {
      if (!state.allowed || !state.catalogLoaded || !state.agentSettingsVersion || state.defaultModel ||
          state.configuredModels.length || state.loading || state.providersSnapshot) {
        removeWelcome?.();
        removeWelcome = undefined;
      } else if (!offered && !removeWelcome) {
        removeWelcome = slots.forGeneration("rsi.settings", "rsi.settings").register({
          slot:"settings.onboarding", id:"model-setup", order:-100,
          children:{"settings.models.sign-in":{kind:"single",scope:"root"}},
          render(host, ctx) {
            const {complete, explicit, openSection} = ctx.props as {
              complete():void; explicit:boolean; openSection(id: string):void;
            };
            if ((!explicit && offered) || host.ownerDocument.querySelector("dialog:modal")) return complete();
            offered = true;
            function useApiKey() {
              openSection("models");
              complete();
            }
            ctx.authorizedSlots!["settings.models.sign-in"]!.mountOutlet(host, {
              props: valid => ({
                complete() { if (valid()) complete(); },
                useApiKey() { if (valid()) useApiKey(); },
              }),
              mountFallback: target => welcomeNotice(target, complete, useApiKey),
            });
          },
        });
      }
    },
    showHome(visible: boolean) {
      if (home === visible) return;
      home = visible;
      if (!home) {
        completed = undefined;
        if (offered) {
          removeWelcome?.();
          removeWelcome = undefined;
        }
      }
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
      removeWelcome?.();
      refresh();
    },
  };
}
