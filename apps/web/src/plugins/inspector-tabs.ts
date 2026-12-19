import {
  BUILTIN_RIGHT_DOCK_TABS, rightDockTabDatasetValue, rightDockTabEquals, truncateDockTabTitle,
  type DockLayoutState, type RightDockTab,
} from "../kernel/dockkit.ts";
import { t } from "../kernel/i18n.ts";
import type { RegisteredSlotContribution, SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";
import { tabList } from "../primitives/tab-list.ts";

export function inspectorKey(tab: RightDockTab) {
  return tab.kind === "plugin" ? tab.key : tab.kind === "builtin" ? tab.tab : "browser";
}

type Tab = {button:HTMLButtonElement; close?:HTMLButtonElement; title?:SlotOutletController};

export function createInspectorTabs(doc: Document, active: RightDockTab,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>, titles: SlotAuthorityHandle | undefined,
  actions: {
    select(tab: RightDockTab, keyboard: boolean): void;
    add(): void;
    close(id: string): void;
    icon(glyph: "plus" | "close", label: string, invoke: () => void): HTMLButtonElement;
  }) {
  const strip = tabList(doc, "manual");
  strip.className = "rsi-dock-tablist";
  strip.setAttribute("aria-label", t("dock.tabs"));
  strip.dataset.dockTablist = "true";
  const selected = () => strip.querySelector<HTMLButtonElement>('[aria-selected="true"]')!;
  const rows = new Map<string, Tab>();
  let add: HTMLButtonElement | undefined;

  function create(tab: RightDockTab, tabId: string): Tab {
    const button = doc.createElement("button");
    const current = rightDockTabEquals(active, tab);
    button.type = "button";
    button.setAttribute("role", "tab");
    button.setAttribute("aria-selected", String(current));
    button.tabIndex = current ? 0 : -1;
    if (current) {
      button.id = "rsi-inspector-selected";
      button.setAttribute("aria-controls", "rsi-inspector-content");
    }
    button.dataset.dockStripTab = tabId;
    button.className = "rsi-dock-tab";
    button.onclick = event => {
      if (current) strip.closest<HTMLElement>("[popover]")?.hidePopover();
      else actions.select(tab, event.detail === 0);
    };
    const row: Tab = {button};
    if (tab.kind === "browser") {
      button.onauxclick = event => {
        if (event.button !== 1) return;
        event.preventDefault();
        actions.close(tab.id);
      };
      const close = row.close = actions.icon("close", "", () => {
        actions.close(tab.id);
        doc.getElementById("rsi-inspector-selected")?.focus();
      });
      close.className = "rsi-dock-tab-close";
      close.dataset.closeBrowserTab = tab.id;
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
      if (button.title !== title) {
        button.title = title;
        button.setAttribute("aria-label", title);
        const label = truncateDockTabTitle(title);
        if (titles) {
          const options = {
            props:{tabId, title, selected:rightDockTabEquals(active, tab)},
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
    for (const tab of BUILTIN_RIGHT_DOCK_TABS) show({kind:"builtin",tab}, t(`dock.${tab}`));
    for (const {id, target} of state.browserTabs) show({kind:"browser",id}, target?.title || t("dock.browser"));
    for (const [key, item] of plugins) show({kind:"plugin",key}, item.title?.trim() || item.id);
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
        rows.get(key)?.title?.dispose();
        rows.delete(key);
      }
      stale.remove();
    }
    if (focused && doc.activeElement !== focused) {
      const next = strip.contains(focused) ? focused : selected();
      if (next !== add && !next.dataset.closeBrowserTab) next.tabIndex = 0;
      next.focus();
    }
  }
  return {
    strip, update,
    dispose() { for (const row of rows.values()) row.title?.dispose(); },
  };
}
