import { tabList } from "../primitives/tab-list.ts";
import { icon } from "../primitives/icon.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { singleRootSlot } from "./single-root-slot.ts";
import { slotList } from "./slot-list.ts";
import { localeStore, t, type LocaleCode } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotOutletController, type SlotRegistry, type SlotRenderContext, type SlotRenderer } from "../kernel/slots.ts";
import type { LocalLauncher } from "../features/open-in-app/open-in-app.ts";
import type { ModelsSettingsController } from "./models-settings.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { lazyView } from "./lazy-view.ts";

export function lazySection<T>(
  load: () => Promise<T>,
  mount: (module: T, host: HTMLElement, ctx: SlotRenderContext) => void | (() => void),
): SlotRenderer {
  const open = lazyView(load);
  return (host, ctx) => {
    let release: void | (() => void);
    let status: HTMLParagraphElement | undefined;
    function report(message: string) {
      status ??= host.ownerDocument.createElement("p");
      status.setAttribute("role", "status");
      status.textContent = message;
      host.replaceChildren(status);
    }
    open(module => {
      if (!ctx.isActionValid()) return;
      status?.remove();
      host.ariaBusy = null;
      release = mount(module, host, ctx);
    }, () => {
      if (!ctx.isActionValid()) return;
      report(t("pluginSettings.failed"));
      host.ariaBusy = null;
    }, () => {
      host.ariaBusy = "true";
      report(t("workspace.loading"));
    });
    return () => release?.();
  };
}

function documentAction(host: HTMLElement, launcher: LocalLauncher) {
  const doc = host.ownerDocument;
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn";
  button.dataset.action = "open-settings-file";
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  host.className = "rsi-settings-document";
  host.append(status, button);
  let error: string | null = null;
  function localize() {
    button.textContent = t("settings.openDocument");
    status.textContent = error ? t(error) : "";
  }
  function update() {
    const {settingsDocument, busy} = launcher.state.getSnapshot();
    host.hidden = !settingsDocument;
    button.setAttribute("aria-disabled", String(busy));
  }
  button.onclick = async () => {
    if (launcher.state.getSnapshot().busy) return;
    error = null;
    status.textContent = "";
    error = await launcher.openSettings() ?? null;
    localize();
  };
  localize();
  update();
  const stop = launcher.state.subscribe(update);
  void launcher.loadSettings();
  const stopLocale = localeStore.subscribe(localize);
  return () => {
    button.onclick = null;
    stop();
    stopLocale();
  };
}

