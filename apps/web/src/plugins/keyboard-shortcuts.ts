import { t } from "../kernel/i18n.ts";
import type { ShortcutCommand, ShortcutRegistry } from "../kernel/shortcuts.ts";
import { icon } from "../primitives/icon.ts";

export function toggleKeyboardShortcuts(
  root: HTMLElement, shortcuts: ShortcutRegistry, isCompositionKey: (event: KeyboardEvent) => boolean,
): void {
  const current = root.querySelector<HTMLDialogElement>("dialog.rsi-shortcuts[open]");
  if (current) {
    (current.querySelector<HTMLDialogElement>("dialog[open]") ?? current).requestClose();
    return;
  }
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
  close.addEventListener("click", () => dialog.requestClose());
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
  const footer = doc.createElement("footer");
  const resetAll = doc.createElement("button");
  resetAll.type = "button";
  resetAll.append(icon(doc, "restore"), t("shortcuts.restoreAll"));
  const customCount = doc.createElement("span");
  footer.append(resetAll, customCount);
  let recording: {id: string; expected: string} | undefined;
  let saving = false;
  const rows: {
    entry: HTMLElement; command: ShortcutCommand; label: string; alias: string; binding: string;
    expected?: string; modified: boolean;
  }[] = [];
  dialog.addEventListener("cancel", event => {
    if (saving || recording) event.preventDefault();
    if (recording && !saving) {
      const id = recording.id;
      recording = undefined;
      status.textContent = "";
      render(id);
    }
  });

  function filter() {
    const query = search.value.toLowerCase().replace(/[\s+]/g, "");
    let matched = false;
    for (const row of list.children) {
      const entry = row as HTMLElement;
      const hidden = !entry.dataset.search!.includes(query);
      if (entry.hidden !== hidden) entry.hidden = hidden;
      if (!hidden) matched = true;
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
    const count = Object.keys(shortcuts.overrides).length;
    customCount.textContent = count ? t("shortcuts.modifiedCount", {count}) : "";
    resetAll.disabled = !count || saving;
    let index = 0;
    for (const row of shortcuts.bindings()) {
      const previous = rows[index++];
      const expected = recording?.id === row.id ? recording.expected : undefined;
      const modified = row.id in shortcuts.overrides;
      const label = row.label();
      const alias = row.alias?.() ?? "";
      const value = row.binding;
      if (previous?.command === row && previous.binding === value && previous.label === label &&
          previous.alias === alias && previous.expected === expected && previous.modified === modified) continue;
      const labels = shortcuts.keyLabels(value);
      const name = doc.createElement("dt");
      name.textContent = label;
      const binding = doc.createElement("dd");
      const editable = row.combo !== "Escape";
      const keys = editable ? doc.createElement("button") : doc.createElement("span");
      keys.className = "rsi-shortcut-keys";
      if (keys instanceof HTMLButtonElement) {
        binding.append(icon(doc, "edit"));
        keys.type = "button";
        keys.id = "rsi-shortcut-" + row.id;
        keys.dataset.shortcut = row.id;
        keys.setAttribute("aria-label", t("shortcuts.record", {action:label, keys:labels.join(" + ") || t("shortcuts.unassigned")}));
        keys.setAttribute("aria-pressed", String(expected !== undefined));
        keys.addEventListener("click", () => {
          if (saving) return;
          recording = {id: row.id, expected: value};
          status.textContent = t("shortcuts.press");
          render(row.id);
        });
      }
      if (!labels.length) keys.textContent = t("shortcuts.unassigned");
      for (const key of labels) {
        const cap = doc.createElement("kbd");
        cap.textContent = key;
        keys.append(cap, " ");
      }
      binding.append(keys);
      if (expected !== undefined && value) {
        const clear = doc.createElement("button");
        clear.type = "button";
        clear.className = "rsi-btn-ghost";
        clear.dataset.clearShortcut = row.id;
        clear.textContent = t("shortcuts.clear");
        clear.addEventListener("click", () => void save(row.id, expected, ""));
        binding.append(clear);
      }
      if (modified) {
        const reset = doc.createElement("button");
        reset.type = "button";
        reset.className = "rsi-btn-ghost";
        reset.dataset.resetShortcut = row.id;
        reset.textContent = t("shortcuts.restore");
        reset.setAttribute("aria-label", t("shortcuts.restoreAction", {action:label}));
        reset.addEventListener("click", () => void save(row.id,value,row.combo));
        binding.append(reset);
      }
      const entry = doc.createElement("div");
      entry.dataset.search = (label + " " + alias + " " + labels.join("")).toLowerCase().replace(/[\s+]/g, "");
      entry.append(name, binding);
      if (previous) {
        const focused = doc.activeElement as HTMLElement | null;
        const restore = !focusId && focused && previous.entry.contains(focused);
        previous.entry.replaceWith(entry);
        if (restore) {
          const action = focused.dataset.resetShortcut ? "[data-reset-shortcut]" :
            focused.dataset.clearShortcut ? "[data-clear-shortcut]" : null;
          const next = action ? entry.querySelector<HTMLElement>(action) : keys;
          (next ?? keys).focus();
        }
      } else list.append(entry);
      rows[index - 1] = {entry, command:row, label, alias, binding:value, expected, modified};
    }
    while (rows.length > index) rows.pop()!.entry.remove();
    filter();
    if (focusId) doc.getElementById("rsi-shortcut-" + focusId)?.focus();
  }

  async function save(id: string, expected: string, value: string) {
    if (saving) return;
    saving = true;
    const result = await shortcuts.change(id, expected, value);
    saving = false;
    if (result === "saved" || result === "changed" || recording?.id !== id) recording = undefined;
    if (!dialog.open) return;
    status.textContent = t("shortcuts." + result);
    render(id);
  }
  resetAll.addEventListener("click", () => {
    if (saving) return;
    const expected = shortcuts.overrides;
    recording = undefined;
    status.textContent = "";
    render();
    const confirmation = doc.createElement("dialog");
    confirmation.className = "rsi-modal-form rsi-shortcut-confirm";
    const heading = doc.createElement("h2");
    heading.id = "rsi-shortcut-confirm-title";
    heading.textContent = t("shortcuts.confirmTitle");
    const description = doc.createElement("p");
    description.id = "rsi-shortcut-confirm-description";
    description.textContent = t("shortcuts.confirmDescription");
    confirmation.setAttribute("aria-labelledby", heading.id);
    confirmation.setAttribute("aria-describedby", description.id);
    const notice = doc.createElement("p");
    notice.setAttribute("role", "status");
    const actions = doc.createElement("div");
    const cancel = doc.createElement("button");
    cancel.className = "rsi-btn";
    cancel.textContent = t("settings.cancel");
    cancel.autofocus = true;
    cancel.onclick = () => confirmation.close();
    const accept = doc.createElement("button");
    accept.className = "rsi-btn rsi-btn-primary";
    accept.textContent = t("shortcuts.confirmRestore");
    accept.onclick = async () => {
      saving = cancel.disabled = accept.disabled = true;
      const result = await shortcuts.restoreDefaults(expected);
      saving = cancel.disabled = accept.disabled = false;
      if (!dialog.open) return;
      if (result === "unavailable") {
        notice.textContent = t("shortcuts.unavailable");
        accept.focus();
        return;
      }
      status.textContent = t(result === "saved" ? "shortcuts.restored" : "shortcuts.staleReset");
      render();
      confirmation.close();
    };
    confirmation.addEventListener("cancel", event => { if (saving) event.preventDefault(); });
    confirmation.addEventListener("close", () => {
      confirmation.remove();
      if (dialog.open) (resetAll.disabled ? search : resetAll).focus();
    }, {once:true});
    actions.append(cancel, accept);
    confirmation.append(heading, description, notice, actions);
    dialog.append(confirmation);
    confirmation.showModal();
  });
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
  shortcuts.onBindingsChanged = render;
  render();
  dialog.append(header, searchBar, list, empty, status, footer);
  root.append(dialog);
  dialog.addEventListener("close", () => {
    if (shortcuts.onBindingsChanged === render) shortcuts.onBindingsChanged = undefined;
    dialog.remove();
  }, {once: true});
  dialog.showModal();
}
