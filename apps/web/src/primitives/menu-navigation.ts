function isMenuKey(event: KeyboardEvent) {
  return !event.defaultPrevented && !event.isComposing && event.keyCode !== 229 &&
    !event.ctrlKey && !event.altKey && !event.metaKey;
}

const sidebarItems = ':is([role="menuitem"], [role="menuitemradio"]):not(:disabled)';

/** Both sidebar menus share the browser's dismissal and Desktop overlay handling. */
export function bindSidebarMenu(
  trigger: HTMLButtonElement, menu: HTMLElement, getScroller: () => Element,
  populate: () => void, release: () => void,
) {
  const doc = trigger.ownerDocument;
  const host = doc.defaultView!;
  trigger.popoverTargetElement = menu;
  trigger.setAttribute("aria-haspopup", "menu");
  trigger.setAttribute("aria-expanded", "false");
  menu.setAttribute("role", "menu");
  menu.popover = "auto";

  let scroller: Element;
  let top: number;
  function close() {
    if (menu.matches(":popover-open")) menu.hidePopover();
  }
  function moved() {
    if (scroller.scrollTop !== top) close();
  }
  // A press in a frame stays there. Firefox blurs the row, Chromium the window.
  function blurred() {
    const focus = doc.activeElement;
    if (focus instanceof HTMLIFrameElement && !menu.contains(focus)) close();
  }
  menu.onbeforetoggle = event => {
    if (event.newState === "open") {
      trigger.scrollIntoView({block:"nearest", inline:"nearest"});
      // Ignore the pending event from bringing the trigger into view.
      scroller = getScroller();
      top = scroller.scrollTop;
      scroller.addEventListener("scroll", moved);
      host.addEventListener("blur", blurred, true);
      trigger.setAttribute("aria-expanded", "true");
      populate();
    } else {
      scroller.removeEventListener("scroll", moved);
      host.removeEventListener("blur", blurred, true);
      release();
      trigger.setAttribute("aria-expanded", "false");
    }
  };
  menu.onkeydown = event => {
    if (event.key !== "Tab") {
      if (!event.shiftKey) moveMenuFocus(event, sidebarItems);
      return;
    }
    if (!isMenuKey(event)) return;
    const item = event.target;
    if (!(item instanceof HTMLElement) || (!event.shiftKey && !item.matches(sidebarItems))) return;
    event.preventDefault();
    if (event.shiftKey || item.ariaDisabled === "true") close();
    else if (!event.repeat) item.click();
  };
  return close;
}

/** Navigate the enabled choices in a popover, including after a window resize. */
export function moveMenuFocus(event: KeyboardEvent, choices: ArrayLike<HTMLElement> | string = "button:enabled") {
  if (!isMenuKey(event)) return;
  const {key} = event;
  if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
  const buttons = typeof choices === "string"
    ? (event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>(choices) : choices;
  if (!buttons.length) return;
  event.preventDefault();
  const forward = key === "ArrowDown" || key === "Home";
  let index = key === "Home" || key === "End" ? -1 : Array.prototype.indexOf.call(buttons, event.target);
  for (let tried = 0; tried < buttons.length; tried++) {
    index = forward ? (index + 1) % buttons.length : index <= 0 ? buttons.length - 1 : index - 1;
    const option = buttons[index]!;
    option.focus({preventScroll:true});
    if (option.ownerDocument.activeElement !== option) continue;
    option.scrollIntoView({block:"nearest"});
    return;
  }
}
