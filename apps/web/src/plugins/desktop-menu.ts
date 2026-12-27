import { icon } from "../primitives/icon.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { localeStore, t } from "../kernel/i18n.ts";

export function createDesktopMenu(doc: Document, bridge: DesktopBridgeClient, navigation: HTMLButtonElement,
  start: () => void, settings: () => void, shortcuts: () => void, failed: () => void) {
  const root = doc.createElement("header");
  root.className = "rsi-window-bar";
  const headings = doc.createElement("div");
  headings.setAttribute("role", "menubar");
  function item(parent: HTMLElement) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.setAttribute("role", "menuitem");
    button.tabIndex = -1;
    parent.append(button);
    return button;
  }
  const application = item(headings);
  const edit = item(headings);
  application.dataset.action = "application-menu";
  application.tabIndex = 0;
  for (const heading of [application, edit]) {
    heading.setAttribute("aria-haspopup", "menu");
    heading.setAttribute("aria-expanded", "false");
  }

  async function showMenu(heading: HTMLButtonElement, menu:"edit"|"application") {
    const rect = heading.getBoundingClientRect();
    const scale = window.devicePixelRatio;
    heading.setAttribute("aria-expanded", "true");
    try {
      const x = Math.round(rect.left * scale), y = Math.round(rect.bottom * scale);
      const terminal = menu === "edit" && doc.activeElement?.closest(".rsi-terminal-view");
      if (terminal) {
        terminal.dispatchEvent(new CustomEvent("rsi-terminal-menu", {bubbles:true, detail:{x,y}}));
        return;
      }
      const choice = await bridge.invoke({kind:"menu", menu, locale:localeStore.getSnapshot(), x, y});
      if (menu !== "application" || !heading.isConnected) return;
      heading.focus({preventScroll:true});
      if (choice === "new") start();
      if (choice === "settings") settings();
      if (choice === "shortcuts") shortcuts();
    } catch {
      failed();
    } finally {
      heading.setAttribute("aria-expanded", "false");
    }
  }
  application.onclick = () => void showMenu(application, "application");

  // Mouse activation must leave the selection in its editor. When the user
  // enters the bar by keyboard, give focus back before opening the native menu.
  let editor: HTMLElement | undefined;
  root.addEventListener("focusin", event => {
    const from = event.relatedTarget;
    if (from instanceof Node && root.contains(from)) return;
    editor = from instanceof HTMLElement && from.matches("textarea, input, [contenteditable]:not([contenteditable=false]), .rsi-terminal-view") ? from : undefined;
  });
  edit.onmousedown = event => event.preventDefault();
  edit.onclick = () => {
    if (root.contains(doc.activeElement)) editor?.focus({preventScroll:true});
    void showMenu(edit, "edit");
  };
  headings.onkeydown = event => {
    const current = event.target === application ? application : edit;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      current.click();
    } else if (event.key === "ArrowRight" || event.key === "ArrowLeft" || event.key === "Home" || event.key === "End") {
      event.preventDefault();
      const next = event.key === "Home" || (event.key !== "End" && current === edit) ? application : edit;
      current.tabIndex = -1;
      next.tabIndex = 0;
      next.focus();
    }
  };

  const controls = doc.createElement("div");
  controls.className = "rsi-window-controls";
  const commands = [
    ["minimize", "minimize"],
    ["maximize", "toggle_maximize"],
    ["close", "close_window"],
  ] as const;
  const buttons = commands.map(([name, kind]) => {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = "window-" + name;
    button.append(icon(doc, name));
    button.onclick = () => void bridge.invoke({kind}).catch(failed);
    controls.append(button);
    return button;
  });

  function localize() {
    buttons.forEach((button, i) => {
      button.title = t("desktop." + commands[i]![0]);
      button.setAttribute("aria-label", button.title);
    });
    navigation.title = t("nav.toggle");
    navigation.setAttribute("aria-label", navigation.title);
    headings.setAttribute("aria-label", t("app.title"));
    application.textContent = t("desktop.application");
    edit.textContent = t("desktop.edit");
  }
  localize();
  root.append(navigation, headings, controls);
  return {root, navigation, localize};
}
