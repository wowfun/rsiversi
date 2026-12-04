import { t } from "../kernel/i18n.ts";
import type { ShortcutRegistry } from "../kernel/shortcuts.ts";

export function openKeyboardShortcuts(root: HTMLElement, shortcuts: ShortcutRegistry): void {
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
  close.className = "rsi-btn";
  close.textContent = t("settings.close");
  close.addEventListener("click", () => dialog.close());
  header.append(title, close);
  const list = doc.createElement("dl");
  for (const { label, keys } of shortcuts.bindings()) {
    const name = doc.createElement("dt");
    name.textContent = label;
    const binding = doc.createElement("dd");
    for (const key of keys) {
      const cap = doc.createElement("kbd");
      cap.textContent = key;
      binding.append(cap, " ");
    }
    list.append(name, binding);
  }
  dialog.append(header, list);
  root.append(dialog);
  dialog.addEventListener("close", () => dialog.remove(), {once: true});
  dialog.showModal();
}
