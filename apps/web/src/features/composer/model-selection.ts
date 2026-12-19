import type {SlotAuthorityHandle, SlotOutletController, SlotRegistry} from "../../kernel/slots.ts";
import { localeStore, t } from "../../kernel/i18n.ts";
import { formatTokenCount } from "../conversation/session-panel.ts";
import type {
  LanguageModelDescriptionWire,
  ReasoningEffortProfileWire,
  ModelRefWire,
} from "../../models/setup-store.ts";

export interface ModelCapabilityBadge {
  kind: "vision" | "reasoning" | "tools" | "context";
  label: string;
}

export function deriveModelCapabilityBadges(
  description?: LanguageModelDescriptionWire | null,
): ModelCapabilityBadge[] {
  const profile = description?.profile;
  if (!profile) return [];
  const badges: ModelCapabilityBadge[] = [];
  if (profile.image_tool_result && profile.image_tool_result !== "none" && profile.image_tool_result !== false) {
    badges.push({ kind: "vision", label: t("composer.model.capVision") });
  }
  if (Array.isArray(profile.reasoning_efforts?.supported) && profile.reasoning_efforts.supported.length > 0) {
    badges.push({ kind: "reasoning", label: t("composer.model.capReasoning") });
  }
  if (profile.tool_dialect && profile.tool_dialect !== "none") {
    badges.push({ kind: "tools", label: t("composer.model.capTools") });
  }
  if (typeof profile.context_window_tokens === "number" && profile.context_window_tokens > 0) {
    badges.push({ kind: "context", label: formatTokenCount(profile.context_window_tokens) });
  }
  return badges;
}

export function filterModelCandidates(
  models: readonly ModelRefWire[],
  query: string,
): readonly ModelRefWire[] {
  const trimmed = query.trim().toLowerCase();
  if (!trimmed) return models;
  const terms = trimmed.split(/\s+/);
  return models.filter(entry => {
    const haystack = `${entry.deployment} ${entry.model}`.toLowerCase();
    return terms.every(term => haystack.includes(term));
  });
}

/** The catalog stays mounted so a detail pane can give its exact filter and focus back. */
export function createModelMenu(
  menu: HTMLElement, trigger: HTMLButtonElement, root: HTMLElement,
  options: SlotAuthorityHandle | undefined, panes: SlotAuthorityHandle | undefined,
  reportFailure: (message: string) => void,
  effort: HTMLButtonElement, chooseEffort: (model: ModelRefWire, value: string | null) => void,
) {
  const doc = menu.ownerDocument;
  const entries = doc.createElement("div");
  root.append(entries);
  menu.append(root);
  let activePane: {origin: HTMLElement | null; close(restore: boolean): void} | undefined;

  function controls(active: () => boolean) {
    return {
      locked: trigger.disabled,
      dismiss() {
        if (!active()) return;
        menu.hidePopover();
        trigger.focus();
      },
      reportFailure(message: string) {
        if (active()) reportFailure(message);
      },
    };
  }

  function drill(origin: HTMLElement | null, title: string, key?: string) {
    if (activePane) return;
    let pane: SlotOutletController | undefined;
    const detail = doc.createElement("div");
    detail.setAttribute("role", "group");
    detail.setAttribute("aria-label", title);
    const back = doc.createElement("button");
    back.type = "button";
    back.className = "rsi-btn-ghost";
    back.textContent = t("composer.model.back") + " · " + title;
    const content = doc.createElement("div");
    detail.append(back, content);
    root.hidden = true;
    menu.append(detail);
    back.focus();

    function close(restore: boolean) {
      activePane = undefined;
      back.onclick = detail.onkeydown = null;
      pane?.dispose();
      detail.remove();
      root.hidden = false;
      if (restore) (origin?.isConnected && !origin.hidden ? origin : trigger).focus();
    }
    activePane = {origin, close};
    back.onclick = () => close(true);
    detail.onkeydown = event => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key === "Escape" || (event.key === "Tab" && event.shiftKey && event.target === back)) {
        event.preventDefault();
        close(true);
      }
    };
    if (key === undefined || !panes) return {content, close};
    pane = panes.mountOutlet(content, {
      visible:false, entryKey:key, props:controls,
      fallback: () => { close(true); return null; },
      focusOnRemoval: () => back.focus(),
    });
    pane.show(true);
  }

  const actions = options?.mountOutlet(entries, {
    visible:false,
    focusOnRemoval: () => trigger.focus(),
    props: active => ({
      ...controls(active),
      openPane({key, title}: {key:string; title:string}) {
        if (active() && panes) drill(entries.querySelector(`[data-model-menu-pane="${CSS.escape(key)}"]`), title, key);
      },
    }),
  });
  let model: ModelRefWire | undefined;
  let profile: ReasoningEffortProfileWire | undefined;
  let selected: string | null;
  effort.onclick = () => {
    if (!profile || !model) return;
    const target = model;
    const detail = drill(effort, t("composer.effort.label"));
    if (!detail) return;
    for (const level of [null, ...profile.supported]) {
      const choice = doc.createElement("button");
      choice.className = "rsi-btn-ghost";
      choice.type = "button";
      choice.dataset.effort = level ?? "";
      choice.textContent = level ?? t("composer.effort.default") + (profile.default ? ` (${profile.default})` : "");
      choice.setAttribute("aria-pressed", String(level === selected));
      choice.onclick = () => {
        if (!choice.isConnected) return;
        detail.close(true);
        if (level !== selected) chooseEffort(target, level);
      };
      detail.content.append(choice);
      if (level === selected) choice.focus();
    }
  };

  return {
    updateEffort(route: ModelRefWire | undefined, options: ReasoningEffortProfileWire | undefined, value: string | null) {
      effort.hidden = !route || !options?.supported.length;
      if (route !== model || options !== profile || value !== selected) {
        if (activePane?.origin === effort) activePane.close(true);
        model = route;
        profile = options;
        selected = value;
      }
      if (!effort.hidden) {
        const current = value ?? options?.default ?? t("composer.effort.default");
        effort.textContent = t("composer.effort.label") + " · " + current;
      }
    },
    show(open: boolean) {
      if (!open) {
        activePane?.close(false);
        model = profile = undefined;
      }
      actions?.show(open);
    },
  };
}

