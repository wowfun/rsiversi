import { t } from "../../kernel/i18n.ts";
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

export interface SearchableModelPicker {
  readonly container: HTMLDivElement;
  readonly searchInput: HTMLInputElement;
  readonly listbox: HTMLDivElement;
  update(
    models: readonly ModelRefWire[],
    selected: ModelRefWire | null,
    describeCached: (ref: ModelRefWire) => LanguageModelDescriptionWire | undefined,
  ): void;
  reveal(): void;
  close(): void;
  dispose(): void;
}

export interface SearchableModelPickerOptions {
  doc: Document;
  onSelect: (ref: ModelRefWire) => void;
}

/**
 * Searchable model candidate list with capability badges mounted inside `.rsi-model-menu`.
 * Automatically stays hidden when `models.length === 0` so empty-catalog menus expose
 * zero extra buttons or comboboxes.
 */
export function createSearchableModelPicker(options: SearchableModelPickerOptions): SearchableModelPicker {
  const { doc, onSelect } = options;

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
  let describeFn: (ref: ModelRefWire) => LanguageModelDescriptionWire | undefined = () => undefined;
  let highlighted = 0;
  let navigated: ModelRefWire | undefined;
  let visible: readonly ModelRefWire[] = [];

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

  function renderList(): void {
    searchInput.placeholder = t("composer.model.search");
    searchInput.setAttribute("aria-label", t("composer.model.search"));
    listbox.setAttribute("aria-label", t("composer.model.label"));
    searchInput.removeAttribute("aria-activedescendant");
    visible = filterModelCandidates(allModels, searchInput.value);
    listbox.replaceChildren();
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
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-model-candidate";
      btn.setAttribute("role", "option");
      btn.id = `rsi-model-option-${index}`;
      btn.tabIndex = -1;
      const active = selectedRef?.deployment === entry.deployment && selectedRef.model === entry.model;
      if (active) selected = index;
      if (navigated?.deployment === entry.deployment && navigated.model === entry.model) cursor = index;
      btn.setAttribute("aria-selected", String(active));
      btn.classList.toggle("is-active", active);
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

      const badges = deriveModelCapabilityBadges(describeFn(entry));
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

      btn.onclick = () => {
        if (btn.parentNode === listbox) choose(entry);
      };
      listbox.append(btn);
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
    update(models, selected, describeCached) {
      allModels = models;
      selectedRef = selected;
      describeFn = describeCached;
      renderList();
    },
    close() {
      searchInput.value = "";
      searchInput.removeAttribute("aria-activedescendant");
      highlighted = 0;
      allModels = [];
      selectedRef = null;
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
