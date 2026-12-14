import { t } from "../kernel/i18n.ts";
import { matchesTitle, type WorkspaceLabel } from "../models/navigation.ts";
import type { WorkbenchController, WorkspaceItem } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";

export function workspaceSwitcher(doc: Document, controller: WorkbenchController,
  labels: (workspaces: WorkspaceItem[]) => ReadonlyMap<string, WorkspaceLabel>, addWorkspace: () => void) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost rsi-workspace-chip";
  const title = doc.createElement("span");
  const chevron = icon(doc, "chevron-down");
  button.append(icon(doc, "folder-open"), title, chevron);
  const menu = doc.createElement("div");
  menu.className = "rsi-workspace-menu";
  menu.popover = "auto";
  menu.setAttribute("role", "group");

  function sync() {
    if (menu.matches(":popover-open")) menu.hidePopover();
    const {workspaces, activeSessionId, activeWorkspaceId} = controller.store.getSnapshot();
    button.hidden = !!activeSessionId;
    if (button.hidden) return;
    const active = activeWorkspaceId && labels(workspaces).get(activeWorkspaceId);
    const label = t("workspace.choose");
    const empty = !workspaces.length;
    button.dataset.action = empty ? "choose-workspace" : "select-blank-workspace";
    button.popoverTargetElement = empty ? null : menu;
    button.onclick = empty ? addWorkspace : null;
    chevron.style.display = empty ? "none" : "";
    button.value = activeWorkspaceId ?? "";
    button.title = active ? active.path : label;
    title.textContent = active ? active.name : label;
    button.setAttribute("aria-label", active ? label + " · " + title.textContent : label);
    menu.setAttribute("aria-label", label);
  }

  menu.onbeforetoggle = event => {
    if (event.newState === "closed") {
      if (menu.contains(doc.activeElement)) button.focus();
      menu.onkeydown = null;
      menu.replaceChildren();
      return;
    }
    const {workspaces, activeWorkspaceId} = controller.store.getSnapshot();
    const list = doc.createElement("div");
    list.className = "rsi-workspace-choices";
    const add = doc.createElement("button");
    add.type = "button";
    add.append(icon(doc,"plus"), t("workspace.add"));
    add.onclick = () => {
      menu.hidePopover();
      addWorkspace();
    };
    const rows: {item:HTMLButtonElement; title:string; path:string}[] = [];
    let selectedItem: HTMLButtonElement | undefined;
    for (const [id, row] of labels(workspaces)) {
      const item = doc.createElement("button");
      item.type = "button";
      item.value = id;
      const selected = activeWorkspaceId === id;
      item.setAttribute("aria-pressed", String(selected));
      item.title = row.path;
      const name = doc.createElement("span");
      name.textContent = row.title;
      item.append(icon(doc,"folder"), name);
      if (row.detail) {
        const suffix = doc.createElement("small");
        suffix.textContent = row.detail;
        item.append(suffix);
      }
      if (selected) {
        selectedItem = item;
        item.append(icon(doc, "check"));
      }
      item.onclick = () => {
        menu.hidePopover();
        if (!selected) controller.selectWorkspace(id, "blank");
      };
      list.append(item);
      rows.push({item, title:row.title.toLowerCase(), path:item.title.toLowerCase()});
    }
    let visible = rows.map(row => row.item);
    const search = rows.length > 1 ? doc.createElement("input") : null;
    if (search) {
      search.setAttribute("role", "searchbox");
      search.placeholder = t("workspace.search");
      search.setAttribute("aria-label", search.placeholder);
      search.autofocus = !doc.defaultView?.matchMedia("(pointer: coarse)").matches;
      const empty = doc.createElement("div");
      empty.setAttribute("role", "status");
      empty.textContent = t("workspace.noMatches");
      empty.hidden = true;
      list.append(empty);
      search.oninput = () => {
        const query = search.value.trim().toLowerCase();
        visible = [];
        for (const {item,title,path} of rows) {
          item.hidden = !matchesTitle(title,query) && !path.includes(query);
          if (!item.hidden) visible.push(item);
        }
        empty.hidden = visible.length > 0;
        list.scrollTop = 0;
      };
      const field = doc.createElement("label");
      field.className = "rsi-search-field";
      field.append(icon(doc, "search"), search);
      menu.append(field);
    }
    if (!search?.autofocus) (selectedItem ?? visible[0]!).autofocus = true;
    menu.append(list,add);
    menu.onkeydown = event => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.target === search && event.key === "Enter") {
        event.preventDefault();
        visible[0]?.click();
        return;
      }
      if (event.target === search && (event.key === "Home" || event.key === "End")) return;
      if (!["ArrowDown","ArrowUp","Home","End"].includes(event.key)) return;
      event.preventDefault();
      const end = visible.length;
      const index = event.target === add ? end : visible.findIndex(item => item === event.target);
      const next = event.key === "Home" ? 0 : event.key === "End" ? end
        : event.key === "ArrowDown" ? (index + 1) % (end + 1) : index <= 0 ? end : index - 1;
      (visible[next] ?? add).focus();
    };
  };
  return {button, menu, sync};
}