export interface SearchableModelPicker {
  readonly container: HTMLDivElement;
  readonly searchInput: HTMLInputElement;
  readonly listbox: HTMLDivElement;
  update(
    models: readonly ModelRefWire[],
    selected: ModelRefWire | null,
    latest: LanguageModelDescriptionWire | null,
  ): void;
  reveal(): void;
  close(): void;
  dispose(): void;
}

export function mountModelLabel(handle: SlotAuthorityHandle, target: HTMLElement,
    entry: ModelRefWire, placement: "trigger" | "option", selected: boolean) {
  const {deployment, model} = entry;
  return handle.mountOutlet(target, {
    instanceId: placement === "trigger" ? "model-trigger" : target.closest("button")!.id,
    props: {
      provider: {id:deployment, name:deployment},
      model: {id:model, name:model},
      placement, selected,
    },
    fallback: () => target.ownerDocument.createTextNode(model),
  });
}

export interface SearchableModelPickerOptions {
  id?: string;
  labels?: {slots: SlotRegistry; handle: SlotAuthorityHandle};
  doc: Document;
  describeCached: (ref: ModelRefWire) => LanguageModelDescriptionWire | undefined;
  onSelect: (ref: ModelRefWire) => void;
}

/**
 * Searchable model candidate list with capability badges mounted inside `.rsi-model-menu`.
 * Automatically stays hidden when `models.length === 0` so empty-catalog menus expose
 * zero extra buttons or comboboxes.
 */
