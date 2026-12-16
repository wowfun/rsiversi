import { t } from "../kernel/i18n.ts";
import { matchesTitle, type WorkspaceLabel } from "../models/navigation.ts";
import type { WorkbenchController, WorkspaceItem } from "../models/session-store.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";
import { slotList } from "./slot-list.ts";

export function workspaceSwitcher(doc: Document, controller: WorkbenchController, slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined, labels: (workspaces: WorkspaceItem[]) => ReadonlyMap<string, WorkspaceLabel>, addWorkspace: () => void) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost rsi-workspace-chip";
  const title = doc.createElement("span");
  const chevron = icon(doc, "chevron-down");
  const marks = doc.createElement("span");
  marks.id = "rsi-workspace-marks";
  button.id = "rsi-workspace-choice";
  button.append(icon(doc, "folder-open"), title, chevron);
  const showMarks = slotList<string>(marks, slots, "conversation.hero.workspace.mark", (item, host) => {
    if (!marks.parentNode) {
      button.prepend(marks);
      button.setAttribute("aria-labelledby", marks.id + " " + button.id);
    }
    const dispose = slots.mountContribution(item, host, `workspace-mark:${item.pluginId}:${item.id}`);
    return () => {
      dispose();
      if (marks.childElementCount === 1) {
        marks.remove();
        button.removeAttribute("aria-labelledby");
      }
    };
  });
  const menu = doc.createElement("div");
  menu.className = "rsi-workspace-menu";
  menu.popover = "auto";
  menu.setAttribute("role", "group");

  let catalog: ReadonlyMap<string, WorkspaceLabel> | undefined;
  function sync(visible: boolean) {
    if (!visible) {
      // Detaching a popover can close it without a beforetoggle event.
      if (menu.firstChild) {
        if (menu.matches(":popover-open")) menu.hidePopover();
        else unmountMenu();
      }
      return showMarks(undefined);
    }
    const {workspaces, activeSessionId, activeWorkspaceId} = controller.store.getSnapshot();
    const names = labels(workspaces);
    const id = activeWorkspaceId ?? "";
    const active = names.get(id);
    showMarks(active && activeSessionId ? activeSessionId : undefined);
    if (catalog === names && button.value === id) return;
    catalog = names;
    if (menu.matches(":popover-open")) menu.hidePopover();
    const label = t("workspace.choose");
    const empty = !workspaces.length;
    button.dataset.action = empty ? "choose-workspace" : "select-blank-workspace";
    button.popoverTargetElement = empty ? null : menu;
    button.onclick = empty ? addWorkspace : null;
    chevron.style.display = empty ? "none" : "";
    button.value = id;
    button.title = active?.path ?? label;
    title.textContent = active?.name ?? label;
    button.setAttribute("aria-label", active ? label + " · " + active.name : label);
    menu.setAttribute("aria-label", label);
  }

  function pick(id: string) {
    menu.hidePopover();
    if (id !== button.value) controller.selectWorkspace(id, "blank");
  }

  function clearHandlers() {
    menu.onkeydown = menu.onclick = null;
  }

  const outlet = owner?.mountOutlet(menu, {
    visible:false,
    fallback:workspaceList,
    focusOnRemoval:() => button.focus(),
    props(live) {
      clearHandlers();
      return {
        open:true, anchorRef:{current:button}, selectedId:button.value || undefined,
        onPick(id: string) { if (live()) pick(id); },
        onClose() { if (live()) menu.hidePopover(); },
      };
    },
  });
  function unmountMenu() {
    if (menu.contains(doc.activeElement)) button.focus();
    clearHandlers();
    if (outlet) outlet.show(false);
    else menu.replaceChildren();
  }
  menu.onbeforetoggle = event => {
    if (event.newState === "closed") unmountMenu();
    else if (outlet) outlet.show(true);
    else menu.replaceChildren(workspaceList());
  };

  function workspaceList() {
    const {workspaces, activeWorkspaceId} = controller.store.getSnapshot();
    const content = doc.createDocumentFragment();
    const list = doc.createElement("div");
    list.className = "rsi-workspace-choices";
    const add = doc.createElement("button");
    add.type = "button";
    add.append(icon(doc,"plus"), t("workspace.add"));
    menu.onclick = event => {
      const item = event.target instanceof Element && event.target.closest("button");
      if (!item) return;
      if (item === add) {
        menu.hidePopover();
        addWorkspace();
      } else pick(item.value);
    };
    const rows: {item:HTMLButtonElement; title:string; path:string}[] = [];
    const visible: HTMLButtonElement[] = [];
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
      list.append(item);
      visible.push(item);
      rows.push({item, title:row.title.toLowerCase(), path:item.title.toLowerCase()});
    }
    visible.push(add);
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
        visible.length = 0;
        for (const {item,title,path} of rows) {
          item.hidden = !matchesTitle(title,query) && !path.includes(query);
          if (!item.hidden) visible.push(item);
        }
        empty.hidden = visible.length > 0;
        visible.push(add);
        list.scrollTop = 0;
      };
      const field = doc.createElement("label");
      field.className = "rsi-search-field";
      field.append(icon(doc, "search"), search);
      content.append(field);
    }
    if (!search?.autofocus) (selectedItem ?? visible[0]!).autofocus = true;
    content.append(list,add);
    menu.onkeydown = event => {
      if (event.target === search) {
        if (event.isComposing || event.keyCode === 229) return;
        if (event.key === "Enter") {
          event.preventDefault();
          if (visible[0] !== add) visible[0]!.click();
          return;
        }
        if (event.key === "Home" || event.key === "End") return;
      }
      moveMenuFocus(event, visible);
    };
    return content;
  }
  return {button, menu, sync};
}
