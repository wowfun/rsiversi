/** The caller supplies the explanation and mounts it beside its trigger. */
export function buttonTip(btn: HTMLButtonElement, className: string, hoverMs = 0) {
  const tip = btn.ownerDocument.createElement("span");
  tip.className = className;
  tip.popover = "auto";
  tip.setAttribute("role", "tooltip");
  btn.popoverTargetElement = tip;
  let pinned = false;
  let preview: number | undefined;
  const show = () => {
    if (!tip.matches(":popover-open")) tip.showPopover({source: btn});
  };
  const hide = () => tip.hidePopover();
  const hover = () => {
    // A passing pointer must not light-dismiss an unrelated popover.
    if (tip.isConnected && !tip.ownerDocument.querySelector(":popover-open")) show();
  };
  tip.onbeforetoggle = event => {
    clearTimeout(preview);
    if (event.newState === "closed") pinned = false;
  };
  btn.onfocus = show;
  btn.onblur = hide;
  btn.onpointerenter = event => {
    if (event.pointerType !== "mouse" || tip.matches(":popover-open")) return;
    if (hoverMs) preview = window.setTimeout(hover, hoverMs);
    else hover();
  };
  btn.onpointerleave = () => {
    clearTimeout(preview);
    if (!pinned && !btn.matches(":focus-visible")) hide();
  };
  btn.onclick = event => {
    // The first activation keeps a preview open. Later activation uses the native toggle.
    if (!pinned && tip.matches(":popover-open")) event.preventDefault();
    pinned = true;
  };
  btn.onkeydown = event => {
    if (event.key === "Escape" && tip.matches(":popover-open")) {
      event.preventDefault();
      event.stopPropagation();
      tip.hidePopover();
    }
  };
  return tip;
}
