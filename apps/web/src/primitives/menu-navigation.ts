/** Navigate the enabled choices in a popover, including after a window resize. */
export function moveMenuFocus(event: KeyboardEvent, visible?: readonly HTMLButtonElement[]) {
  if (event.ctrlKey || event.altKey || event.metaKey) return;
  const {key} = event;
  if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
  const buttons = visible ?? (event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>("button:enabled");
  if (!buttons.length) return;
  event.preventDefault();
  const last = buttons.length - 1;
  const index = Array.prototype.indexOf.call(buttons, event.target);
  const next = key === "Home" ? 0 : key === "End" ? last
    : key === "ArrowDown" ? (index === last ? 0 : index + 1) : (index <= 0 ? last : index - 1);
  const option = buttons[next]!;
  option.focus({preventScroll:true});
  option.scrollIntoView({block:"nearest"});
}
