import {
  BUILTIN_RIGHT_DOCK_TABS, rightDockTabDatasetValue, rightDockTabEquals, truncateDockTabTitle,
  type DockLayoutState, type RightDockTab,
} from "../kernel/dockkit.ts";
import { t } from "../kernel/i18n.ts";
import type { RegisteredSlotContribution, SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { createContextMenu, isMenuKey, type ContextAction } from "../primitives/context-menu.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { tabList } from "../primitives/tab-list.ts";

export function inspectorKey(tab: RightDockTab) {
  return tab.kind === "plugin" ? tab.key : tab.kind === "builtin" ? tab.tab : tab.kind;
}

type ClosableTab = Extract<RightDockTab, {kind:"browser" | "document"}>;
type Tab = {button:HTMLButtonElement; current?:boolean; close?:HTMLButtonElement; title?:SlotOutletController};

export function mountInspectorStart(
  host:HTMLElement, plugins:ReadonlyMap<string,RegisteredSlotContribution>,
  select:(tab:RightDockTab)=>void, browser:()=>boolean, addBrowser:()=>void,
) {
  const doc = host.ownerDocument;
  host.classList.add("rsi-inspector-start");
  host.append(icon(doc,"compass"));
  function card(name:WorkbenchIcon, id:string, detail?:string) {
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.guide = id;
    const label = doc.createElement("span");
    label.textContent = t("guide." + id);
    if (detail) {
      const text = doc.createElement("small");
      text.textContent = t(detail);
      label.append(text);
    }
    button.append(icon(doc,name),label);
    host.append(button);
    return button;
  }
  const files = card("folder","files","guide.filesHint");
  files.onclick = () => select({kind:"builtin",tab:"files"});
  const terminal = card("terminal","terminal","guide.terminalHint");
  terminal.onclick = () => select({kind:"builtin",tab:"terminal"});
  const more = card("apps-add","more");
  more.setAttribute("aria-haspopup","menu");
  more.setAttribute("aria-expanded","false");
  more.setAttribute("aria-label",t("guide.more"));
  let menu:ReturnType<typeof createContextMenu> | undefined;
  more.onclick = () => {
    const actions: ContextAction[] = [];
    for (const tab of ["review","tasks"] as const) {
      actions.push({id:tab,label:t("dock." + tab),onSelect:()=>select({kind:"builtin",tab})});
    }
    if (browser()) actions.push({id:"browser",label:t("dock.newBrowser"),onSelect:addBrowser});
    for (const [key,item] of plugins) {
      actions.push({id:key,label:item.title?.trim() || item.id,onSelect:()=>{
        if (plugins.get(key) === item) select({kind:"plugin",key});
      }});
    }
    (menu ??= createContextMenu(doc)).open(more,actions);
  };
  return () => menu?.dispose();
}

function eachInspectorTab(state: DockLayoutState,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>,
  show: (tab: RightDockTab, title: string, pluginId?: string) => void) {
  for (const tab of BUILTIN_RIGHT_DOCK_TABS) show({kind:"builtin",tab}, t(`dock.${tab}`));
  for (const {id, target} of state.browserTabs) show({kind:"browser",id}, target?.title || t("dock.browser"));
  for (const item of state.documents) {
    show({kind:"document", id:item.id}, item.type === "file" ? item.name : t("history." + item.type));
  }
  for (const [key, item] of plugins) show({kind:"plugin",key}, item.title?.trim() || item.id, item.pluginId);
}

export function mountInspectorGuide(
  menu: HTMLElement, state: DockLayoutState,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>, handles: InstalledWorkbenchComposition["handles"] | undefined,
  choose: (tab: RightDockTab) => void, focusOnRemoval: () => void,
) {
  const doc = menu.ownerDocument;
  const choices: {
    tab: RightDockTab;
    button: HTMLButtonElement;
    entry: {tabId:string; title:string; selected:boolean};
  }[] = [];
  eachInspectorTab(state, plugins, (tab, title, pluginId) => {
    const tabId = rightDockTabDatasetValue(tab);
    const selected = state.rightOpen && rightDockTabEquals(state.rightTab, tab);
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.dockTab = tabId;
    if (pluginId) button.dataset.pluginId = pluginId;
    button.className = selected ? "rsi-btn is-active" : "rsi-btn-ghost";
    button.textContent = tab.kind === "builtin" ? title : truncateDockTabTitle(title);
    if (tab.kind !== "builtin") {
      button.title = title;
      button.setAttribute("aria-label", title);
    }
    button.onclick = () => { if (button.isConnected && menu.matches(":popover-open")) choose(tab); };
    choices.push({button, tab, entry:{tabId,title,selected}});
  });
  const owner = handles?.["sidebar.right.tab.guide"];
  if (!owner) {
    for (const {button} of choices) menu.append(button);
    return;
  }
  const entries = choices.map(choice => choice.entry);
  const group = doc.createElement("div");
  menu.append(group);
  const props = (valid: () => boolean) => ({
    entries,
    open(tabId: string) {
      if (!valid()) return;
      const choice = choices.find(item => item.entry.tabId === tabId);
      if (choice) choose(choice.tab);
    },
    dismiss() { if (valid()) menu.hidePopover(); },
  });
  return owner.mountOutlet(group, {
    props, focusOnRemoval,
    mountFallback(host) {
      const children: SlotOutletController[] = [];
      const rows = handles["sidebar.right.tab.guide.entry"];
      const actions = handles["sidebar.right.tab.guide.actions"];
      for (const {button, entry, tab} of choices) {
        if (!rows) {
          host.append(button);
          continue;
        }
        const row = doc.createElement("div");
        host.append(row);
        children.push(rows.mountOutlet(row, {
          entryKey:inspectorKey(tab), fallback:button, focusOnRemoval,
          props:valid => ({...entry, open() { if (valid()) choose(tab); }}),
        }));
      }
      if (actions) {
        const extra = doc.createElement("div");
        host.append(extra);
        children.push(actions.mountOutlet(extra, {props, focusOnRemoval}));
      }
      return () => { for (const item of children) item.dispose(); };
    },
  });
}

export function createInspectorTabs(doc: Document,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>, slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  actions: {
    select(tab: RightDockTab, keyboard: boolean): void;
    add(): void;
    hide(): void;
    close(tab: ClosableTab): void;
    icon(glyph: "plus" | "close", label: string, invoke: () => void): HTMLButtonElement;
  }) {
  const strip = tabList(doc, "manual");
  strip.className = "rsi-dock-tablist";
  strip.setAttribute("aria-label", t("dock.tabs"));
  strip.dataset.dockTablist = "true";
  const selected = () => strip.querySelector<HTMLButtonElement>('[aria-selected="true"]')!;
  const rows = new Map<string, Tab>();
  let add: HTMLButtonElement | undefined;
  const titles = handles["sidebar.right.pane.tab.title"];
  let menu: ReturnType<typeof createContextMenu> | undefined;

  function openMenu({button, current}: Tab, tab: RightDockTab, event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented) return;
    event.preventDefault();
    const commands: ContextAction[] = [];
    if (!current) commands.push({id:"show", label:t("dock.showTab"), onSelect:() => actions.select(tab, true)});
    if (tab.kind === "browser" || tab.kind === "document") {
      commands.push({id:"close-tab", label:t("dock.closeTab"), onSelect:() => closeTab(tab)});
    } else if (current) {
      commands.push({id:"hide", label:t("dock.hidePanel"), onSelect:actions.hide});
    }

    menu ??= createContextMenu(doc);
    menu.open(button, commands, event instanceof MouseEvent ? event : undefined, (host, dismiss) => {
      const sessionId = slots.activeSessionId;
      const owner = handles["contextMenu.content"];
      if (!sessionId || !owner) return () => {};
      const target = {kind:"tab", value:{sessionId, tab:{
        tabId:button.dataset.dockStripTab!, title:button.title, selected:current,
      }}};
      const extra = doc.createElement("div");
      host.append(extra);
      const focusOnRemoval = () => host.querySelector("button")!.focus();
      return owner.mountOutlet(extra, {
        entryKey:"tab", focusOnRemoval,
        props:valid => ({target, dismiss() { if (valid()) dismiss(); }}),
        mountFallback(container) {
          const items = handles["sidebar.right.tab.menu.item"];
          if (!items) return;
          const list = doc.createElement("div");
          container.append(list);
          return items.mountOutlet(list, {
            focusOnRemoval,
            props:valid => ({tab:target.value.tab, dismiss() { if (valid()) dismiss(); }}),
          }).dispose;
        },
      }).dispose;
    });
  }

  function closeTab(tab: ClosableTab) {
    actions.close(tab);
    doc.getElementById("rsi-inspector-selected")?.focus();
  }

  function create(tab: RightDockTab, tabId: string): Tab {
    const button = doc.createElement("button");
    button.type = "button";
    button.setAttribute("role", "tab");
    button.dataset.dockStripTab = tabId;
    button.className = "rsi-dock-tab";
    button.onclick = event => {
      if (row.current) strip.closest<HTMLElement>("[popover]")?.hidePopover();
      else actions.select(tab, event.detail === 0);
    };
    button.oncontextmenu = event => openMenu(row, tab, event);
    button.onkeydown = event => { if (isMenuKey(event)) openMenu(row, tab, event); };
    const row: Tab = {button};
    if (tab.kind === "browser" || tab.kind === "document") {
      button.onauxclick = event => {
        if (event.button !== 1) return;
        event.preventDefault();
        actions.close(tab);
      };
      const close = row.close = actions.icon("close", "", () => closeTab(tab));
      close.className = "rsi-dock-tab-close";
      close.dataset[tab.kind === "browser" ? "closeBrowserTab" : "closeDocumentTab"] = tab.id;
    }
    rows.set(tabId, row);
    return row;
  }

  function update(state: DockLayoutState, browser: boolean) {
    const focused = strip.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null;
    let cursor = strip.firstChild;
    const place = (node: HTMLElement) => {
      if (node === cursor) cursor = node.nextSibling;
      else strip.insertBefore(node, cursor);
    };
    const show = (tab: RightDockTab, title: string) => {
      const tabId = rightDockTabDatasetValue(tab);
      const row = rows.get(tabId) ?? create(tab, tabId);
      const {button, close} = row;
      const current = rightDockTabEquals(state.rightTab, tab);
      if (button.title !== title || current !== row.current) {
        if (menu?.opener === button) {
          menu.close();
          button.focus();
        }
        if (current !== row.current) {
          row.current = current;
          button.setAttribute("aria-selected", String(current));
          button.tabIndex = current ? 0 : -1;
          if (current) {
            button.id = "rsi-inspector-selected";
            button.setAttribute("aria-controls", "rsi-inspector-content");
          } else {
            button.removeAttribute("id");
            button.removeAttribute("aria-controls");
          }
        }
        button.title = title;
        button.setAttribute("aria-label", title);
        const label = truncateDockTabTitle(title);
        if (titles) {
          const options = {
            props:{tabId, title, selected:current},
            mountFallback(host: HTMLElement) { host.textContent = label; return undefined; },
          };
          if (row.title) row.title.update(options);
          else row.title = titles.mountOutlet(button, {...options, entryKey:inspectorKey(tab), instanceId:tabId});
        } else button.textContent = label;
        if (close) {
          close.title = `${t("dock.closeTab")}: ${title}`;
          close.setAttribute("aria-label", close.title);
        }
      }
      place(button);
      if (close) place(close);
    };
    eachInspectorTab(state, plugins, show);
    if (browser) {
      if (!add) {
        add = actions.icon("plus", t("dock.newBrowser"), actions.add);
        add.dataset.dockAction = "new-browser";
      }
      place(add);
    }
    while (cursor) {
      const stale = cursor as HTMLElement;
      cursor = stale.nextSibling;
      const key = stale.dataset.dockStripTab;
      if (key) {
        if (menu?.opener === stale) {
          menu.close();
          selected()?.focus();
        }
        rows.get(key)?.title?.dispose();
        rows.delete(key);
      }
      stale.remove();
    }
    if (focused && doc.activeElement !== focused) {
      const next = strip.contains(focused) ? focused : selected();
      if (next.dataset.dockStripTab) next.tabIndex = 0;
      next.focus();
    }
  }
  return {
    strip, update,
    dispose() {
      menu?.dispose();
      for (const row of rows.values()) row.title?.dispose();
    },
  };
}
