import { t } from "../kernel/i18n.ts";
import type { ShortcutRegistry } from "../kernel/shortcuts.ts";
import { icon } from "../primitives/icon.ts";

export function openKeyboardShortcuts(
  root: HTMLElement, shortcuts: ShortcutRegistry, isCompositionKey: (event: KeyboardEvent) => boolean,
): void {
  if (root.querySelector("dialog.rsi-shortcuts[open]")) return;
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-shortcuts";
  const header = doc.createElement("header");
  const title = doc.createElement("h2");
  title.id = "rsi-shortcuts-title";
  title.textContent = t("shortcuts.title");
  dialog.setAttribute("aria-labelledby", title.id);
  const close = doc.createElement("button");
  close.type = "button";
  close.setAttribute("aria-label", t("settings.close"));
  close.textContent = "×";
  close.addEventListener("click", () => dialog.close());
  header.append(title, close);
  const searchBar = doc.createElement("div");
  searchBar.className = "rsi-shortcut-search";
  const search = doc.createElement("input");
  search.setAttribute("role", "searchbox");
  search.enterKeyHint = "search";
  search.autofocus = true;
  search.placeholder = t("shortcuts.search");
  search.setAttribute("aria-label", search.placeholder);
  const clearSearch = doc.createElement("button");
  clearSearch.type = "button";
  clearSearch.textContent = "×";
  clearSearch.setAttribute("aria-label", t("shortcuts.clearSearch"));
  searchBar.append(icon(doc, "search"), search, clearSearch);
  const list = doc.createElement("dl");
  const empty = doc.createElement("p");
  empty.setAttribute("role", "status");
  empty.textContent = t("shortcuts.noMatches");
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  let recording: {id: string; expected: string} | undefined;
  let saving = false;

  function filter() {
    const query = search.value.toLowerCase().replace(/[\s+]/g, "");
    let matched = false;
    for (const row of list.children) {
      const entry = row as HTMLElement;
      entry.hidden = !entry.dataset.search!.includes(query);
      if (!entry.hidden) matched = true;
    }
    clearSearch.hidden = !search.value;
    empty.hidden = matched;
  }

  search.addEventListener("input", () => {
    if (recording) {
      recording = undefined;
      status.textContent = "";
      render();
    } else filter();
  });
  clearSearch.addEventListener("click", () => {
    search.value = "";
    filter();
    search.focus();
  });

  function render(focusId?: string) {
    list.replaceChildren();
    for (const row of shortcuts.bindings()) {
      const name = doc.createElement("dt");
      name.textContent = row.label;
      const binding = doc.createElement("dd");
      const editable = row.defaultBinding !== "Escape";
      const keys = editable ? doc.createElement("button") : doc.createElement("span");
      keys.className = "rsi-shortcut-keys";
      if (keys instanceof HTMLButtonElement) {
        keys.type = "button";
        keys.id = "rsi-shortcut-" + row.id;
        keys.dataset.shortcut = row.id;
        keys.setAttribute("aria-label", t("shortcuts.record", {action:row.label, keys:row.keys.join(" + ") || t("shortcuts.unassigned")}));
        keys.setAttribute("aria-pressed", String(recording?.id === row.id));
        keys.addEventListener("click", () => {
          if (saving) return;
          recording = {id: row.id, expected: row.binding};
          status.textContent = t("shortcuts.press");
          render(row.id);
        });
      }
      if (!row.keys.length) keys.textContent = t("shortcuts.unassigned");
      for (const key of row.keys) {
        const cap = doc.createElement("kbd");
        cap.textContent = key;
        keys.append(cap, " ");
      }
      binding.append(keys);
      if (recording?.id === row.id && row.binding) {
        const clear = doc.createElement("button");
        clear.type = "button";
        clear.className = "rsi-btn-ghost";
        clear.textContent = t("shortcuts.clear");
        const expected = recording.expected;
        clear.addEventListener("click", () => void save(row.id, expected, ""));
        binding.append(clear);
      }
      if (row.binding !== row.defaultBinding) {
        const reset = doc.createElement("button");
        reset.type = "button";
        reset.className = "rsi-btn-ghost";
        reset.dataset.resetShortcut = row.id;
        reset.textContent = t("shortcuts.restore");
        reset.setAttribute("aria-label", t("shortcuts.restoreAction", {action:row.label}));
        reset.addEventListener("click", () => void save(row.id,row.binding,row.defaultBinding));
        binding.append(reset);
      }
      const entry = doc.createElement("div");
      entry.dataset.search = (row.label + " " + row.keys.join("")).toLowerCase().replace(/[\s+]/g, "");
      entry.append(name, binding);
      list.append(entry);
    }
    filter();
    if (focusId) doc.getElementById("rsi-shortcut-" + focusId)?.focus();
  }

  async function save(id: string, expected: string, value: string) {
    if (saving) return;
    saving = true;
    const result = await shortcuts.change(id, expected, value);
    saving = false;
    recording = undefined;
    if (!dialog.open) return;
    status.textContent = t("shortcuts." + result);
    render(id);
  }
  dialog.addEventListener("keydown", event => {
    if (!recording || isCompositionKey(event)) return;
    if (event.key === "Escape") {
      const id = recording.id;
      recording = undefined;
      status.textContent = "";
      event.preventDefault();
      render(id);
      return;
    }
    if (event.key === "Tab" || (event.target as HTMLElement | null)?.dataset.shortcut !== recording.id) return;
    event.preventDefault();
    if (event.repeat || ["Control","Meta","Alt","Shift","AltGraph"].includes(event.key)) return;
    const value = shortcuts.recorded(event);
    if (value) void save(recording.id,recording.expected,value);
    else status.textContent = t("shortcuts.invalid");
  });
  const changed = () => {
    const focusId = (doc.activeElement as HTMLElement | null)?.dataset.shortcut;
    render(focusId);
  };
  shortcuts.onBindingsChanged = changed;
  render();
  dialog.append(header, searchBar, list, empty, status);
  root.append(dialog);
  dialog.addEventListener("close", () => {
    if (shortcuts.onBindingsChanged === changed) shortcuts.onBindingsChanged = undefined;
    dialog.remove();
  }, {once: true});
  dialog.showModal();
}
