import type {SlotAuthorityHandle, SlotOutletController, SlotRegistry} from "../../kernel/slots.ts";
import { localeStore, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { moveMenuFocus } from "../../primitives/menu-navigation.ts";
import { modelDisplayName, type ReasoningEffortProfileWire, type ModelRefWire } from "../../models/setup-store.ts";

export function filterModelCandidates(
  models: readonly ModelRefWire[],
  query: string,
  displayNameFor?: (entry: ModelRefWire) => string,
): readonly ModelRefWire[] {
  const trimmed = query.trim().toLowerCase();
  if (!trimmed) return models;
  const terms = trimmed.split(/\s+/);
  return models.filter(entry => {
    const label = displayNameFor?.(entry) ?? "";
    const haystack = `${entry.deployment} ${entry.model} ${label}`.toLowerCase();
    return terms.every(term => haystack.includes(term));
  });
}

export function mountModelLabel(
  handle: SlotAuthorityHandle,
  target: HTMLElement,
  entry: ModelRefWire,
  placement: "trigger" | "menu" | "option",
  selected: boolean,
  displayName?: string,
) {
  const {deployment, model} = entry;
  const label = displayName?.trim() || model;
  const owner = target.closest("button");
  return handle.mountOutlet(target, {
    instanceId: placement === "trigger" ? "model-trigger" : placement === "menu" ? "model-menu-value" : owner?.id ?? `model-option-${deployment}-${model}`,
    props: {
      provider: {id:deployment, name:deployment},
      model: {id:model, name:label},
      placement, selected,
    },
    fallback: () => target.ownerDocument.createTextNode(label),
  });
}

export interface SearchableModelPicker {
  readonly container: HTMLDivElement;
  readonly searchInput: HTMLInputElement;
  readonly listbox: HTMLDivElement;
  update(
    models: readonly ModelRefWire[],
    selected: ModelRefWire | null,
    displayNames?: Readonly<Record<string, string>>,
  ): void;
  focusInitial(): void;
  reveal(): void;
  close(keepSearch?: boolean): void;
  dispose(): void;
}

export interface SearchableModelPickerOptions {
  id?: string;
  labels?: {slots: SlotRegistry; handle: SlotAuthorityHandle};
  doc: Document;
  onSelect: (ref: ModelRefWire) => void;
}

/**
 * Provider-grouped model list with optional search (shown when > 4 models)
 * and trailing selection checkmark. Stays hidden when `models.length === 0`.
 */
export function createSearchableModelPicker(options: SearchableModelPickerOptions): SearchableModelPicker {
  const {doc, onSelect} = options;

  const container = doc.createElement("div");
  container.className = "rsi-model-picker-enhanced";
  container.hidden = true;

  const searchRow = doc.createElement("div");
  searchRow.className = "rsi-model-search-row";
  const searchInput = doc.createElement("input");
  searchInput.type = "search";
  searchInput.className = "rsi-input rsi-model-search";
  searchInput.dataset.action = "search-models";
  searchInput.autocomplete = "off";

  const clearButton = doc.createElement("button");
  clearButton.type = "button";
  clearButton.className = "rsi-model-search-clear";
  clearButton.hidden = true;
  clearButton.append(icon(doc, "close"));
  clearButton.onclick = () => {
    searchInput.value = "";
    navigated = undefined;
    renderList();
    searchInput.focus();
  };
  searchRow.append(searchInput, clearButton);

  const listbox = doc.createElement("div");
  listbox.className = "rsi-model-candidates";
  listbox.id = (options.id ?? "rsi-model") + "-options";
  listbox.setAttribute("role", "listbox");
  searchInput.setAttribute("role", "combobox");
  searchInput.setAttribute("aria-controls", listbox.id);
  searchInput.setAttribute("aria-autocomplete", "list");
  searchInput.setAttribute("aria-expanded", "true");

  const buttons: HTMLButtonElement[] = [];
  let allModels: readonly ModelRefWire[] = [];
  let grouped: readonly ModelRefWire[] = [];
  let selectedRef: ModelRefWire | null = null;
  let currentDisplayNames: Readonly<Record<string, string>> | undefined;
  let locale = localeStore.getSnapshot();
  let highlighted = 0;
  let navigated: ModelRefWire | undefined;
  let visible: readonly ModelRefWire[] = [];
  let labels: SlotOutletController[] | undefined;
  let stopWatching: (() => void) | undefined;

  const showSearchInput = () => allModels.length > 4;
  const labelFor = (entry: ModelRefWire) => currentDisplayNames ? modelDisplayName(currentDisplayNames, entry) : entry.model;

  function labelOption(index: number, entry: ModelRefWire, selected: boolean) {
    const button = buttons[index]!;
    const name = button.querySelector<HTMLElement>(".rsi-model-candidate-title > span")!;
    labels![index] = mountModelLabel(options.labels!.handle, name, entry, "option", selected, button.title);
  }

  // Once installed, the shared outlet notification also restores the fallback.
  function attachLabels() {
    const {slots, handle} = options.labels!;
    if (!slots.contributionsFor(handle.name).length) {
      stopWatching ??= slots.subscribe(handle.name, () => {
        if (stopWatching) attachLabels();
      });
      return;
    }
    stopWatching?.();
    stopWatching = undefined;
    labels = [];
    visible.forEach((entry, i) => labelOption(i, entry, matches(selectedRef, entry)));
  }

  function reveal() {
    if (visible.length) buttons[highlighted]?.scrollIntoView({block:"nearest"});
  }

  function highlight(index: number) {
    buttons[highlighted]?.removeAttribute("data-highlighted");
    highlighted = index;
    const button = buttons[index]!;
    button.setAttribute("data-highlighted", "true");
    if (showSearchInput()) searchInput.setAttribute("aria-activedescendant", button.id);
  }

  function choose(entry: ModelRefWire) {
    navigated = undefined;
    onSelect(entry);
  }

  function createOption(entry: ModelRefWire, index: number, label: string) {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-model-candidate";
    btn.setAttribute("role", "option");
    btn.id = `${listbox.id}-${index}`;
    btn.dataset.deployment = entry.deployment;
    btn.dataset.model = entry.model;
    btn.title = label;

    const topRow = doc.createElement("span");
    topRow.className = "rsi-model-candidate-title";
    const name = doc.createElement("span");
    name.textContent = label;
    const check = doc.createElement("span");
    check.className = "rsi-model-check";
    check.setAttribute("aria-hidden", "true");
    topRow.append(name, check);
    btn.append(topRow);
    btn.onclick = () => {
      if (buttons[index] === btn) choose(entry);
    };
    return btn;
  }

  function matches(route: ModelRefWire | null | undefined, entry: ModelRefWire) {
    return route?.deployment === entry.deployment && route.model === entry.model;
  }

  function renderList(refresh = false): void {
    const previous = visible;
    const withSearch = showSearchInput();
    if (!withSearch && searchInput.value) searchInput.value = "";
    if (!listbox.parentNode || refresh) {
      searchInput.placeholder = t("composer.model.search");
      searchInput.setAttribute("aria-label", searchInput.placeholder);
      clearButton.setAttribute("aria-label", t("composer.model.clearSearch"));
      listbox.setAttribute("aria-label", t("composer.model.label"));
    }
    clearButton.hidden = !withSearch || searchInput.value === "";
    searchInput.classList.toggle("has-query", !clearButton.hidden);
    visible = withSearch ? filterModelCandidates(grouped, searchInput.value, labelFor) : grouped;
    if (labels) while (labels.length > visible.length) labels.pop()!.dispose();
    if (!visible.length || !withSearch) searchInput.removeAttribute("aria-activedescendant");
    const layout = !visible.length || previous.length !== visible.length || visible.some((entry, i) => entry !== previous[i]);
    const restoreFocus = (layout && listbox.contains(doc.activeElement)) ||
      (!withSearch && doc.activeElement === searchInput);
    if (layout) listbox.replaceChildren();
    buttons.length = visible.length;
    container.hidden = allModels.length === 0;
    if (container.hidden) {
      container.replaceChildren();
      navigated = undefined;
      return;
    }
    if (withSearch) {
      if (searchRow.parentNode !== container) container.prepend(searchRow);
    } else {
      searchRow.remove();
    }
    if (listbox.parentNode !== container) container.append(listbox);

    if (!visible.length) {
      navigated = undefined;
      const empty = doc.createElement("p");
      empty.className = "rsi-muted-note";
      empty.setAttribute("role", "status");
      empty.textContent = t("composer.model.noMatches");
      listbox.append(empty);
      return;
    }

    let selected = 0;
    let cursor: number | undefined;
    let group: HTMLElement;
    visible.forEach((entry, index) => {
      const fresh = entry !== previous[index];
      const entryLabel = labelFor(entry);
      if (fresh) buttons[index] = createOption(entry, index, entryLabel);
      const btn = buttons[index]!;
      if (fresh || refresh) btn.tabIndex = withSearch ? -1 : 0;
      if (layout) {
        if (entry.deployment !== visible[index - 1]?.deployment) {
          group = doc.createElement("div");
          group.setAttribute("role", "group");
          group.setAttribute("aria-label", entry.deployment);
          const title = doc.createElement("div");
          title.className = "rsi-model-candidate-provider";
          title.setAttribute("aria-hidden", "true");
          title.textContent = entry.deployment;
          group.append(title);
          listbox.append(group);
        }
        group.append(btn);
      }
      const active = matches(selectedRef, entry);
      if (active) selected = index;
      if (matches(navigated, entry)) cursor = index;
      const labelChanged = !fresh && btn.title !== entryLabel;
      if (labelChanged) {
        btn.title = entryLabel;
        if (!labels) {
          const nameSpan = btn.querySelector<HTMLElement>(".rsi-model-candidate-title > span");
          if (nameSpan) nameSpan.textContent = entryLabel;
        }
      }
      const selectionChanged = fresh || btn.getAttribute("aria-selected") !== String(active);
      if (labels && (selectionChanged || labelChanged)) {
        labels[index]?.dispose();
        labelOption(index, entry, active);
      }
      if (selectionChanged) {
        btn.setAttribute("aria-selected", String(active));
        if (active) btn.querySelector(".rsi-model-check")!.append(icon(doc, "check"));
        else if (!fresh) btn.querySelector(".rsi-model-check")!.replaceChildren();
      }
    });
    if (cursor === undefined) navigated = undefined;
    highlight(cursor ?? selected);
    if (restoreFocus) buttons[highlighted]!.focus();
    if (doc.activeElement === searchInput) reveal();
  }

  searchInput.addEventListener("input", () => {
    navigated = undefined;
    renderList();
  });

  function move(event: KeyboardEvent, from: number) {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const count = visible.length;
    highlight((from + (event.key === "ArrowDown" ? 1 : count - 1)) % count);
    navigated = visible[highlighted];
    if (event.target === searchInput) reveal();
    else buttons[highlighted]!.focus();
  }
  searchInput.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      const entry = visible[highlighted];
      if (entry) choose(entry);
    } else if (visible.length) move(event, highlighted);
  });
  listbox.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    const from = buttons.indexOf(event.target as HTMLButtonElement);
    if (from >= 0) move(event, from);
  });

  return {
    reveal,
    container,
    searchInput,
    listbox,
    focusInitial() {
      if (showSearchInput() && !doc.defaultView?.matchMedia?.("(pointer: coarse)").matches) searchInput.focus();
      else buttons[highlighted]?.focus();
      reveal();
    },
    update(models, selected, displayNames) {
      if (!labels && !stopWatching && options.labels?.slots.activeSessionId) attachLabels();
      const language = localeStore.getSnapshot();
      const refresh = language !== locale || models !== allModels || displayNames !== currentDisplayNames;
      if (!refresh && selected === selectedRef) return;
      locale = language;
      currentDisplayNames = displayNames;
      if (models !== allModels) {
        const groups = new Map<string, ModelRefWire[]>();
        for (const route of models) {
          const provider = groups.get(route.deployment);
          if (provider) provider.push(route);
          else groups.set(route.deployment, [route]);
        }
        grouped = [...groups.values()].flat();
        allModels = models;
      }
      selectedRef = selected;
      renderList(refresh);
    },
    close(keepSearch = false) {
      stopWatching?.();
      stopWatching = undefined;
      if (labels) {
        for (const outlet of labels) outlet.dispose();
        labels = undefined;
      }
      if (!keepSearch) {
        searchInput.value = "";
        navigated = undefined;
      }
      allModels = grouped = visible = [];
      buttons.length = 0;
      selectedRef = null;
      currentDisplayNames = undefined;
      listbox.replaceChildren();
      container.replaceChildren();
      container.hidden = true;
    },
    dispose() {
      this.close();
      container.remove();
    },
  };
}

