/** A wheel dismissal can leave the keyboard on a trigger outside the scrollport. */
export function anchorMenu(trigger: HTMLElement, scroller: Element, dismiss: () => void) {
  trigger.scrollIntoView({block:"nearest", inline:"nearest"});
  // Ignore the pending event from bringing the trigger into view.
  const top = scroller.scrollTop;
  const moved = () => {
    if (scroller.scrollTop !== top) dismiss();
  };
  scroller.addEventListener("scroll", moved);
  return () => scroller.removeEventListener("scroll", moved);
}

/** Navigate the enabled choices in a popover, including after a window resize. */
export function moveMenuFocus(event: KeyboardEvent, choices?: ArrayLike<HTMLElement>) {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
    event.ctrlKey || event.altKey || event.metaKey) return;
  const {key} = event;
  if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
  const buttons = choices ?? (event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>("button:enabled");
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
