/** A horizontal tab list with direct button children. Selection follows focus. */
export function tabList(doc: Document): HTMLElement {
  const list = doc.createElement("div");
  list.setAttribute("role", "tablist");
  list.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
    const tab = event.target as HTMLElement;
    if (tab.parentElement !== list) return;
    let next: Element | null;
    switch (event.key) {
      case "ArrowRight": next = tab.nextElementSibling ?? list.firstElementChild; break;
      case "ArrowLeft": next = tab.previousElementSibling ?? list.lastElementChild; break;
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
