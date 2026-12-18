import type {SlotAuthorityHandle, SlotOutletController, SlotRegistry} from "../../kernel/slots.ts";
import { localeStore, t } from "../../kernel/i18n.ts";
import { formatTokenCount } from "../conversation/session-panel.ts";
import type {
  LanguageModelDescriptionWire,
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
) {
  const doc = menu.ownerDocument;
  const entries = doc.createElement("div");
  root.append(entries);
  menu.append(root);
  let leavePane: ((restore: boolean) => void) | undefined;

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

  function drill(key: string, title: string) {
    if (!panes || leavePane) return;
    const origin = entries.querySelector<HTMLElement>(`[data-model-menu-pane="${CSS.escape(key)}"]`);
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
      leavePane = undefined;
      back.onclick = detail.onkeydown = null;
      pane.dispose();
      detail.remove();
      root.hidden = false;
      if (restore) (origin?.isConnected ? origin : trigger).focus();
    }
    leavePane = close;
    back.onclick = () => close(true);
    detail.onkeydown = event => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key === "Escape" || (event.key === "Tab" && event.shiftKey && event.target === back)) {
        event.preventDefault();
        close(true);
      }
    };
    const pane = panes.mountOutlet(content, {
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
        if (active()) drill(key, title);
      },
    }),
  });
  return (open: boolean) => {
    if (!open) leavePane?.(false);
    actions?.show(open);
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
  listbox.id = "rsi-model-options";
  listbox.setAttribute("role", "listbox");
  searchInput.setAttribute("role", "combobox");
  searchInput.setAttribute("aria-controls", listbox.id);
  searchInput.setAttribute("aria-autocomplete", "list");
  searchInput.setAttribute("aria-expanded", "true");

  let allModels: readonly ModelRefWire[] = [];
  let selectedRef: ModelRefWire | null = null;
  let latestDescription: LanguageModelDescriptionWire | null = null;
  let locale = localeStore.getSnapshot();
  let highlighted = 0;
  let navigated: ModelRefWire | undefined;
  let visible: readonly ModelRefWire[] = [];
  let labels: SlotOutletController[] | undefined;
  let stopWatching: (() => void) | undefined;

  function labelOption(index: number, entry: ModelRefWire, selected: boolean) {
    const name = listbox.children[index]!.querySelector<HTMLElement>(".rsi-model-candidate-title > span")!;
    labels![index] = mountModelLabel(options.labels!.handle, name, entry, "option", selected);
  }

  // An unextended catalog needs only one listener, regardless of its size.
  function syncLabels() {
    const {slots, handle} = options.labels!;
    if (slots.contributionsFor(handle.name).length) {
      if (labels) return;
      labels = [];
      visible.forEach((entry, i) => labelOption(i, entry, matches(selectedRef, entry)));
    } else if (labels) {
      labels.forEach((label, i) => {
        label.dispose();
        label.element.hidden = false;
        label.element.textContent = visible[i]!.model;
      });
      labels = undefined;
    }
  }

  function reveal() {
    if (visible.length) listbox.children[highlighted]!.scrollIntoView({block:"nearest"});
  }

  function highlight(index: number) {
    listbox.children[highlighted]?.removeAttribute("data-highlighted");
    highlighted = index;
    const button = listbox.children[index]!;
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
    btn.id = `rsi-model-option-${index}`;
    btn.tabIndex = -1;
    btn.dataset.deployment = entry.deployment;
    btn.dataset.model = entry.model;

    const topRow = doc.createElement("span");
    topRow.className = "rsi-model-candidate-title";
    const name = doc.createElement("span");
    name.textContent = entry.model;
    const deployment = doc.createElement("span");
    deployment.className = "rsi-model-candidate-provider";
    deployment.textContent = entry.deployment;
    topRow.append(name, deployment);
    btn.append(topRow);
    btn.onclick = () => {
      if (btn.parentNode === listbox) choose(entry);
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
    visible = filterModelCandidates(allModels, searchInput.value);
    if (labels) while (labels.length > visible.length) labels.pop()!.dispose();
    if (!visible.length) searchInput.removeAttribute("aria-activedescendant");
    if (!previous.length || !visible.length) listbox.replaceChildren();
    while (listbox.childElementCount > visible.length) listbox.lastElementChild!.remove();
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
    visible.forEach((entry, index) => {
      const fresh = entry !== previous[index];
      const btn = fresh ? createOption(entry, index) : listbox.children[index]!;
      if (fresh) {
        if (index < previous.length) listbox.children[index]!.replaceWith(btn);
        else listbox.append(btn);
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
      if (!stopWatching && options.labels?.slots.activeSessionId) {
        stopWatching = options.labels.slots.subscribe(options.labels.handle.name, syncLabels);
        syncLabels();
      }
      const language = localeStore.getSnapshot();
      const refresh = language !== locale || models !== allModels;
      if (!refresh && latest === latestDescription && selected === selectedRef) return;
      const changed = latest !== latestDescription ? latest?.model : undefined;
      locale = language;
      latestDescription = latest;
      allModels = models;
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
      allModels = [];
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
