import { t } from "../kernel/i18n.ts";
import type { ShortcutCommand, ShortcutGroup, ShortcutRegistry } from "../kernel/shortcuts.ts";
import { icon } from "../primitives/icon.ts";

const GROUPS: readonly ShortcutGroup[] = ["application", "input", "menus", "approval"];
const CORE_ACTION_ORDER = new Map<string, number>([
  "keyboard-shortcuts",
  "new-session",
  "sidebar.left.toggle",
  "search-history",
  "add-workspace",
  "rename-session",
  "fork-session",
  "archive-session",
  "open-settings",
  "increase-font-size",
  "decrease-font-size",
  "open-locally",
  "sidebar.right.toggle",
  "find.open",
].map((id, index) => [id, index]));

const NAV_KEYS = new Set(["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"]);
const autoFocusReleases = new WeakMap<HTMLElement, () => void>();

export function focusWithoutRing(element: HTMLElement, options?: FocusOptions): void {
  autoFocusReleases.get(element)?.();
  const release = () => {
    element.removeAttribute("data-rsi-automatic-focus");
    element.removeEventListener("blur", release);
    element.removeEventListener("keydown", navigate, true);
    autoFocusReleases.delete(element);
  };
  const navigate = (event: KeyboardEvent) => {
    if (!event.isComposing && !event.ctrlKey && !event.altKey && !event.metaKey && NAV_KEYS.has(event.key)) {
      release();
    }
  };
  autoFocusReleases.set(element, release);
  element.setAttribute("data-rsi-automatic-focus", "");
  element.addEventListener("blur", release);
  element.addEventListener("keydown", navigate, true);
  element.focus(options);
  if (!element.matches(":focus")) release();
}

