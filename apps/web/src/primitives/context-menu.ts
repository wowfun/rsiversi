import { moveMenuFocus } from "./menu-navigation.ts";

export interface ContextAction {
  readonly id: string;
  readonly label: string;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly onSelect: () => void | Promise<void>;
}

export function isMenuKey(event: KeyboardEvent) {
  return (event.key === "ContextMenu" || event.key === "F10" && event.shiftKey)
    && !event.ctrlKey && !event.altKey && !event.metaKey && !event.repeat && !event.isComposing;
}

export function createContextMenu(doc: Document) {
  const menu = doc.createElement("div");
  menu.className = "rsi-context-menu";
  // The opening right-button release can light-dismiss an auto popover in Firefox.
  menu.popover = "manual";
  menu.tabIndex = -1;
  menu.setAttribute("role", "menu");
  let opener: HTMLElement | undefined;
  let release: (() => void) | undefined;

  function close() {
    if (opener) menu.hidePopover();
  }
  function dismiss() {
    const trigger = opener;
    close();
    trigger?.focus({preventScroll:true});
  }
  function keepFocusVisible() {
    const active = doc.activeElement;
    if (active && menu.contains(active)) active.scrollIntoView({block:"nearest", inline:"nearest"});
  }
  function outside(event: Event) {
    const node = event.target as Node;
    if (!menu.contains(node) && !opener!.contains(node)) close();
  }
  menu.addEventListener("beforetoggle", event => {
    if (event.newState !== "closed") return;
    doc.defaultView!.removeEventListener("resize", keepFocusVisible);
    doc.removeEventListener("pointerdown", outside, true);
    doc.removeEventListener("focusin", outside, true);
    if (opener!.hasAttribute("aria-haspopup")) opener!.setAttribute("aria-expanded", "false");
    opener = undefined;
    menu.onclick = null;
    release?.();
    release = undefined;
    menu.replaceChildren();
  });
  menu.onkeydown = event => {
    if (event.defaultPrevented || event.isComposing) return;
    if (event.key === "Escape" || event.key === "Tab") {
      if (event.key === "Escape") event.preventDefault();
      event.stopPropagation();
      dismiss();
    } else moveMenuFocus(event);
  };

  function open(trigger: HTMLElement, actions: readonly ContextAction[], point?: MouseEvent,
    mount?: (host: HTMLElement, dismiss: () => void) => () => void) {
    if (!point && opener === trigger) return dismiss();
    close();
    if (!actions.length) return;
    opener = trigger;
    if (trigger.hasAttribute("aria-haspopup")) trigger.setAttribute("aria-expanded", "true");
    menu.setAttribute("aria-label", trigger.getAttribute("aria-label") || trigger.title);
    for (const action of actions) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = action.danger ? "rsi-context-menu-item is-danger" : "rsi-context-menu-item";
      button.setAttribute("role", "menuitem");
      button.dataset.menuAction = action.id;
      button.textContent = action.label;
      if (action.disabled) button.disabled = true;
      menu.append(button);
    }
    menu.onclick = event => {
      const item = (event.target as Element).closest<HTMLButtonElement>("[data-menu-action]");
      if (item?.parentElement !== menu) return;
      const action = actions.find(action => action.id === item.dataset.menuAction)!;
      dismiss();
      void action.onSelect();
    };
    if (!menu.isConnected) doc.body.append(menu);
    menu.showPopover();
    if (mount) {
      const cleanup = mount(menu, dismiss);
      if (!opener) return cleanup();
      release = cleanup;
    }
    const rect = point && (point.clientX || point.clientY) ? null : trigger.getBoundingClientRect();
    menu.style.setProperty("--menu-x", (rect ? rect.left : point!.clientX) + "px");
    menu.style.setProperty("--menu-y", (rect ? rect.bottom + 4 : point!.clientY) + "px");
    doc.defaultView!.addEventListener("resize", keepFocusVisible);
    doc.addEventListener("pointerdown", outside, true);
    doc.addEventListener("focusin", outside, true);
    (menu.querySelector<HTMLButtonElement>("button:enabled") ?? menu).focus();
  }

  return {open, close, get opener() { return opener; }, dispose() { close(); menu.remove(); }};
}
