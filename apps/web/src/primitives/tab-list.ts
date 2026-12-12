/** Use manual activation when selecting a tab starts work (for example a terminal). */
export function tabList(doc: Document, activation: "auto" | "manual" = "auto"): HTMLElement {
  const list = doc.createElement("div");
  list.setAttribute("role", "tablist");
  list.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
    const tab = event.target as HTMLElement;
    if (tab.getAttribute("role") !== "tab") return;
    const vertical = list.ariaOrientation === "vertical";
    const forward = event.key === (vertical ? "ArrowDown" : "ArrowRight");
    const back = event.key === (vertical ? "ArrowUp" : "ArrowLeft");
    if (!forward && !back && event.key !== "Home" && event.key !== "End") return;
    event.preventDefault();
    event.stopPropagation();
    const tabs = list.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    const index = Array.prototype.indexOf.call(tabs, tab);
    const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
      : (index + (forward ? 1 : -1) + tabs.length) % tabs.length;
    const button = tabs[next]!;
    tab.tabIndex = -1;
    button.tabIndex = 0;
    button.focus();
    if (activation === "auto") button.click();
  });
  return list;
}