export interface ModelMenuOptions {
  menu: HTMLElement;
  trigger: HTMLButtonElement;
  configure(): void;
  teamCell: HTMLButtonElement;
  labelSlot?: { slots: SlotRegistry; handle: SlotAuthorityHandle };
  optionsSlot?: SlotAuthorityHandle;
  panesSlot?: SlotAuthorityHandle;
  reportFailure: (message: string) => void;
  chooseModel: (model: ModelRefWire, effort: string | null) => void;
}

export interface ModelMenuView {
  models: readonly ModelRefWire[];
  displayNames?: Readonly<Record<string, string>>;
  route: ModelRefWire | undefined;
  routeLabel: string;
  effortProfile: ReasoningEffortProfileWire | undefined;
  effortValue: string | null;
  statusText: string;
  canConfigure: boolean;
}

/**
 * Two-level composer model menu:
 * - Root pane (240px): Model row, Effort row (when supported), Agent teamwork row, plugin options.
 * - Drilled panes: Model list (search when > 4 models), Effort list (with checkmarks), Team / plugin detail pane.
 * - Opens directly to Model list when no routable model is currently selected.
 */
export function createModelMenu(opts: ModelMenuOptions) {
  const {
    menu, trigger, teamCell,
    labelSlot, optionsSlot, panesSlot, reportFailure, chooseModel,
  } = opts;
  const doc = menu.ownerDocument;

  const rootPane = doc.createElement("div");
  rootPane.className = "rsi-model-pane-root";
  rootPane.setAttribute("role", "menu");

  const modelCell = doc.createElement("button");
  modelCell.type = "button";
  modelCell.setAttribute("role", "menuitem");
  modelCell.className = "rsi-model-cell";
  modelCell.dataset.action = "choose-model";
  const modelCellLabel = doc.createElement("span");
  modelCellLabel.className = "rsi-model-cell-label";
  const modelCellValue = doc.createElement("span");
  modelCellValue.className = "rsi-model-cell-value";
  const modelCellChevron = icon(doc, "chevron-right");
  modelCellChevron.classList.add("rsi-model-cell-chevron");
  modelCell.append(modelCellLabel, modelCellValue, modelCellChevron);

  const effortCell = doc.createElement("button");
  effortCell.type = "button";
  effortCell.setAttribute("role", "menuitem");
  effortCell.className = "rsi-model-cell";
  effortCell.dataset.action = "select-effort";
  effortCell.hidden = true;
  const effortCellLabel = doc.createElement("span");
  effortCellLabel.className = "rsi-model-cell-label";
  const effortCellValue = doc.createElement("span");
  effortCellValue.className = "rsi-model-cell-value";
  const effortCellChevron = icon(doc, "chevron-right");
  effortCellChevron.classList.add("rsi-model-cell-chevron");
  effortCell.append(effortCellLabel, effortCellValue, effortCellChevron);

  const pluginEntries = doc.createElement("div");
  pluginEntries.className = "rsi-model-plugin-options";
  rootPane.append(modelCell, effortCell, teamCell, pluginEntries);

  const modelPane = doc.createElement("div");
  modelPane.className = "rsi-model-pane-list";
  modelPane.setAttribute("role", "group");
  modelPane.hidden = true;
  const status = doc.createElement("p");
  status.className = "rsi-muted-note rsi-model-status";
  status.setAttribute("role", "status");
  const configureButton = doc.createElement("button");
  configureButton.type = "button";
  configureButton.className = "rsi-btn-ghost rsi-model-configure";
  configureButton.onclick = () => {
    menu.hidePopover();
    opts.configure();
  };
  let picker: SearchableModelPicker | undefined;

  const effortPane = doc.createElement("div");
  effortPane.className = "rsi-model-pane-effort";
  effortPane.setAttribute("role", "menu");
  effortPane.hidden = true;

  type PaneKind = "root" | "model" | "effort" | "detail";
  let currentPane: PaneKind = "root";
  let detailView: {
    origin: HTMLElement | null;
    host: HTMLElement;
    dispose(): void;
  } | undefined;
  let current: ModelMenuView | undefined;
  let isOpen = false;
  let menuValueSlot: SlotOutletController | undefined;
  let stopMenuValueWatch: (() => void) | undefined;
  let menuValueRoute: ModelRefWire | undefined;
  let menuValueText = "";

  function clearMenuValueSlot() {
    stopMenuValueWatch?.();
    stopMenuValueWatch = undefined;
    menuValueSlot?.dispose();
    menuValueSlot = undefined;
    menuValueRoute = undefined;
    menuValueText = "";
  }

  function ensureMenuValueWatch() {
    if (
      !isOpen ||
      menuValueSlot ||
      stopMenuValueWatch ||
      !menuValueRoute ||
      !labelSlot?.slots.activeSessionId
    ) {
      return;
    }
    stopMenuValueWatch = labelSlot.slots.subscribe(labelSlot.handle.name, () => {
      if (isOpen && labelSlot.slots.contributionsFor(labelSlot.handle.name).length > 0) {
        showMenuValue(menuValueText, menuValueRoute);
      }
    });
  }

  function showMenuValue(text: string, selected: ModelRefWire | undefined) {
    const hasContributions = Boolean(
      selected &&
        labelSlot?.slots.activeSessionId &&
        labelSlot.slots.contributionsFor(labelSlot.handle.name).length > 0,
    );
    if (Boolean(menuValueSlot) === hasContributions && menuValueRoute === selected && menuValueText === text) {
      ensureMenuValueWatch();
      return;
    }
    clearMenuValueSlot();
    menuValueRoute = selected;
    menuValueText = text;
    if (hasContributions && selected && labelSlot) {
      menuValueSlot = mountModelLabel(labelSlot.handle, modelCellValue, selected, "menu", true, text);
    } else {
      modelCellValue.textContent = text;
      ensureMenuValueWatch();
    }
  }

  function closeMenu(restoreFocus = false, selectionFocus = false) {
    if (selectionFocus) trigger.dataset.selectionFocus = "";
    if (menu.matches(":popover-open")) menu.hidePopover();
    if (restoreFocus) trigger.focus();
  }

  function controls(active: () => boolean) {
    return {
      locked: trigger.disabled,
      dismiss() {
        if (!active()) return;
        closeMenu(true, false);
      },
      reportFailure(message: string) {
        if (active()) reportFailure(message);
      },
    };
  }

  function teardownDetail() {
    const active = detailView;
    if (!active) return;
    detailView = undefined;
    active.dispose();
    active.host.remove();
  }

  function showModels(view: ModelMenuView) {
    if (!picker) {
      picker = createSearchableModelPicker({
        doc,
        labels: labelSlot,
        onSelect(ref) {
          const route = current?.route;
          closeMenu(true, true);
          if (route?.deployment !== ref.deployment || route.model !== ref.model) chooseModel(ref, null);
        },
      });
      modelPane.append(status, picker.container, configureButton);
    }
    picker.update(view.models, view.route ?? null, view.displayNames);
    status.textContent = view.statusText;
    status.hidden = !view.statusText;
    if (!view.canConfigure && doc.activeElement === configureButton) {
      if (picker.container.hidden) trigger.focus();
      else picker.focusInitial();
    }
    configureButton.hidden = !view.canConfigure;
    configureButton.textContent = t("composer.model.configure");
    return picker;
  }

  function setPane(kind: PaneKind, focusOrigin?: HTMLElement | null) {
    if (kind !== "detail") teardownDetail();
    if (currentPane === "model" && kind !== "model") picker?.close(true);
    if (currentPane === "effort" && kind !== "effort") effortPane.replaceChildren();
    currentPane = kind;
    menu.dataset.pane = kind;
    rootPane.hidden = kind !== "root";
    modelPane.hidden = kind !== "model";
    effortPane.hidden = kind !== "effort";
    if (kind === "root") {
      menu.setAttribute("aria-label", t("composer.model.menuAria"));
      if (focusOrigin) {
        (focusOrigin.isConnected && !focusOrigin.hidden ? focusOrigin : modelCell).focus();
      }
    } else if (kind === "model") {
      menu.setAttribute("aria-label", t("composer.model.rowLabel"));
      showModels(current!).focusInitial();
    } else if (kind === "effort") {
      menu.setAttribute("aria-label", t("composer.effort.label"));
      const checked = effortPane.querySelector<HTMLElement>('[aria-checked="true"]:not(:disabled)');
      (checked ?? effortPane.querySelector<HTMLElement>("button:not(:disabled)") ?? trigger).focus();
    }
  }

  function openDetail(origin: HTMLElement | null, title: string, content: HTMLElement | null, pluginKey?: string, focusTarget?: () => HTMLElement | null) {
    teardownDetail();
    const detail = doc.createElement("div");
    detail.className = "rsi-model-pane-detail";
    detail.setAttribute("role", "group");
    detail.setAttribute("aria-label", title);
    detail.tabIndex = -1;
    let paneOutlet: SlotOutletController | undefined;
    if (content) detail.append(content);
    menu.append(detail);
    detailView = {
      origin,
      host: detail,
      dispose() {
        paneOutlet?.dispose();
        if (content && content.parentNode === detail) content.remove();
      },
    };
    setPane("detail");
    menu.setAttribute("aria-label", title);
    if (pluginKey !== undefined && panesSlot) {
      paneOutlet = panesSlot.mountOutlet(detail, {
        visible: false,
        entryKey: pluginKey,
        props: controls,
        fallback: () => {
          setPane("root", origin);
          return null;
        },
        focusOnRemoval: () => detail.focus(),
      });
      paneOutlet.show(true);
    }
    const target = focusTarget?.() ?? detail.querySelector<HTMLElement>(
      'input:not(:disabled), button:not(:disabled), [tabindex="0"]',
    );
    (target ?? detail).focus();
  }

  function renderEffortOptions() {
    effortPane.replaceChildren();
    if (!current?.route || !current.effortProfile?.supported.length) return;
    const {route: target, effortProfile: profile, effortValue} = current;
    const effective = effortValue ?? profile.default ?? null;
    const includeDefault = !profile.default || !profile.supported.includes(profile.default);
    const levels: (string | null)[] = includeDefault ? [null, ...profile.supported] : [...profile.supported];
    for (const level of levels) {
      const choice = doc.createElement("button");
      choice.type = "button";
      choice.className = "rsi-model-option";
      choice.setAttribute("role", "menuitemradio");
      choice.dataset.effort = level ?? "";
      const checked = level === null ? effortValue === null : effective === level;
      choice.setAttribute("aria-checked", String(checked));
      const label = doc.createElement("span");
      label.className = "rsi-model-option-label";
      label.textContent = level ?? t("composer.effort.default");
      const check = doc.createElement("span");
      check.className = "rsi-model-check";
      check.setAttribute("aria-hidden", "true");
      if (checked) check.append(icon(doc, "check"));
      choice.append(label, check);
      choice.onclick = () => {
        if (!choice.isConnected) return;
        closeMenu(true, true);
        if (!checked) chooseModel(target, level);
      };
      effortPane.append(choice);
    }
  }

  const pluginOptions = optionsSlot?.mountOutlet(pluginEntries, {
    visible: false,
    focusOnRemoval: () => trigger.focus(),
    props: active => ({
      ...controls(active),
      openPane({key, title}: {key:string; title:string}) {
        if (!active() || !panesSlot) return;
        const origin = pluginEntries.querySelector<HTMLElement>(`[data-model-menu-pane="${CSS.escape(key)}"]`);
        openDetail(origin, title, null, key);
      },
    }),
  });

  modelCell.onclick = () => setPane("model");
  effortCell.onclick = () => {
    renderEffortOptions();
    setPane("effort");
  };

  trigger.addEventListener("blur", () => {
    delete trigger.dataset.selectionFocus;
  });

  function stepModelMenu(event: KeyboardEvent) {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const scope = currentPane === "root" ? rootPane : currentPane === "effort" ? effortPane :
      currentPane === "model" && event.currentTarget === trigger ? picker?.listbox : null;
    if (!scope) return;
    moveMenuFocus(event, scope.querySelectorAll<HTMLButtonElement>(
      'button:enabled:is([role="menuitem"], [role="menuitemradio"], [role="option"], [data-model-menu-pane])',
    ));
  }

  trigger.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing || !menu.matches(":popover-open")) return;
    stepModelMenu(event);
  });

  menu.addEventListener("toggle", event => {
    if (event.newState === "open" && currentPane === "model") picker?.reveal();
  });

  menu.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    const canBackToRoot = currentPane === "detail" || (currentPane !== "root" && current?.route !== undefined);
    if (event.key === "Escape") {
      if (canBackToRoot) {
        event.preventDefault();
        event.stopPropagation();
        const origin = currentPane === "detail"
          ? detailView?.origin ?? null
          : currentPane === "effort" ? effortCell : modelCell;
        setPane("root", origin);
      }
      return;
    }
    if (event.key === "Tab" && event.shiftKey && canBackToRoot) {
      event.preventDefault();
      const origin = currentPane === "detail"
        ? detailView?.origin ?? null
        : currentPane === "effort" ? effortCell : modelCell;
      setPane("root", origin);
      return;
    }
    stepModelMenu(event);
  });

  return {
    update(view: ModelMenuView) {
      const changedEffort = view.route !== current?.route || view.effortProfile !== current?.effortProfile ||
        view.effortValue !== current?.effortValue;
      current = view;
      modelCellLabel.textContent = t("composer.model.rowLabel");
      showMenuValue(view.routeLabel, view.route);
      effortCellLabel.textContent = t("composer.effort.label");
      effortCell.hidden = !view.route || !view.effortProfile?.supported.length;
      if (!effortCell.hidden) {
        effortCellValue.textContent = view.effortValue ?? view.effortProfile?.default ?? t("composer.effort.default");
      }
      if (currentPane === "model") showModels(view);
      if (currentPane === "effort" && changedEffort) {
        if (effortCell.hidden) setPane("root", modelCell);
        else renderEffortOptions();
      }
      if (currentPane === "detail" && detailView?.origin?.hidden) {
        setPane("root", modelCell);
      }
      if (currentPane === "root" && !view.route && menu.matches(":popover-open")) {
        setPane("model");
      }
    },
    open() {
      if (!rootPane.parentNode) menu.replaceChildren(rootPane, modelPane, effortPane);
      isOpen = true;
      ensureMenuValueWatch();
      pluginOptions?.show(true);
      setPane(current?.route ? "root" : "model");
    },
    hide() {
      isOpen = false;
      teardownDetail();
      clearMenuValueSlot();
      pluginOptions?.show(false);
      effortPane.replaceChildren();
      menu.replaceChildren();
      picker?.dispose();
      picker = undefined;
      current = undefined;
      currentPane = "root";
      menu.dataset.pane = "root";
    },
    openBuiltinPane(origin: HTMLElement, title: string, content: HTMLElement, focusTarget?: () => HTMLElement | null) {
      openDetail(origin, title, content, undefined, focusTarget);
    },
    dispose() {
      this.hide();
      pluginOptions?.dispose();
    },
  };
}
