import {
  isGuideTab, isTabClosable, rightDockTabDatasetValue, rightDockTabEquals,
  type DockLayoutState, type RightDockTab,
} from "../kernel/dockkit.ts";
import type { EntryMenu } from "../features/entry-menu.ts";
import { t } from "../kernel/i18n.ts";
import type { RegisteredSlotContribution, SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { createContextMenu, isMenuKey, type ContextAction } from "../primitives/context-menu.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { tabList } from "../primitives/tab-list.ts";
import { distinctPathStart } from "../primitives/path-label.ts";

export function inspectorKey(tab: RightDockTab) {
  return tab.kind === "plugin" ? tab.key : tab.kind === "builtin" ? tab.tab : tab.kind;
}

function inspectorTabIcon(
  doc: Document, tab: RightDockTab, title: string,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>,
) {
  if (tab.kind === "chat") return null;
  if (tab.kind === "terminal") return icon(doc, "terminal");
  if (tab.kind === "browser") return icon(doc, "globe");
  if (tab.kind === "document") return createFileTypeIcon(doc, { path: title, size: 14 });
  if (tab.kind === "plugin") return icon(doc, plugins.get(tab.key)?.icon ?? "cube");
  switch (tab.tab) {
    case "guide": return icon(doc, "compass");
    case "files": return createFileTypeIcon(doc, { kind: "folder", size: 14 });
    case "review": return null;
    case "tasks": return icon(doc, "activity");
  }
}

export function inspectorTabTitle(
  tab: RightDockTab,
  state: DockLayoutState,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>,
): string {
  if (tab.kind === "builtin") return t(`dock.${tab.tab}`);
  if (tab.kind === "terminal") return t("dock.terminal");
  if (tab.kind === "browser") {
    return state.browserTabs.find(item => item.id === tab.id)?.target?.title || t("dock.browser");
  }
  if (tab.kind === "chat") {
    return state.chatTabs.find(item => item.id === tab.id)?.title || tab.id;
  }
  if (tab.kind === "document") {
    const item = state.documents.find(doc => doc.id === tab.id);
    if (!item) return t("dock.files");
    if (item.type === "pending_plan") return t("history.plan");
    if (item.type !== "file") return t("history." + item.type);
    const path = item.textPath;
    if (!path || path === item.name || state.documents.length === 1) return item.name;
    const filename = path.length - item.name.length;
    let start = filename;
    for (const other of state.documents) {
      if (other === item || other.type !== "file" || other.name !== item.name) continue;
      const peer = other.textPath ?? other.name;
      start = Math.min(start, distinctPathStart(path, peer, filename));
      if (!start) return path;
    }
    return start === filename ? item.name : path.slice(start);
  }
  const plugin = plugins.get(tab.key);
  return plugin?.title?.trim() || plugin?.id || tab.key;
}

export function renameTerminalTitle(label: HTMLElement, title: string, save: (title:string) => void) {
  if (label.hidden) return;
  const input = label.ownerDocument.createElement("input");
  input.className = "rsi-input rsi-terminal-rename-input";
  input.value = title;
  input.maxLength = 120;
  input.setAttribute("aria-label", t("terminal.renamePrompt"));
  input.onpointerdown = input.onclick = input.ondblclick = event => event.stopPropagation();
  let cancelled = false;
  input.onkeydown = event => {
    event.stopPropagation();
    if (event.isComposing || event.keyCode === 229 || (event.key !== "Enter" && event.key !== "Escape")) return;
    event.preventDefault();
    cancelled = event.key === "Escape";
    input.blur();
    label.closest<HTMLElement>('[role="tab"],button')?.focus({preventScroll:true});
  };
  input.onblur = () => {
    input.remove();
    label.hidden = false;
    const next = input.value.trim();
    if (!cancelled && next && next !== title) save(next);
  };
  label.hidden = true;
  label.after(input);
  input.select();
}

type TabRow = {
  tab: RightDockTab;
  chip: HTMLDivElement;
  titleEl: HTMLSpanElement;
  close?: HTMLButtonElement;
  current?: boolean;
  quiet?: boolean;
  closable?: boolean;
  titleText?: string;
  badge?: string;
  titleSlot?: SlotOutletController;
};

export interface InspectorStartOptions {
  readonly entryMenu?: EntryMenu;
  readonly host: HTMLElement;
  readonly plugins: ReadonlyMap<string, RegisteredSlotContribution>;
  readonly handles?: InstalledWorkbenchComposition["handles"];
  readonly select: (tab: RightDockTab) => void;
  readonly dismiss?: () => void;
  readonly browserEnabled: () => boolean;
  readonly addBrowser: () => void;
  readonly openTerminal: (shell?:string) => void;
  readonly connected: () => boolean;
  readonly shells: (signal:AbortSignal) => Promise<ContextAction[]>;
  readonly toggleWebBrowser?: () => void;
}

export function mountInspectorStart(options: InspectorStartOptions) {
  const { host, plugins, handles, select, dismiss, browserEnabled, addBrowser, toggleWebBrowser } = options;
  const doc = host.ownerDocument;
  host.classList.add("rsi-inspector-start");

  let syncShells: (() => void) | undefined;
  const sync = () => syncShells?.();

  function renderDefaultGuide(
    container: HTMLElement,
    rowOwner?: NonNullable<InstalledWorkbenchComposition["handles"]>["sidebar.right.tab.guide.entry"],
    focusTarget?: () => void,
  ) {
    let moreMenu: ReturnType<typeof createContextMenu> | undefined;
    const entryOutlets: SlotOutletController[] = [];
    const hero = doc.createElement("span");
    hero.className = "rsi-guide-hero";
    hero.setAttribute("aria-hidden", "true");
    hero.append(icon(doc, "compass"));
    container.append(hero);

    function card(
      glyph: WorkbenchIcon,
      id: string,
      titleKey: string,
      hintKey?: string,
      entry?: { tabId: string; title: string; onOpen: () => void },
    ) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-guide-card";

      const iconWrap = doc.createElement("span");
      iconWrap.className = "rsi-guide-icon";
      iconWrap.setAttribute("aria-hidden", "true");
      iconWrap.append(icon(doc, glyph));

      const textWrap = doc.createElement("span");
      textWrap.className = "rsi-guide-text";
      const title = doc.createElement("span");
      title.className = "rsi-guide-title";
      title.textContent = t(titleKey);
      textWrap.append(title);
      if (hintKey) {
        const desc = doc.createElement("span");
        desc.className = "rsi-guide-desc";
        desc.textContent = t(hintKey);
        textWrap.append(desc);
      }
      button.append(iconWrap, textWrap);
      let fallback: HTMLElement = button;
      if (id === "terminal") {
        const chooser = doc.createElement("button");
        chooser.className = "rsi-guide-shells";
        chooser.type = "button";
        chooser.append(icon(doc,"chevron-down"));
        chooser.setAttribute("aria-label", t("terminal.chooseShell"));
        chooser.setAttribute("aria-haspopup","menu");
        chooser.setAttribute("aria-expanded","false");
        chooser.title = t("terminal.chooseShell");
        syncShells = () => {
          button.disabled = chooser.disabled = !options.connected();
          if (moreMenu?.opener !== chooser) return;
          moreMenu.close();
          if (!chooser.disabled) chooser.focus();
          else focusTarget?.();
        };
        syncShells();
        const open = async () => {
          const menu = moreMenu ??= createContextMenu(doc);
          if (menu.opener === chooser) { menu.close(); return; }
          const request = new AbortController();
          menu.open(chooser,[{id:"loading",label:t("workspace.loading"),disabled:true,onSelect() {}}],
            undefined, () => () => request.abort());
          const shells = await options.shells(request.signal);
          if (request.signal.aborted || !chooser.isConnected) return;
          menu.close();
          menu.open(chooser,shells.length ? shells : [{id:"retry",label:t("files.retry"),onSelect:open}]);
        };
        chooser.onclick = open;
        fallback = doc.createElement("div");
        fallback.className = "rsi-guide-shell";
        fallback.append(button,chooser);
      }
      fallback.dataset.guide = id;
      if (rowOwner && entry) {
        const slotRow = doc.createElement("div");
        container.append(slotRow);
        entryOutlets.push(
          rowOwner.mountOutlet(slotRow, {
            entryKey: id,
            fallback,
            focusOnRemoval: focusTarget,
            props: valid => ({
              tabId: entry.tabId,
              title: entry.title,
              selected: false,
              open() {
                if (valid()) entry.onOpen();
              },
            }),
          }),
        );
      } else if (entry) {
        container.append(fallback);
      }
      return button;
    }

    const openFiles = () => select({ kind: "builtin", tab: "files" });
    const files = card("guide-files", "files", "guide.files", "guide.filesHint", {
      tabId: "files",
      title: t("dock.files"),
      onOpen: openFiles,
    });
    files.onclick = openFiles;

    const openTerminal = () => options.openTerminal();
    const terminal = card("guide-terminal", "terminal", "guide.terminal", "guide.terminalHint", {
      tabId: "terminal",
      title: t("dock.terminal"),
      onOpen: openTerminal,
    });
    terminal.onclick = openTerminal;

    const tools = doc.createElement("div");
    tools.className = "rsi-guide-tools";
    if (browserEnabled()) {
      const browser = card("guide-browser", "browser", "guide.browser");
      browser.title = t("guide.browserHint");
      browser.onclick = () => addBrowser();
      tools.append(browser);
    }
    const more = card("guide-more", "more", "guide.more");
    tools.append(more);
    container.append(tools);
    more.setAttribute("aria-haspopup", "menu");
    more.setAttribute("aria-expanded", "false");
    more.setAttribute("aria-label", t("guide.more"));
    more.onclick = () => {
      const actions: ContextAction[] = [
        { id: "review", label: t("dock.review"), onSelect: () => select({ kind: "builtin", tab: "review" }) },
        { id: "tasks", label: t("dock.tasks"), onSelect: () => select({ kind: "builtin", tab: "tasks" }) },
      ];
      for (const [key, item] of plugins) {
        actions.push({
          id: key,
          label: item.title?.trim() || item.id,
          onSelect: () => { if (plugins.get(key) === item) select({ kind: "plugin", key }); },
        });
      }
      if (toggleWebBrowser) {
        actions.push({
          id: "toggle-web-browser",
          label: t(browserEnabled() ? "dock.disableBrowser" : "dock.enableBrowser"),
          onSelect: toggleWebBrowser,
        });
      }
      if (options.entryMenu) {
        const [browse, create] = options.entryMenu("guide");
        actions.push({...browse, separatorBefore: true}, create);
      }
      (moreMenu ??= createContextMenu(doc)).open(more, actions);
    };
    return () => {
      syncShells = undefined;
      moreMenu?.dispose();
      for (const outlet of entryOutlets) outlet.dispose();
    };
  }

  const owner = handles?.["sidebar.right.tab.guide"];
  if (!owner) return {sync, dispose:renderDefaultGuide(host)};

  const builtinTabs: readonly Extract<RightDockTab, { kind: "builtin" }>[] = [
    { kind: "builtin", tab: "files" },
    { kind: "builtin", tab: "review" },
    { kind: "builtin", tab: "tasks" },
  ];
  const destinations: { tab: RightDockTab; tabId: string; title: string }[] = builtinTabs.map(tab => ({
    tab,
    tabId: rightDockTabDatasetValue(tab),
    title: t(`dock.${tab.tab}`),
  }));
  for (const [key, item] of plugins) {
    const tab: RightDockTab = { kind: "plugin", key };
    destinations.push({
      tab,
      tabId: rightDockTabDatasetValue(tab),
      title: item.title?.trim() || item.id,
    });
  }
  const entries = destinations.map(item => ({ tabId: item.tabId, title: item.title, selected: false }));
  entries.splice(2,0,{tabId:"terminal",title:t("dock.terminal"),selected:false});
  const props = (valid: () => boolean) => ({
    entries,
    open(tabId: string) {
      if (!valid()) return;
      if (tabId === "terminal") return options.openTerminal();
      const found = destinations.find(item => item.tabId === tabId);
      if (found) select(found.tab);
    },
    dismiss() {
      if (valid()) dismiss?.();
    },
  });
  const focusOnRemoval = () => {
    doc.getElementById("rsi-inspector-selected")?.focus();
  };
  const wrapper = doc.createElement("div");
  wrapper.className = "rsi-guide-slot-host";
  host.append(wrapper);
  const guideOutlet = owner.mountOutlet(wrapper, {
    props,
    focusOnRemoval,
    mountFallback(fallbackHost) {
      const disposeEntries = renderDefaultGuide(
        fallbackHost,
        handles?.["sidebar.right.tab.guide.entry"],
        focusOnRemoval,
      );
      const actionsOwner = handles?.["sidebar.right.tab.guide.actions"];
      if (!actionsOwner) return disposeEntries;
      const extra = doc.createElement("div");
      fallbackHost.append(extra);
      const actionsOutlet = actionsOwner.mountOutlet(extra, { props, focusOnRemoval });
      return () => {
        actionsOutlet.dispose();
        disposeEntries();
      };
    },
  });

  return {sync, dispose:() => guideOutlet.dispose()};
}