export function createSearchableModelPicker(options: SearchableModelPickerOptions): SearchableModelPicker {
  const { doc, onSelect, describeCached } = options;

  const container = doc.createElement("div");
  container.className = "rsi-model-picker-enhanced";
  container.hidden = true;

  const searchInput = doc.createElement("input");
  searchInput.type = "search";
  searchInput.className = "rsi-input rsi-model-search";
  searchInput.dataset.action = "search-models";
  searchInput.autocomplete = "off";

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
  let latestDescription: LanguageModelDescriptionWire | null = null;
  let locale = localeStore.getSnapshot();
  let highlighted = 0;
  let navigated: ModelRefWire | undefined;
  let visible: readonly ModelRefWire[] = [];
  let labels: SlotOutletController[] | undefined;
  let stopWatching: (() => void) | undefined;

  function labelOption(index: number, entry: ModelRefWire, selected: boolean) {
    const name = buttons[index]!.querySelector<HTMLElement>(".rsi-model-candidate-title > span")!;
    labels![index] = mountModelLabel(options.labels!.handle, name, entry, "option", selected);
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
    if (visible.length) buttons[highlighted]!.scrollIntoView({block:"nearest"});
  }

  function highlight(index: number) {
    buttons[highlighted]?.removeAttribute("data-highlighted");
    highlighted = index;
    const button = buttons[index]!;
    button.setAttribute("data-highlighted", "true");
    searchInput.setAttribute("aria-activedescendant", button.id);
  }

  function choose(entry: ModelRefWire) {
    navigated = undefined;
    onSelect(entry);
  }

  function renderBadges(btn: Element, entry: ModelRefWire) {
    const badges = deriveModelCapabilityBadges(describeCached(entry));
    if (badges.length) {
      const badgeRow = doc.createElement("span");
      badgeRow.className = "rsi-model-badges";
      for (const badge of badges) {
        const pill = doc.createElement("span");
        pill.className = `rsi-cap-badge rsi-cap-${badge.kind}`;
        pill.dataset.capability = badge.kind;
        pill.textContent = badge.label;
        badgeRow.append(pill);
      }
      btn.append(badgeRow);
    }
  }

  function createOption(entry: ModelRefWire, index: number) {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-model-candidate";
    btn.setAttribute("role", "option");
    btn.id = `${listbox.id}-${index}`;
    btn.tabIndex = -1;
    btn.dataset.deployment = entry.deployment;
    btn.dataset.model = entry.model;

    const topRow = doc.createElement("span");
    topRow.className = "rsi-model-candidate-title";
    const name = doc.createElement("span");
    name.textContent = entry.model;
    topRow.append(name);
    btn.append(topRow);
    btn.onclick = () => {
      if (buttons[index] === btn) choose(entry);
    };
    return btn;
  }

  function matches(route: ModelRefWire | null | undefined, entry: ModelRefWire) {
    return route?.deployment === entry.deployment && route.model === entry.model;
  }

  function renderList(refresh = false, changed?: ModelRefWire): void {
    const previous = visible;
    if (!searchInput.parentNode || refresh) {
      searchInput.placeholder = t("composer.model.search");
      searchInput.setAttribute("aria-label", searchInput.placeholder);
      listbox.setAttribute("aria-label", t("composer.model.label"));
    }
    visible = filterModelCandidates(grouped, searchInput.value);
    if (labels) while (labels.length > visible.length) labels.pop()!.dispose();
    if (!visible.length) searchInput.removeAttribute("aria-activedescendant");
    const layout = !visible.length || previous.length !== visible.length || visible.some((entry, i) => entry !== previous[i]);
    if (layout) listbox.replaceChildren();
    buttons.length = visible.length;
    container.hidden = allModels.length === 0;
    if (container.hidden) {
      container.replaceChildren();
      navigated = undefined;
      return;
    }
    if (!searchInput.parentNode) container.append(searchInput, listbox);

    if (!visible.length) {
      navigated = undefined;
      const empty = doc.createElement("p");
      empty.className = "rsi-muted-note";
      empty.textContent = t("composer.model.noMatches");
      listbox.append(empty);
      return;
    }

    let selected = 0;
    let cursor: number | undefined;
    let group: HTMLElement;
    visible.forEach((entry, index) => {
      const fresh = entry !== previous[index];
      if (fresh) buttons[index] = createOption(entry, index);
      const btn = buttons[index]!;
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
      if (fresh) {
        renderBadges(btn, entry);
      } else if (refresh || matches(changed, entry)) {
        btn.querySelector(".rsi-model-badges")?.remove();
        renderBadges(btn, entry);
      }

      const active = matches(selectedRef, entry);
      if (active) selected = index;
      if (matches(navigated, entry)) cursor = index;
      if (fresh || btn.getAttribute("aria-selected") !== String(active)) {
        if (labels) {
          labels[index]?.dispose();
          labelOption(index, entry, active);
        }
        btn.setAttribute("aria-selected", String(active));
      }
    });
    if (cursor === undefined) navigated = undefined;
    highlight(cursor ?? selected);
    if (doc.activeElement === searchInput) reveal();
  }

  searchInput.addEventListener("input", () => {
    navigated = undefined;
    renderList();
  });

  searchInput.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      const entry = visible[highlighted];
      if (entry) choose(entry);
    } else if (visible.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const count = visible.length;
      highlight((highlighted + (event.key === "ArrowDown" ? 1 : count - 1)) % count);
      navigated = visible[highlighted];
      reveal();
    }
  });

  return {
    reveal,
    container,
    searchInput,
    listbox,
    update(models, selected, latest) {
      if (!labels && !stopWatching && options.labels?.slots.activeSessionId) attachLabels();
      const language = localeStore.getSnapshot();
      const refresh = language !== locale || models !== allModels;
      if (!refresh && latest === latestDescription && selected === selectedRef) return;
      const changed = latest !== latestDescription ? latest?.model : undefined;
      locale = language;
      latestDescription = latest;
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
      renderList(refresh, changed);
    },
    close() {
      stopWatching?.();
      stopWatching = undefined;
      labels?.forEach(label => label.dispose());
      labels = undefined;
      searchInput.value = "";
      searchInput.removeAttribute("aria-activedescendant");
      highlighted = 0;
      allModels = grouped = [];
      buttons.length = 0;
      selectedRef = null;
      latestDescription = null;
      visible = [];
      navigated = undefined;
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