export function createSettingsDialogController(
  doc: Document,
  shell: HTMLElement,
  controller: WorkbenchController,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  launcher: HTMLButtonElement,
  localLauncher: LocalLauncher,
  onAfterClose?: () => void,
) {
  let view: ReturnType<typeof createView> | undefined;
  type Tab = RegisteredSlotContribution;
  const general = slots.contributionsFor("settings.section")
    .find(section => section.pluginId === "rsi.settings" && section.id === "general")!;
  let activeTab = general;
  let readModels = false;
  let updateModels: (() => void) | undefined;
  let mountedSection: Tab | undefined;
  let unmountSection: (() => void) | undefined;
  let unsubscribeSections: (() => void) | undefined;
  let navSections: readonly RegisteredSlotContribution[] | undefined;
  let navLocale: LocaleCode | undefined;
  let navSelected: Tab | undefined;

  const focusSelectedTab = () => view?.tabsBarEl.querySelector<HTMLElement>('[aria-selected="true"]')?.focus();

  let models: ModelsSettingsController | undefined;
  const builtins = slots.forGeneration("rsi.settings", "rsi.settings");
  const removeAction = builtins.register({
    slot:"settings.action", id:"open-settings-file", order:0,
    render:host => documentAction(host, localLauncher),
  });
  const placeModels = lazySection(
    () => import("./models-settings.ts"),
    ({createModelsSettingsController}, host) => {
      models ??= createModelsSettingsController(doc, controller, slots, handles, {
        rerender: () => { if (updateModels) rerender(); },
        focusSelectedTab,
        dialogHost: () => view?.dialogEl ?? shell,
      });
      const editor = models;
      host.className = "rsi-settings-content";
      const content = doc.createElement("div");
      content.className = "rsi-model-settings";
      const footer = doc.createElement("div");
      const auxiliary = doc.createElement("div");
      host.append(content, auxiliary, footer);
      let release = editor.render(content);
      const selection = editor.mountAuxiliary(auxiliary);
      const tail = handles["settings.models.footer"]?.mountOutlet(footer, {focusOnRemoval:focusSelectedTab});
      updateModels = () => {
        release(false);
        content.replaceChildren();
        release = editor.render(content);
      };
      return () => {
        updateModels = undefined;
        release(true);
        selection.dispose();
        tail?.dispose();
      };
    },
  );
  const removeModels = builtins.register({
    slot:"settings.section", id:"models", titleKey:"settings.tab.models", order:10, icon:"models",
    render(host, ctx) {
      if (!readModels) {
        readModels = true;
        void controller.setup.refreshProviderSettings();
      }
      return placeModels(host, ctx);
    },
  });

  const close = () => {
    if (!view) return;
    const {dialogEl, labels, actionLists, syncNavigation, stopMarks, topCloseBtnEl} = view;
    topCloseBtnEl.removeEventListener("click", close);
    view = undefined;
    window.removeEventListener("resize", syncNavigation);
    unsubscribeSections?.();
    unsubscribeSections = undefined;
    mountedSection = undefined;
    const releaseSection = unmountSection;
    unmountSection = undefined;
    navSections = undefined;
    navLocale = undefined;
    navSelected = undefined;
    activeTab = general;
    models?.resetOnClose();
    launcher.ariaExpanded = "false";
    dialogEl.close();
    dialogEl.remove();
    releaseSection?.();
    stopMarks();
    for (const show of actionLists) show(undefined);
    for (const label of labels) label.dispose();
    if (!view) onAfterClose?.();
  };

  function mountSection(panel: HTMLElement, selected: Tab) {
    const {id, pluginId} = selected;
    let releaseContent: (() => void) | undefined;
    function mount(host: HTMLElement) {
      const body = doc.createElement("div");
      host.append(body);
      return slots.mountContribution(selected, body, `settings:${pluginId}:${id}`, current => ({
        close() { if (current()) close(); },
      }), "root");
    }

    return slots.mountFactory("settings.section.view", panel, valid => ({
      id,
      close() { if (valid()) close(); },
      placeContent(host: HTMLElement) { if (valid()) releaseContent ??= mount(host); },
    }), {
      releaseContent() {
        releaseContent?.();
        releaseContent = undefined;
      },
      focusOnRemoval:focusSelectedTab,
    });
  }

  function createView() {
    const dialogEl = doc.createElement("dialog");
    dialogEl.className = "rsi-modal";
    dialogEl.setAttribute("aria-labelledby", "rsi-settings-title");
    const modalHeader = doc.createElement("div");
    modalHeader.className = "rsi-modal-header";
    const headingEl = doc.createElement("h2");
    headingEl.id = "rsi-settings-title";

    const topCloseBtnEl = doc.createElement("button");
    topCloseBtnEl.type = "button";
    topCloseBtnEl.dataset.action = "close-settings";
    topCloseBtnEl.addEventListener("click", close);
    const closeLabel = doc.createElement("span");
    closeLabel.id = "rsi-settings-close-label";
    topCloseBtnEl.setAttribute("aria-labelledby", closeLabel.id);
    topCloseBtnEl.append(icon(doc, "close"), closeLabel);
    const headingText = doc.createTextNode("");
    const closeText = doc.createTextNode("");
    const labels = [
      singleRootSlot(handles, "settings.header", headingEl, headingText),
      singleRootSlot(handles, "settings.close", closeLabel, closeText),
    ];
    const actions = doc.createElement("div");
    const navigationActions = doc.createElement("div");
    const mountAction = (item: RegisteredSlotContribution, host: HTMLElement) =>
      slots.mountContribution(item, host, `settings-action:${item.pluginId}:${item.id}`, undefined, "root");
    const actionFocus = {focusOnRemoval: () => topCloseBtnEl.focus()};
    const actionLists = [
      slotList<true>(actions, slots, "settings.action", mountAction, actionFocus),
      slotList<true>(navigationActions, slots, "settings.navigation.action", mountAction, actionFocus),
    ];
    modalHeader.append(actions, topCloseBtnEl);

    const tabsBarEl = tabList(doc);
    tabsBarEl.className = "rsi-settings-tabs";
    tabsBarEl.setAttribute("aria-labelledby", headingEl.id);
    const navigation = doc.createElement("div");
    navigation.className = "rsi-settings-navigation";
    navigation.setAttribute("role", "navigation");
    navigation.setAttribute("aria-labelledby", headingEl.id);
    navigation.append(tabsBarEl, navigationActions);
    const revealFocus = () => {
      const focused = doc.activeElement;
      if (focused instanceof HTMLElement && navigation.contains(focused)) {
        focused.scrollIntoView({block: "nearest", inline: "nearest"});
        if (focused.closest('[data-slot="settings.navigation.action"]')) {
          const rect = focused.getBoundingClientRect();
          const area = navigation.getBoundingClientRect();
          if (rect.right > area.right) navigation.scrollLeft += Math.ceil(rect.right - area.right);
          else if (rect.left < area.left) navigation.scrollLeft -= Math.ceil(area.left - rect.left);
        }
      }
    };
    navigation.addEventListener("focusin", revealFocus);
    const rail = window.matchMedia("(min-width: 768px)");
    const artwork = handles["settings.section.icon"];
    const marks = new Map<HTMLButtonElement, SlotOutletController>();
    const selected = {size:16, active:true};
    const normal = {size:16, active:false};
    const syncMarks = createSlotRefresh(() => {
      if (!artwork) return;
      const items = rail.matches ? slots.contributionsFor(artwork.name) : [];
      const matches = (tab: HTMLButtonElement) => items.some(item => item.id === tab.dataset.settingsTab);
      for (const [tab, outlet] of marks) {
        if (tab.parentElement === tabsBarEl && matches(tab)) continue;
        marks.delete(tab);
        outlet.dispose();
        outlet.element.remove();
      }
      if (!items.length) return;
      for (const tab of tabsBarEl.children as HTMLCollectionOf<HTMLButtonElement>) {
        if (!matches(tab)) continue;
        const props = tab.ariaSelected === "true" ? selected : normal;
        const previous = marks.get(tab);
        if (previous) previous.show(true, props);
        else {
          const host = doc.createElement("span");
          host.inert = true;
          host.setAttribute("aria-hidden", "true");
          tab.prepend(host);
          marks.set(tab, artwork.mountOutlet(host, {only:tab.dataset.settingsTab, props}));
        }
      }
    });
    const unsubscribe = slots.subscribe("settings.section.icon", syncMarks);
    function stopMarks() {
      unsubscribe();
      for (const outlet of marks.values()) outlet.dispose();
    }
    const syncNavigation = () => {
      const orientation = rail.matches ? "vertical" : "horizontal";
      if (tabsBarEl.ariaOrientation !== orientation) {
        tabsBarEl.ariaOrientation = orientation;
        syncMarks();
      }
      revealFocus();
    };
    syncNavigation();
    window.addEventListener("resize", syncNavigation);
    const panelEl = doc.createElement("div");
    panelEl.className = "rsi-settings-panel";
    panelEl.setAttribute("role", "tabpanel");
    panelEl.id = "rsi-settings-panel";

    dialogEl.append(headingEl, modalHeader, navigation, panelEl);
    shell.append(dialogEl);
    // The workbench handles Escape after the IME finishes with the key.
    dialogEl.addEventListener("cancel", event => event.preventDefault());
    dialogEl.addEventListener("close", () => {
      if (view?.dialogEl === dialogEl) close();
    }, {once:true});
    return {dialogEl, labels, actions, actionLists, headingText, closeText, topCloseBtnEl, tabsBarEl, panelEl, syncNavigation, syncMarks, stopMarks};
  }

  function sectionFor(id: string, sections = slots.contributionsFor("settings.section")) {
    if (id === "general") return general;
    return sections.find(section => section.id === id &&
      (section.pluginId === "rsi.settings" || section.pluginId === "rsi.remote" || section.pluginId === "rsi.agent-presets")) ??
      sections.find(section => section.id === id) ?? general;
  }

  const rerender = (navigationOnly = false) => {
    if (!view) return;
    const {dialogEl, headingText, closeText, topCloseBtnEl, tabsBarEl, panelEl} = view;
    let priorFocusId = "";
    let priorFocusAction = "";
    let priorFocusTab = "";
    let priorHadFocusInDialog = false;
    let priorSelStart: number | null = null;
    let priorSelEnd: number | null = null;
    if (doc.activeElement && dialogEl.contains(doc.activeElement)) {
      priorHadFocusInDialog = true;
      const active = doc.activeElement as HTMLElement & {
        selectionStart?: number | null;
        selectionEnd?: number | null;
      };
      priorFocusId = active.id || "";
      priorFocusAction = active.dataset?.action || "";
      priorFocusTab = active.dataset?.settingsTab || "";
      if (typeof active.selectionStart === "number") priorSelStart = active.selectionStart;
      if (typeof active.selectionEnd === "number") priorSelEnd = active.selectionEnd;
    }

    const sections = slots.contributionsFor("settings.section");
    const previousTab = activeTab;
    if (sections !== navSections && !sections.includes(previousTab)) {
      activeTab = sections.find(s => s.pluginId === previousTab.pluginId && s.id === previousTab.id) ?? general;
    }
    const locale = localeStore.getSnapshot();
    if (navLocale !== locale) {
      headingText.data = t("settings.title");
      closeText.data = t("settings.close");
    }
    if (sections !== navSections || navLocale !== locale) {
      tabsBarEl.replaceChildren();
      for (const section of sections) {
        const tabBtn = doc.createElement("button");
        tabBtn.type = "button";
        tabBtn.setAttribute("role", "tab");
        tabBtn.setAttribute("aria-selected", "false");
        tabBtn.setAttribute("aria-controls", panelEl.id);
        tabBtn.tabIndex = -1;
        tabBtn.id = "rsi-settings-tab-" + tabsBarEl.childElementCount;
        tabBtn.dataset.settingsTab = section.id;
        if (section.icon) tabBtn.append(icon(doc, section.icon, "medium"));
        tabBtn.append(section.titleKey ? t(section.titleKey) : section.title ?? section.id);
        tabBtn.addEventListener("click", () => {
          if (section === activeTab || tabBtn.parentElement !== view?.tabsBarEl) return;
          activeTab = section;
          models?.clearValidation();
          rerender();
        });
        tabsBarEl.appendChild(tabBtn);
      }
      navSections = sections;
      navLocale = locale;
      navSelected = undefined;
    }
    if (navSelected !== activeTab) {
      const previous = tabsBarEl.querySelector<HTMLButtonElement>('[aria-selected="true"]');
      if (previous) {
        previous.tabIndex = -1;
        previous.setAttribute("aria-selected", "false");
      }
      const index = sections.indexOf(activeTab);
      const selected = tabsBarEl.children[index] as HTMLButtonElement;
      selected.tabIndex = 0;
      selected.setAttribute("aria-selected", "true");
      panelEl.setAttribute("aria-labelledby", selected.id);
      navSelected = activeTab;
      view.syncMarks();
      // Focus already revealed a clicked or keyboard-selected tab.
      if (dialogEl.open && selected !== doc.activeElement) {
        selected.scrollIntoView({
          block: "nearest",
          inline: index === tabsBarEl.childElementCount - 1 ? "end" : "nearest",
        });
      }
    }

    if (mountedSection !== activeTab) {
      const selected = activeTab;
      const dispose = unmountSection;
      unmountSection = undefined;
      mountedSection = selected;
      readModels = false;
      dispose?.();
      if (panelEl !== view?.panelEl || activeTab !== selected) return;
      const release = mountSection(panelEl, selected);
      if (panelEl !== view?.panelEl || activeTab !== selected) { release(); return; }
      unmountSection = release;
    } else if (!navigationOnly) updateModels?.();

    if (view?.dialogEl === dialogEl && priorHadFocusInDialog) {
      if (dialogEl.contains(doc.activeElement)) return;
      let target: HTMLElement | null = null;
      if (priorFocusTab || previousTab !== activeTab) {
        target = tabsBarEl.querySelector<HTMLElement>('[aria-selected="true"]') ?? null;
      } else if (priorFocusId) {
        target = dialogEl.querySelector<HTMLElement>(`#${CSS.escape(priorFocusId)}:not([disabled])`);
      }
      if (!target && priorFocusAction) {
        target = dialogEl.querySelector<HTMLElement>(
          `[data-action="${CSS.escape(priorFocusAction)}"]:not([disabled])`,
        );
      }
      if (!target) {
        target = topCloseBtnEl;
      }
      if (target && typeof target.focus === "function") {
        target.focus({ preventScroll: true });
        const maybeInput = target as HTMLInputElement;
        if (
          priorSelStart !== null &&
          priorSelEnd !== null &&
          typeof maybeInput.setSelectionRange === "function"
        ) {
          try {
            maybeInput.setSelectionRange(priorSelStart, priorSelEnd);
          } catch {
            // Some input types (e.g. checkbox) do not support selection ranges.
          }
        }
      }
    }
  };

  return {
    open(tab = "general") {
      const current = view ??= createView();
      unsubscribeSections ??= slots.subscribe("settings.section", () => rerender(true));
      activeTab = sectionFor(tab);
      models?.clearValidation();
      rerender();
      for (const label of current.labels) {
        if (current !== view) return;
        label.show(true);
      }
      for (const show of current.actionLists) {
        if (current !== view) return;
        show(true);
      }
      if (current !== view) return;
      const selected = current.tabsBarEl.querySelector<HTMLButtonElement>('[aria-selected="true"]')!;
      const scrollAlign: ScrollLogicalPosition =
        selected === current.tabsBarEl.lastElementChild ? "end" : "nearest";
      if (current.dialogEl.open) {
        selected.focus();
        selected.scrollIntoView({block: "nearest", inline: scrollAlign});
      } else {
        selected.autofocus = true;
        current.dialogEl.showModal();
        selected.scrollIntoView({block: "nearest", inline: scrollAlign});
        launcher.ariaExpanded = "true";
      }
    },
    close,
    dispose() {
      close();
      removeAction();
      removeModels();
    },
    handleKeyDown(ev: KeyboardEvent) {
      if (ev.key === "Escape") {
        if (view?.dialogEl.querySelector(":popover-open")) return;
        if (models?.hasOpenSubModal()) {
          ev.preventDefault();
          models.closeTopSubModal();
          return;
        }
        ev.preventDefault();
        close();
        return;
      }
      if (!view || ev.key !== "Tab" || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if (models?.hasOpenSubModal()) return;
      const {dialogEl, actions, topCloseBtnEl} = view;
      const inHeader = doc.activeElement === topCloseBtnEl || actions.contains(doc.activeElement);
      if (ev.shiftKey !== inHeader) return;
      const selector = ':is(button, select, input, textarea, a[href], summary:first-of-type, [tabindex], [contenteditable="true"]):not(:disabled, [tabindex="-1"], [type="hidden"], [inert], [inert] *)';
      const firstControl = () => {
        if (!actions.hidden) {
          for (const control of actions.querySelectorAll<HTMLElement>(selector)) {
            if (control.checkVisibility({visibilityProperty:true})) return control;
          }
        }
        return topCloseBtnEl;
      };
      if (ev.shiftKey && doc.activeElement !== firstControl()) return;
      const controls = dialogEl.querySelectorAll<HTMLElement>(selector);
      for (let i = controls.length - 1; i >= 0; i--) {
        const last = controls[i]!;
        if (!last.checkVisibility({visibilityProperty:true})) continue;
        if (ev.shiftKey || doc.activeElement === last) {
          ev.preventDefault();
          (ev.shiftKey ? last : firstControl()).focus();
        }
        break;
      }
    },
    rerender,
  };
}