function appendKeycaps(
  container: HTMLElement,
  doc: Document,
  labels: readonly string[],
  withPlus: boolean,
  pair = false,
): void {
  labels.forEach((label, idx) => {
    if (withPlus && idx > 0 && (!pair || idx < labels.length - 1)) {
      const sep = doc.createElement("span");
      sep.className = "rsi-shortcut-sep";
      sep.setAttribute("aria-hidden", "true");
      sep.textContent = "+";
      container.append(sep);
    }
    const cap = doc.createElement("kbd");
    cap.textContent = label;
    container.append(cap);
  });
}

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
  close.className = "rsi-shortcuts-close";
  close.setAttribute("aria-label", t("shortcuts.close"));
  close.append(icon(doc, "close"));
  close.addEventListener("click", () => dialog.requestClose());
  header.append(title, close);

  const searchRow = doc.createElement("div");
  searchRow.className = "rsi-shortcut-search-row";
  const searchBar = doc.createElement("div");
  searchBar.className = "rsi-shortcut-search";
  searchBar.setAttribute("role", "search");
  searchBar.setAttribute("aria-label", t("shortcuts.search"));
  const search = doc.createElement("input");
  search.setAttribute("role", "searchbox");
  search.enterKeyHint = "search";
  search.placeholder = t("shortcuts.search");
  search.setAttribute("aria-label", search.placeholder);
  const clearSearch = doc.createElement("button");
  clearSearch.type = "button";
  clearSearch.className = "rsi-shortcut-clear";
  clearSearch.hidden = true;
  clearSearch.append(icon(doc, "close"));
  clearSearch.setAttribute("aria-label", t("shortcuts.clearSearch"));
  searchBar.append(icon(doc, "search-sm"), search, clearSearch);
  searchRow.append(searchBar);

  const list = doc.createElement("div");
  list.className = "rsi-shortcut-list";
  const sections = new Map<ShortcutGroup, { section: HTMLElement; ul: HTMLUListElement }>();
  for (const group of GROUPS) {
    const section = doc.createElement("section");
    section.dataset.shortcutGroup = group;
    section.setAttribute("aria-label", t(`shortcuts.group.${group}`));
    if (group !== "application") {
      const heading = doc.createElement("h3");
      heading.className = "rsi-shortcut-group";
      heading.textContent = t(`shortcuts.group.${group}`);
      section.append(heading);
    }
    const ul = doc.createElement("ul");
    ul.className = "rsi-shortcut-rows";
    section.append(ul);
    section.hidden = true;
    list.append(section);
    sections.set(group, { section, ul });
  }

  const empty = doc.createElement("p");
  empty.className = "rsi-shortcut-empty";
  empty.setAttribute("role", "status");
  empty.textContent = t("shortcuts.noMatches");
  empty.hidden = true;
  list.append(empty);

  const status = doc.createElement("p");
  status.className = "rsi-shortcut-status";
  status.setAttribute("role", "status");

  const footer = doc.createElement("footer");
  const resetAll = doc.createElement("button");
  resetAll.type = "button";
  resetAll.append(icon(doc, "refresh-sm"), t("shortcuts.restoreAll"));
  const customCount = doc.createElement("span");
  customCount.className = "rsi-shortcut-modified-count";
  footer.append(resetAll, customCount);

  let recording: { id: string; expected: string; held?:{code:string; value:string} } | undefined;
  function setRecording(value?:typeof recording) {
    recording = value;
    shortcuts.setRecording(Boolean(value));
  }
  let saving = false;
  interface RenderedRow {
    entry: HTMLLIElement;
    command: ShortcutCommand;
    group: ShortcutGroup;
    label: string;
    alias: string;
    binding: string;
    expected?: string;
    modified: boolean;
  }
  const rowsById = new Map<string, RenderedRow>();

  dialog.addEventListener("cancel", event => {
    if (saving || recording) event.preventDefault();
    if (recording && !saving) {
      const id = recording.id;
      setRecording();
      status.textContent = "";
      render(id);
    }
  });

  dialog.addEventListener("pointerdown", event => {
    if (!recording || saving) return;
    const el = event.target instanceof Element ? event.target : null;
    if (el?.closest("button, input, a, [contenteditable]:not([contenteditable=false]), [data-inline-editor]")) return;
    event.preventDefault();
    setRecording();
    status.textContent = "";
    render();
    focusWithoutRing(dialog, { preventScroll: true });
  }, true);

  function filter() {
    const query = search.value.toLowerCase().replace(/[\s+]/g, "");
    let anyMatched = false;
    for (const group of GROUPS) {
      const { section, ul } = sections.get(group)!;
      let groupMatched = false;
      for (const child of ul.children) {
        const entry = child as HTMLElement;
        const hidden = Boolean(query) && !entry.dataset.search!.includes(query);
        if (entry.hidden !== hidden) entry.hidden = hidden;
        if (!hidden) groupMatched = true;
      }
      section.hidden = !groupMatched;
      if (groupMatched) anyMatched = true;
    }
    clearSearch.hidden = !search.value;
    empty.hidden = anyMatched;
  }

  search.addEventListener("input", () => {
    if (recording) {
      setRecording();
      status.textContent = "";
      render();
    } else {
      filter();
    }
  });
  clearSearch.addEventListener("click", () => {
    search.value = "";
    filter();
    search.focus();
  });

  function sortedCommands(): ShortcutCommand[] {
    return [...shortcuts.bindings()].sort((a, b) => {
      if (a.group !== b.group) return GROUPS.indexOf(a.group) - GROUPS.indexOf(b.group);
      const stopDelta = Number(a.id === "response.stop") - Number(b.id === "response.stop");
      if (stopDelta !== 0) return stopDelta;
      const orderA = a.order ?? CORE_ACTION_ORDER.get(a.id) ?? CORE_ACTION_ORDER.size;
      const orderB = b.order ?? CORE_ACTION_ORDER.get(b.id) ?? CORE_ACTION_ORDER.size;
      if (orderA !== orderB) return orderA - orderB;
      return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
    });
  }

  function render(focusId?: string) {
    const count = Object.keys(shortcuts.overrides).length;
    customCount.textContent = count ? t("shortcuts.modifiedCount", { count }) : "";
    resetAll.disabled = !count || saving;
    const ordered = sortedCommands();
    const activeIds = new Set<string>();
    const perGroupNodes = new Map<ShortcutGroup, HTMLLIElement[]>();
    for (const group of GROUPS) perGroupNodes.set(group, []);

    for (const row of ordered) {
      activeIds.add(row.id);
      const previous = rowsById.get(row.id);
      const expected = recording?.id === row.id ? recording.expected : undefined;
      const modified = row.id in shortcuts.overrides;
      const label = row.label();
      const alias = row.alias?.() ?? "";
      const value = row.binding;
      const unchanged = previous
        && previous.command === row
        && previous.group === row.group
        && previous.binding === value
        && previous.label === label
        && previous.alias === alias
        && previous.expected === expected
        && previous.modified === modified;
      if (unchanged) {
        perGroupNodes.get(row.group)!.push(previous.entry);
        continue;
      }

      const labels = row.fixedKeys ? [...row.fixedKeys] : shortcuts.keyLabels(row);
      const entry = doc.createElement("li");
      entry.className = "rsi-shortcut-row";
      const name = doc.createElement("span");
      name.className = "rsi-shortcut-label";
      name.textContent = label;
      const binding = doc.createElement("span");
      binding.className = "rsi-shortcut-binding";
      const editable = !row.fixed;

      let primaryButton: HTMLButtonElement | undefined;
      if (editable && expected !== undefined) {
        const inline = doc.createElement("div");
        inline.className = "rsi-shortcut-inline-editor";
        inline.dataset.inlineEditor = row.id;
        inline.setAttribute("role", "group");
        inline.setAttribute("aria-label", label);
        const controls = doc.createElement("div");
        controls.className = "rsi-shortcut-inline-controls";

        const resetBtn = doc.createElement("button");
        resetBtn.type = "button";
        resetBtn.className = "rsi-shortcut-inline-action";
        resetBtn.dataset.inlineReset = row.id;
        resetBtn.textContent = t("shortcuts.restore");
        resetBtn.setAttribute("aria-label", t("shortcuts.restoreAction", { action: label }));
        resetBtn.addEventListener("click", () => void save(row.id, expected, row.combo));
        controls.append(resetBtn);

        if (value) {
          const clear = doc.createElement("button");
          clear.type = "button";
          clear.className = "rsi-shortcut-inline-action";
          clear.dataset.clearShortcut = row.id;
          clear.textContent = t("shortcuts.clear");
          clear.addEventListener("click", () => void save(row.id, expected, ""));
          controls.append(clear);
        }

        const recorder = doc.createElement("button");
        recorder.type = "button";
        recorder.className = "rsi-shortcut-recorder";
        recorder.id = "rsi-shortcut-" + row.id;
        recorder.dataset.shortcut = row.id;
        recorder.setAttribute("aria-label", t("shortcuts.press"));
        recorder.setAttribute("aria-pressed", "true");
        recorder.textContent = t("shortcuts.press");
        recorder.addEventListener("click", () => { status.textContent = ""; });
        controls.append(recorder);
        primaryButton = recorder;

        inline.append(controls);
        binding.append(inline);
      } else if (editable) {
        const editWrap = doc.createElement("span");
        editWrap.className = "rsi-shortcut-edit-icon";
        editWrap.append(icon(doc, "edit-sm"));
        binding.append(editWrap);

        const keys = doc.createElement("button");
        keys.type = "button";
        keys.className = labels.length ? "rsi-shortcut-keys" : "rsi-shortcut-keys rsi-shortcut-unbound";
        keys.id = "rsi-shortcut-" + row.id;
        keys.dataset.shortcut = row.id;
        keys.setAttribute("aria-label", t("shortcuts.record", { action: label }));
        keys.setAttribute("aria-pressed", "false");
        keys.addEventListener("click", () => {
          if (saving) return;
          setRecording({ id: row.id, expected: value });
          status.textContent = "";
          render(row.id);
        });
        if (!labels.length) {
          keys.textContent = t("shortcuts.unassigned");
        } else {
          appendKeycaps(keys, doc, labels, shortcuts.usesPlusSeparator, !!row.keys?.secondCode);
        }
        binding.append(keys);
        primaryButton = keys;

        if (modified) {
          const reset = doc.createElement("button");
          reset.type = "button";
          reset.className = "rsi-shortcut-inline-action rsi-shortcut-row-reset";
          reset.dataset.resetShortcut = row.id;
          reset.textContent = t("shortcuts.restore");
          reset.setAttribute("aria-label", t("shortcuts.restoreAction", { action: label }));
          reset.addEventListener("click", () => void save(row.id, value, row.combo));
          binding.append(reset);
        }
      } else {
        const fixedKeys = doc.createElement("span");
        fixedKeys.className = "rsi-shortcut-fixed-keys";
        appendKeycaps(fixedKeys, doc, labels, shortcuts.usesPlusSeparator && !row.fixedKeys);
        binding.append(fixedKeys);
      }

      entry.dataset.search = (label + " " + alias + " " + labels.join("") + " " + value).toLowerCase().replace(/[\s+]/g, "");
      entry.append(name, binding);

      if (previous) {
        const focused = doc.activeElement as HTMLElement | null;
        const restore = !focusId && focused && previous.entry.contains(focused);
        previous.entry.replaceWith(entry);
        if (restore) {
          const action = focused.dataset.resetShortcut ? "[data-reset-shortcut]"
            : focused.dataset.inlineReset ? "[data-inline-reset]"
            : focused.dataset.clearShortcut ? "[data-clear-shortcut]" : null;
          const next = action ? entry.querySelector<HTMLElement>(action) : primaryButton;
          (next ?? primaryButton)?.focus();
        }
      }
      rowsById.set(row.id, { entry, command: row, group: row.group, label, alias, binding: value, expected, modified });
      perGroupNodes.get(row.group)!.push(entry);
    }

    for (const [id, old] of [...rowsById]) {
      if (!activeIds.has(id)) {
        old.entry.remove();
        rowsById.delete(id);
      }
    }
    for (const group of GROUPS) {
      const { ul } = sections.get(group)!;
      const desired = perGroupNodes.get(group)!;
      for (let i = 0; i < desired.length; i++) {
        const node = desired[i]!;
        if (ul.children[i] !== node) ul.insertBefore(node, ul.children[i] ?? null);
      }
    }
    filter();
    if (focusId) {
      const target = doc.getElementById("rsi-shortcut-" + focusId);
      if (target) focusWithoutRing(target);
    }
  }

  async function save(id: string, expected: string, value: string) {
    if (saving) return;
    saving = true;
    const result = await shortcuts.change(id, expected, value);
    saving = false;
    if (result === "saved" || result === "changed" || recording?.id !== id) setRecording();
    if (!dialog.open) return;
    if (Array.isArray(result)) {
      const commands = result.map(row => row.label()).join(", ");
      status.textContent = t("shortcuts.conflict", {commands});
    } else {
      status.textContent = t("shortcuts." + result);
    }
    render(id);
  }

  resetAll.addEventListener("click", () => {
    if (saving) return;
    const expected = shortcuts.overrides;
    setRecording();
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
    let confirmationClosed = false;
    const finishConfirmation = () => {
      if (confirmationClosed) return;
      confirmationClosed = true;
      confirmation.remove();
      if (!dialog.open) return;
      if (resetAll.disabled) {
        focusWithoutRing(search);
      } else {
        resetAll.focus();
      }
    };
    const cancel = doc.createElement("button");
    cancel.type = "button";
    cancel.className = "rsi-btn";
    cancel.textContent = t("settings.cancel");
    cancel.autofocus = true;
    cancel.onclick = () => {
      confirmation.close();
      finishConfirmation();
    };
    const accept = doc.createElement("button");
    accept.type = "button";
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
      finishConfirmation();
    };
    confirmation.addEventListener("cancel", event => { if (saving) event.preventDefault(); });
    confirmation.addEventListener("close", finishConfirmation, { once: true });
    actions.append(cancel, accept);
    confirmation.append(heading, description, notice, actions);
    dialog.append(confirmation);
    confirmation.showModal();
  });

  dialog.addEventListener("keydown", event => {
    if (!recording || saving || isCompositionKey(event)) return;
    if (event.key === "Escape") {
      const id = recording.id;
      setRecording();
      status.textContent = "";
      event.preventDefault();
      render(id);
      return;
    }
    if (event.key === "Tab" || (event.target as HTMLElement | null)?.dataset.shortcut !== recording.id) return;
    event.preventDefault();
    if (event.repeat || ["Control", "Meta", "Alt", "Shift", "AltGraph"].includes(event.key)) return;
    const held = recording.held;
    const value = shortcuts.recorded(event, held?.code);
    if (!value) {
      status.textContent = t("shortcuts.unsupported-key");
    } else if (shortcuts.runtime === "desktop" && !held) {
      recording.held = {code:event.code,value};
      status.textContent = t("shortcuts.chord");
    } else {
      recording.held = undefined;
      void save(recording.id, recording.expected, value);
    }
  });
  dialog.addEventListener("keyup", event => {
    if (!recording?.held || event.code !== recording.held.code) return;
    const {value} = recording.held;
    recording.held = undefined;
    void save(recording.id, recording.expected, value);
  });
  dialog.addEventListener("focusout", () => {
    if (!recording?.held) return;
    recording.held = undefined;
    status.textContent = "";
  });

  shortcuts.onBindingsChanged = () => render();
  render();
  dialog.append(header, searchRow, list, status, footer);
  root.append(dialog);
  dialog.addEventListener("close", () => {
    setRecording();
    if (shortcuts.onBindingsChanged) shortcuts.onBindingsChanged = undefined;
    dialog.remove();
  }, { once: true });
  dialog.showModal();
  focusWithoutRing(search);
}
