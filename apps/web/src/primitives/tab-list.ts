/** A tab list with direct button children. Selection follows focus along its axis. */
export function tabList(doc: Document): HTMLElement {
  const list = doc.createElement("div");
  list.setAttribute("role", "tablist");
  list.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
    const tab = event.target as HTMLElement;
    if (tab.parentElement !== list) return;
    let next: Element | null;
    switch (event.key) {
      case "ArrowRight":
      case "ArrowLeft":
      case "ArrowDown":
      case "ArrowUp": {
        const verticalKey = event.key === "ArrowDown" || event.key === "ArrowUp";
        if (verticalKey !== (list.ariaOrientation === "vertical")) return;
        next = event.key === "ArrowRight" || event.key === "ArrowDown"
          ? tab.nextElementSibling ?? list.firstElementChild
          : tab.previousElementSibling ?? list.lastElementChild;
        break;
      }
      case "Home": next = list.firstElementChild; break;
      case "End": next = list.lastElementChild; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    const button = next as HTMLButtonElement;
    button.focus();
    button.click();
  });
  return list;
}