export function createInspectorTabs(
  doc: Document,
  plugins: ReadonlyMap<string, RegisteredSlotContribution>,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  actions: {
    select(tab: RightDockTab, keyboard: boolean): void;
    close(tab: RightDockTab): void;
    terminal(key:string): {title:string; badge?:string};
    renameTerminal(key:string, title:string): void;
    closeOthers(tab: RightDockTab): void;
    closeRight(tab: RightDockTab): void;
    splitWith?(tab: RightDockTab): void;
    drag?(tab: RightDockTab, event: PointerEvent): void;
    pinGuide?(): void;
    secondary?: boolean;
  },
) {
  const strip = tabList(doc, "manual");
  strip.className = "rsi-dock-tablist";
  strip.setAttribute("aria-label", t("dock.tabs"));
  strip.dataset.dockTablist = "true";

  const selectedEl = () => strip.querySelector<HTMLElement>('[aria-selected="true"]');
  function setTabStop(tab: HTMLElement | null) {
    if (!tab || tab.tabIndex === 0) return;
    const old = strip.querySelector<HTMLElement>('[role="tab"][tabindex="0"]');
    if (old) old.tabIndex = -1;
    tab.tabIndex = 0;
  }
  strip.addEventListener("focusin", event => {
    const target = event.target as HTMLElement;
    if (target.dataset.dockStripTab) setTabStop(target);
  });
  strip.addEventListener("focusout", event => {
    if (!strip.contains(event.relatedTarget as Node | null)) setTabStop(selectedEl());
  });
  const rows = new Map<string, TabRow>();
  const titles = handles["sidebar.right.pane.tab.title"];
  let menu: ReturnType<typeof createContextMenu> | undefined;
  let lastState: DockLayoutState | undefined;

  function rename(row: TabRow) {
    const tab = row.tab;
    if (tab.kind === "terminal" && row.titleText) {
      renameTerminalTitle(row.titleEl, row.titleText, title => actions.renameTerminal(tab.id,title));
    }
  }

  function openMenu(row: TabRow, event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented || !lastState) return;
    const state = lastState;
    const tab = row.tab;
    const closable = isTabClosable(state, tab);
    const index = state.openTabs.findIndex(item => rightDockTabEquals(item, tab));
    const hasOthers = state.openTabs.length > 1;
    const hasRight = index >= 0 && index < state.openTabs.length - 1;
    const hasPluginMenu = Boolean(slots.activeSessionId && handles["contextMenu.content"]);
    const pin = actions.pinGuide;
    const split = actions.splitWith;
    if (!closable && !hasOthers && !hasRight && !hasPluginMenu && !pin && !split) return;

    event.preventDefault();
    const commands: ContextAction[] = [];
    if (tab.kind === "terminal") {
      commands.push({id:"rename-terminal",label:t("terminal.rename"),onSelect:()=>rename(row)});
    }
    if (isGuideTab(tab) && pin) {
      commands.push({id:"pin",label:t(state.guidePinned ? "dock.unpinGuide" : "dock.pinGuide"),onSelect:pin});
    }
    if (split && hasOthers && !state.isCompactViewport) {
      commands.push({id:"split",label:t("dock.split"),onSelect:() => split(tab)});
    }
    if (closable) {
      commands.push({ id: "close", label: t("dock.closeTab"), onSelect: () => closeOne(tab) });
    }
    if (hasOthers) {
      commands.push({ id: "close-others", label: t("dock.closeOthers"), onSelect: () => actions.closeOthers(tab) });
    }
    if (hasRight) {
      commands.push({ id: "close-right", label: t("dock.closeRight"), onSelect: () => actions.closeRight(tab) });
    }

    menu ??= createContextMenu(doc);
    menu.open(row.chip, commands, event instanceof MouseEvent ? event : undefined, (host, dismiss) => {
      const sessionId = slots.activeSessionId;
      const owner = handles["contextMenu.content"];
      if (!sessionId || !owner) return () => {};
      const target = {
        kind: "tab",
        value: {
          sessionId,
          tab: {
            tabId: row.chip.dataset.dockStripTab!,
            title: row.chip.title,
            selected: row.current === true,
          },
        },
      };
      const extra = doc.createElement("div");
      host.append(extra);
      const focusOnRemoval = () => host.querySelector("button")?.focus();
      return owner.mountOutlet(extra, {
        entryKey: "tab",
        focusOnRemoval,
        props: valid => ({ target, dismiss() { if (valid()) dismiss(); } }),
        mountFallback(container) {
          const items = handles["sidebar.right.tab.menu.item"];
          if (!items) return;
          const list = doc.createElement("div");
          container.append(list);
          return items.mountOutlet(list, {
            focusOnRemoval,
            props: valid => ({ tab: target.value.tab, dismiss() { if (valid()) dismiss(); } }),
          }).dispose;
        },
      }).dispose;
    });
  }

  function closeOne(tab: RightDockTab) {
    actions.close(tab);
    doc.getElementById("rsi-inspector-selected")?.focus();
  }

  function createRow(tab: RightDockTab, tabId: string): TabRow {
    const chip = doc.createElement("div");
    chip.setAttribute("role", "tab");
    chip.dataset.dockStripTab = tabId;
    chip.className = "rsi-dock-tab";

    const titleEl = doc.createElement("span");
    titleEl.className = "rsi-dock-tab-title";
    chip.append(titleEl);

    const row: TabRow = { tab, chip, titleEl };

    const activate = (keyboard: boolean) => {
      if (row.current) {
        strip.closest<HTMLElement>("[popover]")?.hidePopover();
        return;
      }
      actions.select(row.tab, keyboard);
    };

    if (tab.kind === "terminal") {
      chip.dataset.terminalTab = tab.id;
      chip.ondblclick = () => rename(row);
    }
    chip.onpointerdown = event => actions.drag?.(row.tab,event);
    chip.onclick = event => {
      event.stopPropagation();
      activate(event.detail === 0);
    };
    chip.onmousedown = event => {
      if (event.button === 1) event.preventDefault();
    };
    chip.onauxclick = event => {
      if (event.button !== 1) return;
      event.preventDefault();
      event.stopPropagation();
      if (lastState && isTabClosable(lastState, row.tab)) closeOne(row.tab);
    };
    chip.oncontextmenu = event => openMenu(row, event);
    chip.onkeydown = event => {
      if (event.target !== chip) return;
      if (isMenuKey(event)) {
        openMenu(row, event);
        return;
      }
      if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.isComposing &&
          (event.key === "Enter" || event.key === " ")) {
        event.preventDefault();
        activate(true);
      }
    };

    rows.set(tabId, row);
    return row;
  }

  function ensureCloseButton(row: TabRow, title: string, closable: boolean) {
    if (!closable) {
      row.close?.remove();
      row.close = undefined;
      return;
    }
    if (!row.close) {
      const close = doc.createElement("button");
      close.type = "button";
      close.className = "rsi-dock-tab-close";
      close.title = t("dock.closeTab");
      close.tabIndex = -1;
      close.append(icon(doc, "close"));
      close.onpointerdown = event => { event.stopPropagation(); };
      close.onclick = event => {
        event.stopPropagation();
        closeOne(row.tab);
      };
      if (row.tab.kind === "browser") close.dataset.closeBrowserTab = row.tab.id;
      else if (row.tab.kind === "document") close.dataset.closeDocumentTab = row.tab.id;
      else if (row.tab.kind === "chat") close.dataset.closeChatTab = row.tab.id;
      else if (row.tab.kind === "terminal") close.dataset.action = "close-terminal";
      else close.dataset.closeDockTab = rightDockTabDatasetValue(row.tab);
      row.close = close;
      row.chip.append(close);
    }
    row.close.setAttribute("aria-label", `${row.close.title}: ${title}`);
  }

  function renderChipTitle(row: TabRow, tabId: string) {
    if (row.titleSlot) return row.titleSlot.update();
    function paintDefault(host: HTMLElement) {
      const title = row.titleText!;
      const text = doc.createElement("span");
      text.className = "rsi-dock-tab-label";
      text.textContent = title;
      const svg = inspectorTabIcon(doc, row.tab, title, plugins);
      svg?.classList.add("rsi-dock-tab-icon");
      if (svg) host.replaceChildren(svg, text);
      else host.replaceChildren(text);
      if (row.badge) {
        const badge = doc.createElement("span");
        badge.className = "rsi-terminal-tag";
        badge.textContent = row.badge;
        text.before(badge);
      }
      return undefined;
    }
    if (!titles) return paintDefault(row.titleEl);
    row.titleSlot = titles.mountOutlet(row.titleEl, {
      entryKey: inspectorKey(row.tab), instanceId: tabId,
      props: () => ({ tabId, title: row.titleText, selected: row.current }),
      mountFallback: paintDefault,
    });
  }

  function update(state: DockLayoutState) {
    const previous = lastState;
    lastState = state;
    const focused = strip.contains(doc.activeElement) ? (doc.activeElement as HTMLElement) : null;
    const chips = new Set<HTMLDivElement>();

    for (const tab of state.openTabs) {
      const tabId = rightDockTabDatasetValue(tab);
      const row = rows.get(tabId) ?? createRow(tab, tabId);
      row.tab = tab;
      const terminal = tab.kind === "terminal" ? actions.terminal(tab.id) : undefined;
      const unchanged = (tab.kind === "document" && previous?.documents === state.documents) ||
        (tab.kind === "chat" && previous?.chatTabs === state.chatTabs) ||
        (tab.kind === "browser" && previous?.browserTabs === state.browserTabs);
      const title = (unchanged ? row.titleText : terminal?.title) ?? inspectorTabTitle(tab, state, plugins);
      const current = rightDockTabEquals(state.rightTab, tab);
      const closable = isTabClosable(state, tab);
      const quiet = !closable && state.openTabs.length === 1;

      const titleChanged = row.titleText !== title || row.badge !== terminal?.badge;
      const currentChanged = row.current !== current;
      if (titleChanged || currentChanged || row.quiet !== quiet) {
        if (menu?.opener === row.chip) {
          menu.close();
          row.chip.focus();
        }
        if (currentChanged) {
          row.current = current;
          row.chip.setAttribute("aria-selected", String(current));
          row.chip.classList.toggle("is-active", current);
          if (current) {
            setTabStop(row.chip);
            row.chip.id = actions.secondary ? "rsi-inspector-secondary-selected" : "rsi-inspector-selected";
            row.chip.setAttribute("aria-controls", actions.secondary ? "rsi-inspector-secondary" : "rsi-inspector-content");
          } else {
            row.chip.tabIndex = -1;
            row.chip.removeAttribute("id");
            row.chip.removeAttribute("aria-controls");
          }
        }
        if (row.quiet !== quiet) {
          row.quiet = quiet;
          row.chip.classList.toggle("is-quiet", quiet);
          if (quiet) row.chip.dataset.dockTabQuiet = "true";
          else delete row.chip.dataset.dockTabQuiet;
        }
        if (titleChanged) {
          row.titleText = title;
          row.badge = terminal?.badge;
          row.chip.title = row.badge ? `${title} · ${row.badge}` : title;
          row.chip.setAttribute("aria-label", row.chip.title);
          renderChipTitle(row, tabId);
        } else if (currentChanged && titles && slots.contributionsFor(titles.name).some(item => item.key === inspectorKey(tab))) {
          row.titleSlot?.update();
        }
      }
      if (titleChanged || row.closable !== closable) {
        row.closable = closable;
        ensureCloseButton(row, title, closable);
      }

      chips.add(row.chip);
    }

    for (const [key, row] of rows) {
      if (chips.has(row.chip)) continue;
      if (menu?.opener === row.chip) {
        menu.close();
        selectedEl()?.focus();
      }
      row.titleSlot?.dispose();
      row.chip.remove();
      rows.delete(key);
    }

    let cursor = strip.firstChild;
    for (const node of chips) {
      if (node === cursor) cursor = cursor.nextSibling;
      else if (strip.moveBefore && node.parentNode === strip) strip.moveBefore(node, cursor);
      else strip.insertBefore(node, cursor);
    }

    if (focused && doc.activeElement !== focused) {
      (strip.contains(focused) ? focused : selectedEl())?.focus();
    }
  }

  return {
    strip,
    update,
    dispose() {
      menu?.dispose();
      for (const row of rows.values()) row.titleSlot?.dispose();
      rows.clear();
    },
  };
}
