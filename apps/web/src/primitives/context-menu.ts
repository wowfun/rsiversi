import { t } from "../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "./icon.ts";
import { moveMenuFocus } from "./menu-navigation.ts";

interface MenuItem {
  readonly id: string;
  readonly label: string;
  readonly icon?: WorkbenchIcon;
  readonly current?: boolean;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly separatorBefore?: boolean;
}

export type ContextCommand = MenuItem & {readonly onSelect: () => void | Promise<void>};
export type ContextAction = ContextCommand | (MenuItem & {readonly children: readonly ContextCommand[]});

export function isMenuKey(event: KeyboardEvent) {
  return (event.key === "ContextMenu" || event.key === "F10" && event.shiftKey)
    && !event.ctrlKey && !event.altKey && !event.metaKey && !event.repeat && !event.isComposing;
}

export function createContextMenu(doc: Document) {
  const win = doc.defaultView!;
  const menu = panel();
  let opener: HTMLElement | undefined;
  let atPointer = false;
  let release: (() => void) | undefined;
  let child: {popup: HTMLElement; parent: HTMLButtonElement; back: HTMLButtonElement} | undefined;
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;

  function panel() {
    const popup = doc.createElement("div");
    popup.className = "rsi-context-menu";
    // The opening right-button release can light-dismiss an auto popover in Firefox.
    popup.popover = "manual";
    popup.tabIndex = -1;
    popup.setAttribute("role", "menu");
    popup.onkeydown = onKey;
    return popup;
  }

  function close() {
    if (opener) menu.hidePopover();
  }
  function dismiss() {
    // Closing first can hide a row action that relies on :focus-within.
    opener?.focus({preventScroll:true});
    close();
  }
  function hideChild(restore = false) {
    clearTimeout(hoverTimer);
    if (!child) return;
    const {parent, popup} = child;
    child = undefined;
    delete menu.dataset.childPage;
    parent.setAttribute("aria-expanded", "false");
    popup.remove();
    if (restore) parent.focus({preventScroll:true});
  }
  function position(popup: HTMLElement, x: number, y: number) {
    popup.style.setProperty("--menu-x", x + "px");
    popup.style.setProperty("--menu-y", y + "px");
  }
  function adjacentX(box: DOMRect, width: number) {
    const right = box.right + 4;
    return right + width <= win.innerWidth - 8 ? right : box.left - width - 4;
  }
  function placeChild(hover = false) {
    const {popup, parent, back} = child!;
    const box = menu.getBoundingClientRect();
    const x = adjacentX(box, popup.offsetWidth);
    if (x < 8) {
      if (hover) return hideChild();
      menu.dataset.childPage = "";
      back.hidden = false;
      position(popup, box.left, box.top);
    } else {
      delete menu.dataset.childPage;
      if (doc.activeElement === back) firstCommand(popup).focus();
      back.hidden = true;
      position(popup, x, parent.getBoundingClientRect().top - 4);
    }
  }
  function anchor(trigger: HTMLElement) {
    const rect = trigger.getBoundingClientRect();
    const host = menu.parentElement!;
    if (host !== doc.body) {
      const x = adjacentX(host.getBoundingClientRect(), menu.offsetWidth);
      if (x >= 8) return position(menu, x, rect.top - 4);
    }
    position(menu, rect.left, rect.bottom + 4);
  }
  function keepFocusVisible() {
    if (!atPointer && opener) anchor(opener);
    if (child) placeChild();
    const active = doc.activeElement;
    if (active && (menu.contains(active) || child?.popup.contains(active))) {
      active.scrollIntoView({block:"nearest", inline:"nearest"});
    }
  }
  function outside(event: Event) {
    const node = event.target as Node;
    if (!menu.contains(node) && !child?.popup.contains(node) && !opener!.contains(node)) close();
  }
  menu.addEventListener("beforetoggle", event => {
    if (event.newState !== "closed") return;
    hideChild();
    win.removeEventListener("resize", keepFocusVisible);
    doc.removeEventListener("pointerdown", outside, true);
    doc.removeEventListener("focusin", outside, true);
    if (opener!.hasAttribute("aria-haspopup")) opener!.setAttribute("aria-expanded", "false");
    opener = undefined;
    menu.onclick = menu.onpointerover = menu.onpointerleave = null;
    release?.();
    release = undefined;
    menu.replaceChildren();
  });
  function onKey(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing) return;
    if (event.key === "Tab" || event.key === "Escape" ||
        event.key === "ArrowLeft" && (child || menu.parentElement !== doc.body)) {
      if (event.key !== "Tab") event.preventDefault();
      event.stopPropagation();
      if (event.key !== "Tab" && child) hideChild(true);
      else dismiss();
    } else if (event.key === "ArrowRight" && (event.target as HTMLElement).ariaHasPopup === "menu") {
      event.preventDefault();
      (event.target as HTMLElement).click();
    } else {
      if (event.currentTarget === menu) hideChild();
      moveMenuFocus(event);
    }
  }

  function choice(action: MenuItem) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = action.danger ? "rsi-context-menu-item is-danger" : "rsi-context-menu-item";
    button.setAttribute("role", "menuitem");
    button.dataset.menuAction = action.id;
    if (action.icon) {
      const glyph = doc.createElement("span");
      glyph.setAttribute("aria-hidden", "true");
      glyph.append(icon(doc, action.icon));
      button.append(glyph, doc.createTextNode(action.label));
    } else {
      button.textContent = action.label;
    }
    if (action.current) {
      button.setAttribute("aria-current", "true");
      button.append(icon(doc,"check"));
    }
    if (action.disabled) button.disabled = true;
    if ("children" in action) {
      button.setAttribute("aria-haspopup", "menu");
      button.setAttribute("aria-expanded", "false");
      button.append(icon(doc, "chevron-down"));
    }
    return button;
  }
  const firstCommand = (popup: HTMLElement) =>
    popup.querySelector<HTMLButtonElement>("button:enabled:not([hidden]):not([data-menu-back])") ?? popup;

  function showChild(parent: HTMLButtonElement, commands: readonly ContextCommand[], hover: boolean) {
    clearTimeout(hoverTimer);
    if (child?.parent !== parent) {
      hideChild();
      const popup = panel();
      popup.classList.add("rsi-submenu");
      popup.setAttribute("aria-label", parent.textContent);
      const back = choice({id:"back",label:t("workspace.back")});
      delete back.dataset.menuAction;
      back.dataset.menuBack = "";
      back.hidden = true;
      back.prepend(icon(doc,"back"));
      back.onclick = () => hideChild(true);
      popup.append(back, ...commands.map(choice));
      popup.onclick = event => {
        const item = (event.target as Element).closest<HTMLButtonElement>("[data-menu-action]");
        if (item && popup === child?.popup) {
          const action = commands.find(command => command.id === item.dataset.menuAction)!;
          dismiss();
          void action.onSelect();
        }
      };
      popup.onpointerenter = () => clearTimeout(hoverTimer);
      menu.parentElement!.append(popup);
      popup.showPopover();
      child = {popup, parent, back};
      parent.setAttribute("aria-expanded","true");
      placeChild(hover);
    }
    if (!hover && child) firstCommand(child.popup).focus();
  }

  function open(trigger: HTMLElement, actions: readonly ContextAction[], point?: MouseEvent,
    mount?: (host: HTMLElement, dismiss: () => void) => () => void) {
    if (!point && opener === trigger) return dismiss();
    close();
    if (!actions.length) return;
    opener = trigger;
    if (trigger.hasAttribute("aria-haspopup")) trigger.setAttribute("aria-expanded", "true");
    menu.setAttribute("aria-label", trigger.getAttribute("aria-label") || trigger.title);
    for (const action of actions) {
      if (action.separatorBefore && menu.childElementCount > 0) {
        const sep = doc.createElement("hr");
        sep.className = "rsi-context-menu-sep";
        sep.setAttribute("role", "separator");
        menu.append(sep);
      }
      menu.append(choice(action));
    }
    function select(event: MouseEvent, hover: boolean) {
      const item = (event.target as Element).closest<HTMLButtonElement>("[data-menu-action]");
      if (item?.parentElement !== menu || item.disabled) return;
      const action = actions.find(action => action.id === item.dataset.menuAction)!;
      if ("children" in action) showChild(item, action.children, hover);
      else if (hover) hideChild();
      else {
        dismiss();
        void action.onSelect();
      }
    }
    menu.onclick = event => select(event, false);
    if (actions.some(action => "children" in action)) {
      menu.onpointerover = event => {
        if (event.pointerType === "touch" || !win.matchMedia("(any-hover: hover)").matches) return;
        clearTimeout(hoverTimer);
        hoverTimer = setTimeout(() => select(event, true), 140);
      };
      menu.onpointerleave = () => clearTimeout(hoverTimer);
    }
    // An auto popover dismisses on pointer-up outside its DOM subtree.
    const host = trigger.closest(":popover-open") ?? doc.body;
    if (menu.parentElement !== host) host.append(menu);
    menu.showPopover();
    if (mount) {
      const cleanup = mount(menu, dismiss);
      if (!opener) return cleanup();
      release = cleanup;
    }
    atPointer = Boolean(point && (point.clientX || point.clientY));
    if (atPointer) position(menu, point!.clientX, point!.clientY);
    else anchor(trigger);
    win.addEventListener("resize", keepFocusVisible);
    doc.addEventListener("pointerdown", outside, true);
    doc.addEventListener("focusin", outside, true);
    firstCommand(menu).focus();
  }

  return {open, close, get opener() { return opener; }, dispose() { close(); menu.remove(); }};
}
