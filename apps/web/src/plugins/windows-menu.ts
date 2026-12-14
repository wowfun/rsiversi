import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { localeStore, t } from "../kernel/i18n.ts";

export function createWindowsMenu(doc: Document, bridge: DesktopBridgeClient, navigation: HTMLButtonElement,
  start: () => void, settings: () => void, shortcuts: () => void, failed: () => void) {
  const root = doc.createElement("header");
  root.className = "rsi-window-bar";
  const headings = doc.createElement("div");
  headings.setAttribute("role", "menubar");
  const choices = doc.createElement("div");
  choices.popover = "auto";
  choices.className = "rsi-application-menu";
  choices.setAttribute("role", "menu");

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
  application.popoverTargetElement = choices;
  for (const heading of [application, edit]) {
    heading.setAttribute("aria-haspopup", "menu");
    heading.setAttribute("aria-expanded", "false");
  }

  function command(run: () => void) {
    const button = item(choices);
    button.onclick = () => {
      choices.hidePopover();
      application.focus();
      run();
    };
    return button;
  }
  const create = command(start);
  const configure = command(settings);
  const keys = command(shortcuts);
  const quit = command(() => void bridge.invoke({kind:"request_close"}).catch(failed));
  const items = [create, configure, keys, quit];
  create.autofocus = true;
  choices.onbeforetoggle = event => {
    application.setAttribute("aria-expanded", String(event.newState === "open"));
  };
  choices.onkeydown = event => {
    const current = items.findIndex(el => el === event.target);
    let next;
    switch (event.key) {
      case "ArrowDown": next = (current + 1) % items.length; break;
      case "ArrowUp": next = (current + items.length - 1) % items.length; break;
      case "Home": next = 0; break;
      case "End": next = items.length - 1; break;
      case "Tab": choices.hidePopover(); return;
      default: return;
    }
    event.preventDefault();
    items[next]!.focus();
  };

  // Mouse activation must leave the selection in its editor. When the user
  // enters the bar by keyboard, give focus back before opening the native menu.
  let editor: HTMLElement | undefined;
  root.addEventListener("focusin", event => {
    const from = event.relatedTarget;
    if (from instanceof Node && root.contains(from)) return;
    editor = from instanceof HTMLElement && from.matches("textarea, input, [contenteditable=true]") ? from : undefined;
  });
  edit.onmousedown = event => event.preventDefault();
  edit.onclick = async () => {
    if (root.contains(doc.activeElement)) editor?.focus({preventScroll:true});
    const rect = edit.getBoundingClientRect();
    const scale = window.devicePixelRatio;
    edit.setAttribute("aria-expanded", "true");
    try {
      await bridge.invoke({kind:"edit_menu", locale:localeStore.getSnapshot(),
        x:Math.round(rect.left * scale), y:Math.round(rect.bottom * scale)});
    } catch {
      failed();
    } finally {
      edit.setAttribute("aria-expanded", "false");
    }
  };
  headings.onkeydown = event => {
    const current = event.target === application ? application : edit;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      current.click();
      if (current === application && event.key === "ArrowUp") quit.focus();
    } else if (event.key === "ArrowRight" || event.key === "ArrowLeft" || event.key === "Home" || event.key === "End") {
      event.preventDefault();
      const next = event.key === "Home" || (event.key !== "End" && current === edit) ? application : edit;
      current.tabIndex = -1;
      next.tabIndex = 0;
      next.focus();
    }
  };

  function localize() {
    navigation.title = t("nav.toggle");
    navigation.setAttribute("aria-label", navigation.title);
    headings.setAttribute("aria-label", t("app.title"));
    application.textContent = t("desktop.application");
    choices.setAttribute("aria-label", application.textContent);
    edit.textContent = t("desktop.edit");
    create.textContent = t("nav.newSession");
    configure.textContent = t("nav.settings");
    keys.textContent = t("shortcuts.title");
    quit.textContent = t("desktop.quit");
  }
  localize();
  root.append(navigation, headings, choices);
  return {root, navigation, localize};
}
