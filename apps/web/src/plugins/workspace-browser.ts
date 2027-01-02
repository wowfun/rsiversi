import { attentionDisplay } from "../models/attention-store.ts";
import {
  createSlotListRenderer, createSlotRefresh, type RegisteredSlotContribution, type SlotName, type SlotRegistry,
} from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { stateDot, setDotState } from "../primitives/state-dot.ts";
import type { FileTransferManager } from "../features/files/file-drag.ts";
import { sessionMenu, type OpenInCommands } from "./session-menu.ts";
import { formatCompactRelativeTime, rowPreview } from "./session-preview.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import {
  conversationTitle, validSessionTitle, navigationRow, workspaceLabels, workspaceParents, type WorkspaceLabel,
  orderFlatWorkspaceSessions, readWorkspaceSessionOrder, sessionMove, sortWorkspaceRows, type WorkspaceSessionOrder,
} from "../models/navigation.ts";
import {
  sessionWorkspaceIds,
  sortSessionsForFlatList,
  type ConversationLabel,
  type SessionSummaryItem,
  type WorkbenchController,
  type WorkspaceItem,
} from "../models/session-store.ts";
import {
  readWorkspaceViewOptions,
  saveWorkspaceViewOptions,
  type WorkspaceArchivedFilter,
  type WorkspaceGroupBy,
  type WorkspaceOrderBy,
  type WorkspaceViewOptions,
} from "../models/client-preferences.ts";
import { createContextMenu, isMenuKey, type ContextAction, type ContextCommand } from "../primitives/context-menu.ts";
import { icon } from "../primitives/icon.ts";
import { createVirtualList, type VirtualListAnchor, type VirtualListController } from "../primitives/virtual-list.ts";

export type { WorkspaceArchivedFilter, WorkspaceGroupBy, WorkspaceOrderBy, WorkspaceViewOptions };

type RevealFolder = (path: string) => Promise<void>;

export interface WorkspaceRowMenuCallbacks {
  fileTransfers?: FileTransferManager;
  openIn?: OpenInCommands;
  editWorkspace?(workspace: WorkspaceItem): void;
  deleteWorkspace?(workspace: WorkspaceItem, displayTitle: string): void;
  archiveWorkspace?(workspaceId: string, name: string): void;
  resolveFolderReveal?(): Promise<RevealFolder | undefined>;
}

interface Group {
  workspace?: WorkspaceLabel;
  record?: WorkspaceItem;
  activeBlank?: SessionSummaryItem;
  rows: SessionSummaryItem[];
  required: number[];
  hasPin: boolean;
}

const pageSize = 5;
const attentionLimit = 50;

export function findSidebarControl(root: HTMLElement, control: HTMLElement | null) {
  if (!control) return null;
  const {sessionId, action, workspaceId, archiveSession, pinSession} = control.dataset;
  const selector = pinSession ? `[data-pin-session="${CSS.escape(pinSession)}"]` :
    archiveSession ? `[data-archive-session="${CSS.escape(archiveSession)}"]` :
    sessionId ? `[data-session-id="${CSS.escape(sessionId)}"]` :
    action ? `[data-action="${CSS.escape(action)}"]` +
      (workspaceId === undefined ? "" : `[data-workspace-id="${CSS.escape(workspaceId)}"]`) : null;
  return selector ? root.querySelector<HTMLElement>(selector) : null;
}

export function createWorkspaceBrowser(doc: Document, controller: WorkbenchController, navigate: () => void,
  archive: (target: ConversationLabel) => void, conversationVisible: () => boolean, slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"], rename: (sessionId: string) => void,
  workspaceMenuCallbacks: WorkspaceRowMenuCallbacks = {}) {
  let wsContextMenu: ReturnType<typeof createContextMenu> | undefined;
  let syncWorkspaceMenu: (() => void) | undefined;
  const root = doc.createElement("nav");
  root.className = "rsi-session-scroll";
  // An absent group follows the current workspace and pins. Zero folds the group.
  const rowsShown = new Map<string, number>();
  let viewOptions: WorkspaceViewOptions = readWorkspaceViewOptions(doc);
  interface ArchivePage {
    directory: WorkbenchController["directorySnapshot"];
    rows: Map<string, SessionSummaryItem>;
    next: object | null;
    request?: AbortController;
    failed?: boolean;
  }
  let archives: ArchivePage | undefined;
  let archivedEmptyBox: HTMLElement | undefined;
  let lastSelected: string | null = null;
  let revealedSession: string | undefined;
  let revealPage: ((session?: string) => HTMLElement | null | undefined) | undefined;
  let flatVirtual: VirtualListController<SessionSummaryItem, "flat"> | null = null;
  let flatContainer: HTMLDivElement | null = null;
  let catalog: WorkspaceItem[] | undefined;
  let catalogLocale: string;
  let names: Map<string, WorkspaceLabel>;

  interface OrderPage {
    directory: WorkbenchController["directorySnapshot"];
    read?: AbortController;
    order?: WorkspaceSessionOrder | null;
  }
  let orderPage: OrderPage | undefined;
  let orderNotice: HTMLElement | undefined;
  let moving = false;

  function clearOrder() {
    if (!orderPage) return;
    orderPage.read?.abort();
    orderPage = undefined;
  }

  async function loadOrder() {
    const directory = controller.directorySnapshot;
    if (!directory?.revision) return;
    const read = new AbortController();
    const page: OrderPage = orderPage = {directory, read};
    try {
      page.order = await readWorkspaceSessionOrder(controller.mux, directory.revision, read.signal);
    } catch {
      // A later publication or selecting Manual again can retry a failed read.
    }
    if (read.signal.aborted || controller.directorySnapshot !== directory) return;
    page.read = undefined;
    if (watchers && (viewOptions.orderBy === "manual" || !page.order)) render();
    return page.order;
  }

  function currentOrder(sessions: readonly SessionSummaryItem[]) {
    // Equal metadata revisions can still differ in visibility or first-Turn state.
    if (orderPage && orderPage.directory !== controller.directorySnapshot) clearOrder();
    if (viewOptions.orderBy !== "manual" || viewOptions.archivedFilter === "only") return;
    if (!orderPage && controller.store.getSnapshot().connected &&
        sessions.some(row => row.workspaceId && !row.draftKind && !row.archived)) void loadOrder();
    return orderPage?.order ?? undefined;
  }

  function showOrderNotice() {
    if (!orderPage || orderPage.read || orderPage.order) {
      orderNotice?.remove();
      return;
    }
    if (!orderNotice) {
      orderNotice = doc.createElement("p");
      orderNotice.className = "rsi-muted-note";
      orderNotice.setAttribute("role","status");
    }
    const text = t(orderPage.order === null ? "nav.orderTooLarge" : "nav.orderUnavailable");
    if (orderNotice.textContent !== text) orderNotice.textContent = text;
    if (!orderNotice.parentNode) root.insertBefore(orderNotice, root.firstChild);
  }

  function clearArchives() {
    if (archives?.request) {
      archives.request.abort();
      root.removeAttribute("aria-busy");
    }
    archives = undefined;
  }

  async function readArchives(page: ArchivePage) {
    const after = page.next;
    const read = page.request = new AbortController();
    if (!after) root.setAttribute("aria-busy", "true");
    let first: string | undefined;
    try {
      const reply = await controller.searchConversations("", after, read.signal, true);
      if (read.signal.aborted) return;
      if (!after) page.rows.clear();
      for (const entry of reply.entries) {
        if (!first && !page.rows.has(entry.session)) first = entry.session;
        page.rows.set(entry.session, navigationRow(entry));
      }
      page.next = reply.next;
      page.failed = false;
    } catch {
      if (read.signal.aborted) return;
      page.next = null;
      page.failed = true;
    }
    page.request = undefined;
    if (!after) root.removeAttribute("aria-busy");
    if (watchers) render();
    return first;
  }

  function mergeSessionsForFilter(sessions: readonly SessionSummaryItem[]): readonly SessionSummaryItem[] {
    if (viewOptions.archivedFilter === "default") return sessions;
    if (!archives || archives.directory !== controller.directorySnapshot) {
      clearArchives();
      archives = {directory: controller.directorySnapshot, rows: new Map(), next: null};
      void readArchives(archives);
    }
    const {rows} = archives;
    if (viewOptions.archivedFilter === "only") return [...rows.values()];
    if (!rows.size) return sessions;
    const combined = sessions.filter(item => !rows.has(item.sessionId));
    for (const archived of rows.values()) combined.push(archived);
    return combined;
  }

  let flatView: {
    source: readonly SessionSummaryItem[];
    active: string | null;
    filter: WorkspaceArchivedFilter;
    order?: WorkspaceSessionOrder;
    sorted: readonly SessionSummaryItem[];
  } | undefined;

  function sortFlatForView(rows: readonly SessionSummaryItem[], activeSessionId: string | null, order?: WorkspaceSessionOrder): readonly SessionSummaryItem[] {
    const filter = viewOptions.archivedFilter;
    if (flatView?.source === rows && flatView.active === activeSessionId &&
        flatView.filter === filter && flatView.order === order) {
      return flatView.sorted;
    }
    let result: readonly SessionSummaryItem[];
    if (filter === "default" && !order) {
      const base = sortSessionsForFlatList(rows, activeSessionId);
      result = Object.freeze(base === rows && !Object.isFrozen(rows) ? rows.slice() : base);
    } else {
      const visible = (item: SessionSummaryItem) => {
        if (item.draftKind && item.sessionId !== activeSessionId) return false;
        if (filter === "default") return !item.archived;
        if (filter === "only") return Boolean(item.archived);
        return true;
      };
      const filtered = rows.filter(visible);
      const rank = (item: SessionSummaryItem) =>
        item.draftKind && item.sessionId === activeSessionId ? 0 : item.pinned && !item.archived ? 1 : 2;
      filtered.sort((a, b) =>
        rank(a) - rank(b) || (b.lastActivityMs ?? 0) - (a.lastActivityMs ?? 0) ||
        (a.sessionId < b.sessionId ? -1 : a.sessionId > b.sessionId ? 1 : 0));
      if (order) orderFlatWorkspaceSessions(filtered, order);
      result = Object.freeze(filtered);
    }
    flatView = {source:rows, active:activeSessionId, filter, order, sorted:result};
    return result;
  }

  function revealFlatPage(session = flatView?.sorted[0]?.sessionId) {
    return session ? flatVirtual?.scrollToKey(session)?.querySelector<HTMLElement>(".rsi-session-item") : undefined;
  }

  function labels(workspaces: WorkspaceItem[]) {
    const locale = localeStore.getSnapshot();
    if (catalog !== workspaces || catalogLocale !== locale) {
      catalog = workspaces;
      catalogLocale = locale;
      names = workspaceLabels(workspaces);
    }
    return names;
  }

  const coarsePointer = doc.defaultView?.matchMedia?.("(pointer: coarse)");
  let flatRowPitch: number;
  const FLAT_ROW_POOL_LIMIT = 96;
  interface RowSlot {
    refresh(): void;
    dispose(): void;
    rebind?(item: SessionSummaryItem, titleText?: string): boolean;
    canPool?(): boolean;
  }
  interface SessionRow {
    wrapper: HTMLElement;
    item: SessionSummaryItem;
    row: HTMLButtonElement;
    labelEl: HTMLSpanElement;
    clock?:HTMLSpanElement;
    title: Text;
    titleText?: string;
    active: boolean;
    archived?: boolean;
    draggable?: boolean;
    pinned?: boolean;
    pinBusy?: HTMLButtonElement;
    pooledAction?: boolean;
    tailStatus?: string;
    tailTime?: string;
    badge?: HTMLSpanElement;
    leading?: RowSlot;
    trailing?: RowSlot;
    action?: RowSlot;
    pin?: HTMLButtonElement;
    pinLabel?: string;
    archive?: HTMLButtonElement;
    archiveLabel?: string;
  }
  const flatRowPool: HTMLElement[] = [];
  const flatKeyCache = new WeakMap<readonly SessionSummaryItem[], { keys: string[]; keyToIndex: Map<string, number> }>();
  const rowBindings = new WeakMap<HTMLElement, SessionRow>();

  type Extension = "leading" | "trailing" | "action";
  type SyncRow = (binding: SessionRow, previous?: SessionSummaryItem) => void;
  const extensions = new Set<SyncRow>();

  function watchRowSlot(owner: (() => void)[], key: Extension, name: SlotName) {
    if (owner !== watchers) return;
    let entries: readonly RegisteredSlotContribution[];
    const isBuiltinSessionMenu = () =>
      key === "action" &&
      entries.length === 1 &&
      entries[0]!.pluginId === "workbench" &&
      entries[0]!.id === "session-menu";
    function sync(binding: SessionRow, previous?: SessionSummaryItem) {
      const {item, row} = binding;
      const visible = !item.draftKind && (key !== "leading" || (!binding.badge && !item.archived));
      if (binding[key]) {
        if (visible && previous?.sessionId === item.sessionId && (key !== "action" || item.title === previous.title)) return;
        if (visible && binding[key].rebind?.(item, binding.titleText)) return;
        binding[key].dispose();
        if (owner !== watchers || !entries.length) return;
      }
      if (!visible) return;
      const host = doc.createElement("span");
      const {sessionId} = item;
      const props: {sessionId: string; displayTitle?: string} =
        key === "action" ? {sessionId, displayTitle:item.title ? binding.titleText : ""} : {sessionId};
      host.dataset.slot = name;
      const display = createSlotListRenderer<true>(host, "span", (entry, child) =>
        slots.mountContribution(entry, child, `row:${sessionId}:${entry.pluginId}:${entry.id}`, props, "root"));
      if (key === "action") row.parentElement!.insertBefore(host, row.nextSibling);
      else if (key === "leading") row.prepend(host);
      else row.append(host);
      const focus = () => row.focus();
      let cachedMenuBtn: HTMLButtonElement | null | undefined;
      const refresh = createSlotRefresh(() => {
        cachedMenuBtn = undefined;
        if (binding[key] !== outlet) {
          if (key === "action" && host.contains(doc.activeElement)) focus();
          display(undefined);
          host.remove();
          return;
        }
        const snapshot = entries;
        display(true, snapshot, focus);
        // A contribution can unload itself before this row joins the list.
        if (binding[key] !== outlet) return;
        if (watchers !== owner) outlet.dispose();
        else if (snapshot !== entries) update(binding);
      });
      const outlet: RowSlot = {
        refresh,
        canPool: isBuiltinSessionMenu,
        rebind(nextItem, nextTitleText) {
          if (!isBuiltinSessionMenu()) return false;
          let btn = cachedMenuBtn;
          if (!btn || !btn.isConnected) {
            btn = cachedMenuBtn = host.querySelector<HTMLButtonElement>('button[data-factory="contextMenu.button"]');
          }
          if (!btn || btn.getAttribute("aria-expanded") !== "false") return false;
          const nextTitle = nextItem.title ? nextTitleText ?? conversationTitle(nextItem.title) : "";
          const titleChanged = props.displayTitle !== nextTitle;
          props.sessionId = nextItem.sessionId;
          props.displayTitle = nextTitle;
          if (titleChanged) {
            const loc = localeStore.getSnapshot();
            if (loc !== cachedRowLocale) updateCachedRowLabels(loc);
            const nameText = nextTitle || conversationTitle(null);
            btn.setAttribute("aria-label", cachedActionsPrefix + nameText + cachedActionsSuffix);
          }
          return true;
        },
        dispose() {
          cachedMenuBtn = undefined;
          binding[key] = undefined;
          refresh();
        },
      };
      binding[key] = outlet;
      refresh();
    }

    function update(binding: SessionRow) {
      if (!entries.length) binding[key]?.dispose();
      else if (binding[key]) binding[key].refresh();
      else sync(binding);
    }
    const refresh = createSlotRefresh(pending => {
      if (owner !== watchers) return;
      entries = slots.contributionsFor(name);
      if (entries.length) extensions.add(sync);
      else if (!extensions.has(sync)) return;
      for (const row of root.querySelectorAll(".rsi-session-item")) {
        update(rowBindings.get(row.parentElement!)!);
        if (pending() || owner !== watchers) return;
      }
      if (key === "action") {
        for (const pooled of flatRowPool) {
          const pooledBinding = rowBindings.get(pooled)!;
          if (!isBuiltinSessionMenu()) pooledBinding.action?.dispose();
          if (pending() || owner !== watchers) return;
        }
      }
      if (!entries.length) extensions.delete(sync);
    });
    owner.push(slots.subscribe(name, refresh));
    refresh();
  }

  const bindingFor = (row: HTMLButtonElement) => rowBindings.get(row.parentElement!)!;
  const {attention} = controller;
  const write = (text: string) => controller.desktopBridge?.copyText(text) ?? navigator.clipboard.writeText(text);
  const preview = rowPreview(root, slots, row =>
    row.dataset.workspaceId ? sections.get(row.dataset.workspaceId)?.record : bindingFor(row).item, attention, write);
  const menu = sessionMenu(root, slots, handles, bindingFor, rename, controller, write, sessionMoves, workspaceMenuCallbacks.openIn);
  const hasEffects = () => extensions.size || preview.active || menu.active;
  let watchers: (() => void)[] | undefined;
  let anchor: VirtualListAnchor | null = null;
  function render() {
    if (!watchers && root.closest("[inert]")) return;
    drawDirectory();
    if (watchers) return preview.reposition();
    const owner = watchers = [preview.watch(), menu.watch(), attention.rows.subscribe(() => {
      preview.refreshStatus();
      if (flatVirtual) {
        for (const row of root.querySelectorAll<HTMLButtonElement>(".rsi-session-item")) {
          const binding = bindingFor(row);
          syncStatus(binding);
          for (const sync of extensions) sync(binding, binding.item);
        }
      } else {
        for (const view of sections.values()) view.draw();
      }
    })];
    watchRowSlot(owner, "leading", "sidebar.session.row.leading");
    watchRowSlot(owner, "trailing", "sidebar.session.row.trailing");
    watchRowSlot(owner, "action", "sidebar.workspaces.session.row.action");
  }

  function suspend() {
    disarmRename();
    endSessionDrag();
    wsContextMenu?.close();
    if (orderPage?.read) clearOrder();
    doc.defaultView?.removeEventListener?.("blur", disarmRename);
    editing?.close();
    if (!watchers) return;
    for (const stop of watchers) stop();
    watchers = undefined;
    if (extensions.size) {
      extensions.clear();
      for (const row of root.querySelectorAll(".rsi-session-item")) releaseRow(row.parentElement!);
    }
    releaseFlatPool();
  }

  function hide() {
    suspend();
    if (flatVirtual) {
      anchor = root.scrollTop ? flatVirtual.captureAnchor() : null;
      clearFlatVirtual();
      releaseFlatPool();
    }
    flatView = undefined;
    clearSections();
    root.replaceChildren();
    revealPage = undefined;
  }

  function releaseRow(wrapper: HTMLElement) {
    const binding = rowBindings.get(wrapper)!;
    if (editing?.row === binding.row) editing.close();
    binding.pooledAction = false;
    preview.retire(binding.row);
    menu.retire(binding.row);
    binding.leading?.dispose();
    binding.trailing?.dispose();
    binding.action?.dispose();
  }

  function parkFlatRow(wrapper: HTMLElement) {
    const binding = rowBindings.get(wrapper)!;
    if (editing?.row === binding.row) editing.close();
    if (preview.active) preview.retire(binding.row);
    if (menu.active) menu.retire(binding.row);
    binding.leading?.dispose();
    binding.trailing?.dispose();
    if (flatRowPool.length < FLAT_ROW_POOL_LIMIT) {
      if (binding.action && !binding.action.canPool?.()) {
        binding.action.dispose();
        binding.pooledAction = false;
      } else {
        binding.pooledAction = Boolean(binding.action);
      }
      flatRowPool.push(wrapper);
    } else {
      binding.pooledAction = false;
      binding.action?.dispose();
    }
  }

  function clearSections() {
    wsContextMenu?.close();
    if (hasEffects()) for (const view of sections.values()) view.release();
    sections.clear();
    groupedWorkspaces = undefined;
    parentOf = undefined;
    workspaceSiblings.clear();
  }

  function releaseFlatPool() {
    for (const pooled of flatRowPool) releaseRow(pooled);
    flatRowPool.length = 0;
  }

  function clearFlatVirtual() {
    if (!flatVirtual) return;
    coarsePointer?.removeEventListener("change", render);
    flatVirtual.dispose();
    flatContainer?.remove();
    flatVirtual = null;
    flatContainer = null;
  }

  function fillFlatList(): void {
    if (viewOptions.groupBy !== "flat" || viewOptions.archivedFilter === "only" || !root.isConnected) return;
    const {recentNext, recentError} = controller.store.getSnapshot();
    if (recentNext && !recentError && root.scrollHeight - root.scrollTop - root.clientHeight <= flatRowPitch * 10) {
      void controller.refreshRecentSessions("next", 256);
    }
  }

  root.addEventListener("scroll", fillFlatList, {passive:true});

  function renderArchivedEmpty(showEmpty: boolean) {
    if (!showEmpty) {
      archivedEmptyBox?.remove();
      return;
    }
    if (!archivedEmptyBox) {
      const box = doc.createElement("div");
      box.className = "rsi-archived-empty";
      box.style.padding = "24px 12px";
      box.style.textAlign = "center";
      const note = doc.createElement("p");
      note.className = "rsi-muted-note";
      const reset = button("reset-archived-filter", "");
      reset.className = "rsi-btn";
      reset.style.marginTop = "8px";
      reset.onclick = () => setViewOptions({ archivedFilter: "default" });
      box.append(note, reset);
      archivedEmptyBox = box;
    }
    const [note, reset] = archivedEmptyBox.children as unknown as [HTMLParagraphElement, HTMLButtonElement];
    note.textContent = t("nav.empty.noneArchived");
    reset.textContent = t("nav.empty.viewOthers");
    if (!archivedEmptyBox.parentNode) root.append(archivedEmptyBox);
  }

  function pager(archived: boolean) {
    let action: HTMLButtonElement | undefined;
    let status: HTMLParagraphElement | undefined;
    return (hasNext: boolean, error: string | null) => {
      if (!error) status?.remove();
      if (!hasNext && !error) {
        action?.remove();
        return;
      }
      if (!action) {
        const more = button(archived ? "page-archives" : "page-sessions", "");
        more.className = "rsi-btn-ghost rsi-full";
        more.onclick = async () => {
          if (!more.isConnected || more.getAttribute("aria-busy") === "true") return;
          let first: string | undefined;
          let refresh = false;
          more.setAttribute("aria-busy", "true");
          if (archived) {
            const page = archives;
            if (!page) return;
            first = await readArchives(page);
            if (page !== archives || page.failed) return;
          } else {
            const {recentError, sessions} = controller.store.getSnapshot();
            refresh = !!recentError;
            await controller.refreshRecentSessions(refresh ? "first" : "next", viewOptions.groupBy === "flat" ? 256 : undefined);
            more.removeAttribute("aria-busy");
            const view = controller.store.getSnapshot();
            if (view.recentError || viewOptions.archivedFilter === "only") return;
            if (!refresh) {
              for (let i = sessions.length; i < view.sessions.length; i++) {
                const row = view.sessions[i]!;
                if (!row.archived && (!row.draftKind || row.sessionId === view.activeSessionId)) {
                  first = row.sessionId;
                  break;
                }
              }
            }
          }
          if (!root.isConnected || (doc.activeElement !== more && doc.activeElement !== doc.body)) return;
          const target = (refresh || first ? revealPage?.(first) : null)
            ?? (more.isConnected ? more : root.parentElement?.querySelector<HTMLElement>('[data-action="search-history"]'));
          target?.focus();
        };
        action = more;
      }
      if (archived) {
        if (archives?.request) action.setAttribute("aria-busy","true");
        else action.removeAttribute("aria-busy");
      }
      const label = archived ? t(error ? "nav.refreshArchived" : "nav.loadArchived")
        : t(error ? "tasks.refresh" : "nav.loadOlder");
      if (action.textContent !== label) action.textContent = label;
      if (!action.parentNode) root.append(action);
      if (error) {
        if (!status) {
          status = doc.createElement("p");
          status.setAttribute("role", "status");
        }
        if (!status.parentNode) root.insertBefore(status, action);
        if (status.textContent !== error) status.textContent = error;
      }
    };
  }
  const activePager = pager(false);
  const archivedPager = pager(true);
  function renderPaging(count: number, next: object | null, error: string | null) {
    const onlyArchives = viewOptions.archivedFilter === "only";
    showOrderNotice();
    renderArchivedEmpty(onlyArchives && !count && !archives?.request && !archives?.next && !archives?.failed);
    activePager(!onlyArchives && !!next, onlyArchives ? null : error);
    archivedPager(!!archives?.next, archives?.failed ? t("nav.archivesUnavailable") : null);
  }

  function button(action: string, label: string) {
    const el = doc.createElement("button");
    el.type = "button";
    el.dataset.action = action;
    el.textContent = label;
    return el;
  }

  function markCurrent(row: HTMLElement) {
    const visible = conversationVisible();
    if (visible === (row.getAttribute("aria-current") === "page")) return;
    if (visible) row.setAttribute("aria-current", "page");
    else row.removeAttribute("aria-current");
    if (row.dataset.sessionId) row.classList.toggle("is-active", visible);
  }

  function updateSelection() {
    const {activeSessionId, activeWorkspaceId} = controller.store.getSnapshot();
    const row = activeSessionId ? root.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(activeSessionId)}"]`)
      : activeWorkspaceId && root.querySelector<HTMLElement>(`[data-action="workspace-draft"][data-workspace-id="${CSS.escape(activeWorkspaceId)}"]`);
    if (row) markCurrent(row);
  }

  let armedTitle: string | undefined;
  const disarmRename = () => { armedTitle = undefined; };
  let editing: {row: HTMLButtonElement; close: () => void} | undefined;

  function editTitle({wrapper, row, item}: SessionRow) {
    editing?.close();
    preview.retire(row);
    const target = {session:item.sessionId, title:item.title ?? null};
    const input = doc.createElement("input");
    input.className = "rsi-title-editor";
    input.setAttribute("aria-label", t("rename.name"));
    input.value = target.title ?? "";
    function close() {
      editing = undefined;
      input.onblur = null;
      input.remove();
      wrapper.classList.remove("is-renaming");
    }
    function finish() {
      close();
      row.focus({preventScroll:true});
    }
    editing = {row, close};
    input.onblur = close;
    input.oninput = () => input.setCustomValidity("");
    input.onkeydown = async event => {
      event.stopPropagation();
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape") { event.preventDefault(); finish(); return; }
      if (event.key !== "Enter" || input.readOnly) return;
      event.preventDefault();
      const title = input.value.trim();
      if (!title || title === target.title) return finish();
      if (!validSessionTitle(title)) {
        input.setCustomValidity(t("rename.invalid"));
        input.reportValidity();
        return;
      }
      input.readOnly = true;
      try {
        await controller.renameSession(target, title);
        if (input.isConnected) finish();
      } catch (error) {
        if (!input.isConnected) return;
        input.readOnly = false;
        input.setCustomValidity(error instanceof Error ? error.message : String(error));
        input.reportValidity();
      }
    };
    wrapper.append(input);
    wrapper.classList.add("is-renaming");
    input.select();
  }

  function resetTitle(label: HTMLSpanElement) {
    if (!label.hasAttribute("data-marquee")) return;
    label.removeAttribute("data-marquee");
    label.style.removeProperty("--rsi-marquee-range");
  }

  function createSessionRow(wrapper: HTMLElement, item: SessionSummaryItem): SessionRow {
    const row = doc.createElement("button");
    row.type = "button";
    row.className = "rsi-session-item";
    const label = doc.createElement("span");
    label.className = "rsi-session-title";
    const travel = doc.createElement("span");
    const title = doc.createTextNode("");
    travel.append(title);
    label.append(travel);
    row.append(label);
    wrapper.append(row);
    const binding: SessionRow = {wrapper, item, row, labelEl: label, title, active:false};
    if (viewOptions.groupBy === "flat") {
      wrapper.className = "rsi-session-flat-row";
      row.setAttribute("role", "treeitem");
    }
    rowBindings.set(wrapper, binding);
    row.onclick = () => { navigate(); void controller.selectSession(binding.item); };
    wrapper.onpointerenter = event => {
      if (event.pointerType === "touch") return;
      const overflow = label.scrollWidth - label.clientWidth;
      if (overflow <= 8) return;
      label.setAttribute("data-marquee", "");
      label.style.setProperty("--rsi-marquee-range", String(overflow));
    };
    wrapper.onpointerleave = () => resetTitle(label);
    label.onmousedown = event => {
      if (event.detail !== 1 || event.button !== 0) return;
      armedTitle = binding.item.sessionId;
      doc.defaultView?.addEventListener?.("blur", disarmRename, {once:true});
    };
    label.ondblclick = event => {
      event.stopPropagation();
      if (binding.item.draftKind || armedTitle !== binding.item.sessionId) return;
      disarmRename();
      editTitle(binding);
    };
    return binding;
  }

  function pinButton(binding: SessionRow) {
    const pin = button("pin-session", "");
    pin.className = "rsi-btn-ghost rsi-row-action";
    pin.append(icon(doc, "pin"));
    let busy = false;
    pin.onclick = async () => {
      if (busy) return;
      const {sessionId, pinned} = binding.item;
      busy = true;
      binding.pinBusy = pin;
      pin.setAttribute("aria-busy", "true");
      try { await controller.setSessionPin(sessionId, !pinned); }
      catch (error) { controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)})); }
      finally {
        busy = false;
        if (binding.pinBusy === pin) binding.pinBusy = undefined;
        pin.removeAttribute("aria-busy");
      }
    };
    return pin;
  }

  function labelAction(
    control: HTMLButtonElement,
    label: string,
    title: string,
    titleChanged: boolean,
    prevLabel: string | undefined,
  ): string {
    if (!titleChanged && prevLabel === label) return label;
    if (prevLabel !== label) control.title = label;
    control.setAttribute("aria-label", `${label} · ${title}`);
    return label;
  }

  const cachedTitles = new WeakMap<SessionSummaryItem, { loc: string; text: string; rowKey: string }>();

  function syncTail(binding: SessionRow, nextStatus?: string) {
    const {item, row} = binding;
    if (item.draftKind) {
      if (binding.tailStatus !== undefined) {
        delete row.dataset.tailStatus;
        binding.tailStatus = undefined;
      }
      if (binding.tailTime !== undefined) {
        delete row.dataset.tailTime;
        binding.tailTime = undefined;
      }
      return;
    }
    if (binding.tailStatus !== nextStatus) {
      binding.tailStatus = nextStatus;
      if (nextStatus !== undefined) row.setAttribute("data-tail-status", nextStatus);
      else row.removeAttribute("data-tail-status");
    }
    const nextTime = item.lastActivityMs !== undefined ? formatCompactRelativeTime(item.lastActivityMs) : undefined;
    if (binding.tailTime !== nextTime) {
      binding.tailTime = nextTime;
      if (nextTime !== undefined) row.setAttribute("data-tail-time", nextTime);
      else row.removeAttribute("data-tail-time");
    }
  }

  function syncStatus(binding: SessionRow) {
    const {item, row} = binding;
    const entry = !item.draftKind && !item.archived && attention.get(item.sessionId);
    if (!entry) {
      binding.badge?.remove();
      binding.badge = undefined;
      syncTail(binding);
      return;
    }
    const {state, dot, label, pill, reminder} = attentionDisplay(entry);
    if (!binding.badge) {
      const badge = binding.badge = doc.createElement("span");
      badge.className = "rsi-badge-attention";
      badge.setAttribute("role", "img");
      badge.append(stateDot(doc, dot));
      row.prepend(badge);
    }
    const {badge} = binding;
    if (badge.title !== label || badge.dataset.status !== state) {
      setDotState(badge.firstElementChild as HTMLElement, dot);
      badge.setAttribute("aria-label", label);
      badge.title = label;
      badge.dataset.status = state;
      badge.classList.toggle("has-reminder", reminder);
    }
    syncTail(binding, pill);
  }

  let cachedRowLocale = "";
  let cachedPinLabel = "";
  let cachedUnpinLabel = "";
  let cachedArchiveLabel = "";
  let cachedActionsPrefix = "";
  let cachedActionsSuffix = "";

  function updateCachedRowLabels(loc: string) {
    cachedRowLocale = loc;
    cachedPinLabel = t("nav.pin");
    cachedUnpinLabel = t("nav.unpin");
    cachedArchiveLabel = t("archive.title");
    const tpl = t("nav.sessionActions", {name: "\0"});
    const splitAt = tpl.indexOf("\0");
    cachedActionsPrefix = splitAt >= 0 ? tpl.slice(0, splitAt) : tpl;
    cachedActionsSuffix = splitAt >= 0 ? tpl.slice(splitAt + 1) : "";
  }

  function renderSessionRow(item: SessionSummaryItem, reused?: HTMLElement) {
    const loc = localeStore.getSnapshot();
    if (loc !== cachedRowLocale) updateCachedRowLabels(loc);
    const {activeSessionId, canArchive} = controller.store.getSnapshot();
    const flat = viewOptions.groupBy === "flat";
    const wrapper = reused ?? doc.createElement(flat ? "div" : "li");
    const binding = reused ? rowBindings.get(reused)! : createSessionRow(wrapper, item);
    const wasPooled = Boolean(binding.pooledAction);
    binding.pooledAction = false;
    const previous = reused && binding.item;
    binding.item = item;
    const {row, title} = binding;
    let cachedTitleEntry = cachedTitles.get(item);
    if (!cachedTitleEntry || cachedTitleEntry.loc !== loc) {
      cachedTitleEntry = { loc, text: conversationTitle(item.title, item.draftKind), rowKey: `session:${item.sessionId}` };
      cachedTitles.set(item, cachedTitleEntry);
    }
    const changed = previous?.sessionId !== item.sessionId;
    if (changed) {
      row.setAttribute("data-session-id", item.sessionId);
      row.setAttribute("data-row-key", cachedTitleEntry.rowKey);
    }
    const isArchived = Boolean(item.archived);
    if (binding.archived !== isArchived) {
      binding.archived = isArchived;
      row.classList.toggle("is-archived", isArchived);
    }
    const isDraggable = !isArchived && !item.draftKind;
    if (binding.draggable !== isDraggable || previous?.workspaceId !== item.workspaceId) {
      if (isDraggable && item.workspaceId) row.setAttribute("aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");
      else if (reused) row.removeAttribute("aria-keyshortcuts");
    }
    if (binding.draggable !== isDraggable) {
      binding.draggable = isDraggable;
      row.draggable = isDraggable;
    }
    const renamed = changed || previous.title !== item.title;
    if (preview.active === row) {
      if (renamed || previous.cwd !== item.cwd || previous.draftKind !== item.draftKind ||
          previous.schedule?.title !== item.schedule?.title || previous.schedule?.due_ms !== item.schedule?.due_ms) {
        preview.retire(row);
      } else if (previous.lastActivityMs !== item.lastActivityMs || previous.archived !== item.archived) {
        preview.refreshStatus(item);
      }
    }
    if (renamed) {
      row.title = item.title === null ? item.sessionId : cachedTitleEntry.text;
      if (item.title === null) row.setAttribute("aria-description", item.sessionId);
      else if (previous?.title === null) row.removeAttribute("aria-description");
    }
    const active = item.sessionId === activeSessionId;
    if (flat && (!reused || active !== binding.active)) row.setAttribute("aria-selected", String(active));
    if (active) markCurrent(row);
    else if (binding.active) {
      row.removeAttribute("aria-current");
      row.classList.remove("is-active");
    }
    binding.active = active;

    const text = cachedTitleEntry.text;
    const titleChanged = binding.titleText !== text;
    if (titleChanged) {
      binding.titleText = text;
      title.data = text;
    }
    if (reused && (changed || titleChanged)) resetTitle(binding.labelEl);
    if (item.schedule) {
      if(!binding.clock) {
        const clock=binding.clock=doc.createElement("span");
        clock.className="rsi-session-clock";
        clock.setAttribute("role","img");
        clock.append(icon(doc,"clock"));
        row.append(clock);
      }
      if (!item.schedule.title || previous?.schedule?.title !== item.schedule.title) {
        binding.clock.setAttribute("aria-label",item.schedule.title ? conversationTitle(item.schedule.title) : t("schedule.fromSchedule"));
      }
    } else if (binding.clock) {
      binding.clock.remove();
      binding.clock=undefined;
    }
    syncStatus(binding);

    const showPin = item.pinned !== undefined && !item.archived && !item.draftKind;
    const showArchive = canArchive && !item.draftKind;
    if (menu.active && (renamed || previous.archived !== item.archived || previous.workspaceId !== item.workspaceId || previous.draftKind !== item.draftKind || previous.pinned !== item.pinned
        || !!binding.pin !== showPin || !!binding.archive !== showArchive)) menu.retire(row);
    // Let an outstanding change finish on its original button, even when the row is reused.
    if (binding.pin && (!showPin || (changed && binding.pinBusy === binding.pin))) {
      binding.pin.remove();
      binding.pin = undefined;
      binding.pinLabel = undefined;
      binding.pinned = undefined;
    }
    if (showPin) {
      const created = !binding.pin;
      if (!binding.pin) {
        binding.pin = pinButton(binding);
        wrapper.append(binding.pin);
      }
      const pin = binding.pin;
      if (created || changed) pin.setAttribute("data-pin-session", item.sessionId);
      const wantPinned = Boolean(item.pinned);
      if (created ? wantPinned : binding.pinned !== wantPinned) {
        pin.classList.toggle("is-pinned", wantPinned);
      }
      binding.pinned = wantPinned;
      binding.pinLabel = labelAction(pin, wantPinned ? cachedUnpinLabel : cachedPinLabel, text, titleChanged, binding.pinLabel);
    }
    if (binding.archive && (!showArchive || !!previous?.archived !== isArchived)) {
      binding.archive.remove();
      binding.archive = undefined;
      binding.archiveLabel = undefined;
    }
    if (showArchive) {
      const created = !binding.archive;
      if (!binding.archive) {
        const action = button("archive-session", "");
        action.className = "rsi-btn-ghost rsi-row-action";
        action.append(icon(doc, isArchived ? "archive-off" : "archive"));
        action.onclick = () => archive(binding.item);
        wrapper.insertBefore(action, binding.pin ?? null);
        binding.archive = action;
      }
      if (created || changed) binding.archive.setAttribute("data-archive-session", item.sessionId);
      binding.archiveLabel = labelAction(binding.archive, isArchived ? t("nav.unarchive") : cachedArchiveLabel, text, titleChanged, binding.archiveLabel);
    }
    if (extensions.size) {
      const prevForExt = wasPooled ? undefined : previous || undefined;
      for (const sync of extensions) sync(binding, prevForExt);
    }
    return wrapper;
  }

  function place(parent: HTMLElement, child: HTMLElement, before: ChildNode | null) {
    if (child !== before) {
      if (parent.moveBefore && child.isConnected && parent.isConnected) parent.moveBefore(child, before);
      else parent.insertBefore(child, before);
    }
    return child.nextSibling;
  }

  const movable = (item: SessionSummaryItem) =>
    !item.archived && !item.draftKind && !!item.workspaceId && !moving &&
    (!orderPage || orderPage.order?.has(item.sessionId)) && controller.store.getSnapshot().connected;
  const peers = (a: SessionSummaryItem, b: SessionSummaryItem) =>
    a.workspaceId === b.workspaceId && !!a.pinned === !!b.pinned &&
    !b.archived && !b.draftKind && a.sessionId !== b.sessionId;

  async function moveSession(item: SessionSummaryItem, target: SessionSummaryItem, after: boolean) {
    if (!movable(item) || !peers(item, target)) return;
    const previous = viewOptions;
    moving = true;
    try {
      const order = orderPage?.order ?? await loadOrder();
      if (!order || !watchers || previous !== viewOptions) return;
      const before = sessionMove(order, item, target, after);
      revealedSession = item.sessionId;
      if (before !== undefined && !await controller.reorderSessionInWorkspace(item.workspaceId!, item.sessionId, before)) {
        throw Error(t("nav.orderChanged"));
      }
      if (viewOptions === previous && watchers) setViewOptions({orderBy:"manual"});
    } catch (error) {
      controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : t("nav.orderUnknown")}));
    } finally {
      moving = false;
    }
  }

  function sessionMoves(item: SessionSummaryItem): ContextCommand[] {
    if (!movable(item)) return [];
    const rows = viewOptions.groupBy === "flat" ? flatView?.sorted : sections.get(item.workspaceId!)?.rows;
    const index = rows?.findIndex(row => row.sessionId === item.sessionId) ?? -1;
    if (!rows || index < 0) return [];
    const commands: ContextCommand[] = [];
    for (const step of [-1, 1]) {
      for (let i=index+step; i>=0 && i<rows.length; i+=step) {
        const target = rows[i]!;
        if (!peers(item, target)) continue;
        commands.push({
          id: step < 0 ? "move-up" : "move-down",
          label: t(step < 0 ? "nav.moveUp" : "nav.moveDown"),
          onSelect: () => moveSession(item, target, step > 0),
        });
        break;
      }
    }
    return commands;
  }

  const eventRow = (event: Event) => event.target instanceof HTMLElement
    ? event.target.closest<HTMLButtonElement>(".rsi-session-item[data-session-id]") : null;
  let movingRow: SessionSummaryItem | undefined;
  let marker: HTMLElement | undefined;
  function endSessionDrag() {
    if (marker) delete marker.dataset.dropAt;
    marker = movingRow = undefined;
  }
  root.addEventListener("dragstart", event => {
    const row = eventRow(event);
    const data = event.dataTransfer;
    if (!row || !data) return;
    const item = bindingFor(row).item;
    if (item.draftKind || item.archived) return event.preventDefault();
    const copy = item.sessionId !== controller.store.getSnapshot().activeSessionId;
    if (copy) workspaceMenuCallbacks.fileTransfers?.beginDrag(row, data, {
      sourceSessionId:item.sessionId, label:item.title ? conversationTitle(item.title) : item.sessionId,
    });
    if (movable(item)) {
      movingRow = item;
      data.effectAllowed = copy ? "copyMove" : "move";
      if (!copy) data.setData("application/x-rsi-session-reorder", "move");
      row.addEventListener("dragend", endSessionDrag, {once:true});
    } else if (!copy) event.preventDefault();
  });
  root.addEventListener("dragover", event => {
    if (!movingRow || !event.dataTransfer) return;
    const row = eventRow(event);
    if (marker && marker !== row?.parentElement) delete marker.dataset.dropAt;
    if (!row || !peers(movingRow, bindingFor(row).item)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    marker = row.parentElement!;
    const bounds = row.getBoundingClientRect();
    const side = event.clientY < bounds.y + bounds.height / 2 ? "before" : "after";
    if (marker.dataset.dropAt !== side) marker.dataset.dropAt = side;
  });
  root.addEventListener("dragleave", event => {
    if (marker && (!(event.relatedTarget instanceof Node) || !marker.contains(event.relatedTarget))) {
      delete marker.dataset.dropAt;
    }
  });
  root.addEventListener("drop", event => {
    const source = movingRow;
    const row = eventRow(event);
    const half = marker && marker === row?.parentElement ? marker.dataset.dropAt : null;
    endSessionDrag();
    if (!source || !row || !half) return;
    event.preventDefault();
    void moveSession(source, bindingFor(row).item, half === "after");
  });
  root.addEventListener("keydown", event => {
    if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing ||
        (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
    const row = eventRow(event);
    if (!row) return;
    const action = event.key === "ArrowUp" ? "move-up" : "move-down";
    const command = sessionMoves(bindingFor(row).item).find(command => command.id === action);
    if (!command) return;
    event.preventDefault();
    void command.onSelect();
  });

  let dragged: string | undefined;
  let groupedWorkspaces: WorkspaceItem[] | undefined;
  let parentOf: Map<string, string> | undefined;
  const workspaceSiblings = new Map<string, string[]>();

  function groupWorkspaces(workspaces: WorkspaceItem[], nested: boolean) {
    if (groupedWorkspaces === workspaces && nested === !!parentOf) return;
    groupedWorkspaces = workspaces;
    parentOf = nested ? workspaceParents(workspaces) : undefined;
    workspaceSiblings.clear();
    for (const {id} of workspaces) {
      const parent = parentOf?.get(id) ?? "";
      const siblings = workspaceSiblings.get(parent);
      if (siblings) siblings.push(id);
      else workspaceSiblings.set(parent, [id]);
    }
  }

  async function moveWorkspace(id: string, order: string[], index: number) {
    if (order[index] === id || order[index - 1] === id) return;
    try {
      await controller.moveWorkspace(id, order[index] ?? null);
    } catch (error) {
      controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
    }
  }

  function createSection(key: string) {
    const section = doc.createElement("div");
    section.setAttribute("role", "group");
    section.className = "rsi-workspace-group";
    const heading = doc.createElement("div");
    heading.className = "rsi-workspace-row";
    heading.dataset.rowKey = `workspace:${key || "ungrouped"}`;
    section.append(heading);
    let branch: HTMLDivElement | undefined;
    const toggle = button("toggle-workspace", "");
    toggle.dataset.workspaceId = key;
    toggle.className = "rsi-disclosure";
    const folderSlot = doc.createElement("span");
    folderSlot.className = "rsi-ws-folder";
    folderSlot.setAttribute("aria-hidden", "true");
    const chevronSlot = doc.createElement("span");
    chevronSlot.className = "rsi-ws-chevron";
    chevronSlot.setAttribute("aria-hidden", "true");
    chevronSlot.append(icon(doc, "triangle-right"));
    toggle.append(folderSlot, chevronSlot);
    const select = key ? button("select-workspace", "") : doc.createElement("span");
    select.className = "rsi-workspace-name";
    heading.append(toggle, select);
    let group: Group;
    let folderGlyph: SVGSVGElement | undefined;
    let draftRow: HTMLLIElement | undefined;
    let draftBtn: HTMLButtonElement | undefined;
    let children: HTMLUListElement | undefined;
    let more: HTMLLIElement | undefined;
    let firstHidden = 0;
    const visible = new Map<string, HTMLElement>();

    function toggleExpanded() {
      rowsShown.set(key, toggle.getAttribute("aria-expanded") === "true" ? 0 : pageSize);
      draw();
    }

    function openWorkspaceMenu(trigger: HTMLElement, point?: MouseEvent) {
      if (!key || !group.workspace || !group.record) return;
      const ws = group.record;
      const name = group.workspace.name;
      const resolveReveal = ws.location.kind === "local" && workspaceMenuCallbacks.resolveFolderReveal;
      let reveal: RevealFolder | undefined;
      const actions: ContextAction[] = [
        {
          id: "edit",
          label: t("workspace.edit"),
          icon: "edit-outline",
          disabled: !workspaceMenuCallbacks.editWorkspace,
          onSelect: () => workspaceMenuCallbacks.editWorkspace?.(ws),
        },
      ];
      if (resolveReveal) {
        actions.push({
          id: "reveal",
          label: t("workspace.reveal"),
          icon: "folder",
          disabled: true,
          onSelect: () => reveal?.(ws.path),
        });
      }
      actions.push(
        {
          id: "archive-all",
          label: t("workspace.archiveAll"),
          icon: "archive",
          onSelect: () => workspaceMenuCallbacks.archiveWorkspace?.(key, name),
        },
        {
          id: "delete",
          label: t("workspace.delete"),
          icon: "trash",
          danger: true,
          separatorBefore: true,
          disabled: !workspaceMenuCallbacks.deleteWorkspace,
          onSelect: () => workspaceMenuCallbacks.deleteWorkspace?.(ws, name),
        },
      );
      wsContextMenu ??= createContextMenu(doc);
      wsContextMenu.open(trigger, actions, point, host => {
        heading.classList.add("is-menu-open");
        if (resolveReveal) {
          const button = host.querySelector<HTMLButtonElement>('[data-menu-action="reveal"]')!;
          void resolveReveal().then(launch => {
            if (!launch || !button.isConnected) return;
            reveal = launch;
            button.disabled = false;
          });
        }
        const archiveAll = host.querySelector<HTMLButtonElement>('[data-menu-action="archive-all"]')!;
        syncWorkspaceMenu = () => {
          if (!trigger.isConnected || group.workspace?.name !== name ||
              group.record?.environmentRevision !== ws.environmentRevision) {
            wsContextMenu!.close();
            return;
          }
          const disabled = !workspaceMenuCallbacks.archiveWorkspace ||
            !controller.store.getSnapshot().canArchive || !group.rows.some(row => !row.archived);
          if (archiveAll.disabled === disabled) return;
          if (disabled && archiveAll === doc.activeElement) {
            host.querySelector<HTMLButtonElement>('[data-menu-action="edit"]')!.focus();
          }
          archiveAll.disabled = disabled;
        };
        syncWorkspaceMenu();
        return () => {
          syncWorkspaceMenu = undefined;
          heading.classList.remove("is-menu-open");
        };
      });
    }

    const updateHeader = key ? workspaceActions() : undefined;

    function workspaceActions() {
      const label = doc.createElement("span");
      label.className = "rsi-session-title";
      select.append(label);
      select.dataset.workspaceId = key;
      select.onclick = toggleExpanded;
      const siblings = () => workspaceSiblings.get(parentOf?.get(key) ?? "")!;
      select.setAttribute("aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");
      select.onkeydown = event => {
        if (!event.altKey || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
        event.preventDefault();
        const order = siblings();
        const i = order.indexOf(key);
        if (event.key === "ArrowUp" && i > 0) void moveWorkspace(key, order, i - 1);
        if (event.key === "ArrowDown" && i < order.length - 1) void moveWorkspace(key, order, i + 2);
      };
      heading.draggable = true;
      heading.ondragstart = event => {
        if (!event.dataTransfer) return;
        dragged = key;
        event.dataTransfer.setData("application/x-rsi-workspace", key);
        event.dataTransfer.effectAllowed = "move";
      };
      heading.ondragend = () => {
        dragged = undefined;
        delete heading.dataset.dropAt;
      };
      const canDrop = () => dragged && dragged !== key && parentOf?.get(dragged) === parentOf?.get(key);
      const afterRow = (event: DragEvent) => {
        const bounds = heading.getBoundingClientRect();
        return event.clientY > bounds.top + bounds.height / 2;
      };
      heading.ondragover = event => {
        if (!canDrop()) return;
        event.preventDefault();
        heading.dataset.dropAt = afterRow(event) ? "after" : "before";
      };
      heading.ondragleave = () => { delete heading.dataset.dropAt; };
      heading.ondrop = event => {
        delete heading.dataset.dropAt;
        if (!canDrop()) return;
        event.preventDefault();
        const order = siblings();
        void moveWorkspace(dragged!, order, order.indexOf(key) + (afterRow(event) ? 1 : 0));
        dragged = undefined;
      };
      const actions = doc.createElement("span");
      actions.className = "rsi-ws-row-actions";
      const moreBtn = button("workspace-actions", "");
      moreBtn.className = "rsi-btn-ghost";
      moreBtn.dataset.workspaceId = key;
      moreBtn.setAttribute("aria-haspopup", "menu");
      moreBtn.setAttribute("aria-expanded", "false");
      moreBtn.append(icon(doc, "more"));
      moreBtn.onclick = event => {
        event.stopPropagation();
        openWorkspaceMenu(moreBtn);
      };
      const add = button("new-workspace-session", "");
      add.className = "rsi-btn-ghost";
      add.dataset.workspaceId = key;
      add.append(icon(doc, "new-chat"));
      add.onclick = event => {
        event.stopPropagation();
        rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
        navigate();
        void controller.startNewSession(key);
      };
      actions.append(moreBtn, add);
      heading.append(actions);
      heading.addEventListener("contextmenu", event => {
        if (event.defaultPrevented) return;
        event.preventDefault();
        openWorkspaceMenu(moreBtn, event);
      });
      heading.addEventListener("keydown", event => {
        if (event.defaultPrevented || !isMenuKey(event)) return;
        event.preventDefault();
        openWorkspaceMenu(moreBtn);
      });

      function nameAction(control: HTMLButtonElement, action: string, name: string) {
        const title = `${action} · ${name}`;
        if (control.title === title) return;
        control.title = title;
        control.setAttribute("aria-label", title);
      }

      return (ws: WorkspaceLabel, refresh: boolean, active: boolean, currentDraft: boolean) => {
        if (refresh) {
          if (label.textContent !== ws.name) label.textContent = ws.name;
          select.setAttribute("aria-description", [ws.path, ...(group.record?.extraPaths ?? []), t("workspace.reorderHint")].join("\n"));
          moreBtn.title = t("workspace.actions", { name: ws.name });
          moreBtn.setAttribute("aria-label", moreBtn.title);
          nameAction(add, t("nav.newSession"), ws.name);
        }
        if (heading.classList.contains("is-active-workspace") !== active) {
          heading.classList.toggle("is-active-workspace", active);
          if (active) select.setAttribute("aria-current", "true");
          else select.removeAttribute("aria-current");
        }
        if (currentDraft || controller.hasRetainedWorkspaceDraft(key)) {
          if (!draftRow) {
            draftRow = doc.createElement("li");
            draftBtn = button("workspace-draft", "");
            draftBtn.dataset.workspaceId = key;
            draftBtn.className = "rsi-workspace-draft";
            draftBtn.onclick = () => {
              rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
              navigate();
              controller.selectWorkspace(key, "blank");
            };
            draftRow.append(draftBtn);
          }
          const title = t("nav.newSession");
          if (draftBtn!.textContent !== title) draftBtn!.textContent = title;
          nameAction(draftBtn!, title, ws.name);
          if (currentDraft) markCurrent(draftBtn!);
          else draftBtn!.removeAttribute("aria-current");
        } else if (draftRow) {
          draftRow.remove();
          draftRow = undefined;
          draftBtn = undefined;
        }
      };
    }

    function draw(shown = 0) {
      const {activeWorkspaceId} = controller.store.getSnapshot();
      const limit = rowsShown.get(key) ?? (key === activeWorkspaceId || !key || !!branch || group.hasPin ||
        (viewOptions.archivedFilter === "only" && group.rows.length > 0) ? pageSize : 0);
      if (branch && branch.hidden !== !limit) branch.hidden = !limit;
      const desired = limit > 0 ? "folder-open" : "folder";
      if (folderGlyph?.getAttribute("data-icon") !== desired) {
        toggle.setAttribute("aria-expanded", String(limit > 0));
        folderGlyph?.remove();
        folderGlyph = icon(doc, desired);
        folderSlot.append(folderGlyph);
      }
      if (!limit) {
        if (hasEffects()) releaseRows();
        children?.remove();
        children = more = undefined;
        visible.clear();
        return;
      }
      if (!children) {
        children = doc.createElement("ul");
        children.className = "rsi-session-list";
        if (branch) section.insertBefore(children, branch);
        else section.append(children);
      }
      const list = children;
      const leading = (draftRow ? 1 : 0) + (group.activeBlank ? 1 : 0);
      let cursor: ChildNode | null = shown
        ? list.children.item(shown + leading) : list.firstChild;
      if (!shown && draftRow) cursor = place(list, draftRow, cursor);
      function show(item: SessionSummaryItem) {
        const previous = visible.get(item.sessionId);
        const row = renderSessionRow(item, previous);
        if (!previous) visible.set(item.sessionId, row);
        cursor = place(list, row, cursor);
      }
      if (!shown && group.activeBlank) show(group.activeBlank);
      const count = Math.min(group.rows.length, limit);
      for (let i = shown; i < count; i++) show(group.rows[i]!);
      firstHidden = count;
      const {activeSessionId} = controller.store.getSnapshot();
      for (let i = count; i < Math.min(group.rows.length, attentionLimit); i++) {
        const item = group.rows[i]!;
        if (item.pinned || item.sessionId === activeSessionId || item.sessionId === revealedSession ||
            (!item.archived && !item.draftKind && attention.get(item.sessionId))) {
          show(item);
          if (i === firstHidden) firstHidden++;
        }
      }
      for (const index of group.required) {
        if (index < count) continue;
        show(group.rows[index]!);
        if (index === firstHidden) firstHidden++;
      }
      while (cursor && cursor !== more) {
        const next = cursor.nextSibling;
        if (hasEffects()) releaseRow(cursor as HTMLElement);
        visible.delete(rowBindings.get(cursor as HTMLElement)!.item.sessionId);
        cursor.remove();
        cursor = next;
      }
      if (firstHidden < group.rows.length) {
        if (!more) {
          more = doc.createElement("li");
          const action = button("more-in-workspace", "");
          action.dataset.workspaceId = key;
          action.className = "rsi-workspace-more";
          action.onclick = () => {
            const target = group.rows[firstHidden]!;
            rowsShown.set(key, firstHidden + pageSize);
            draw(firstHidden);
            rowBindings.get(visible.get(target.sessionId)!)!.row.focus();
          };
          more.append(action);
          list.append(more);
        }
        const action = more.firstElementChild as HTMLButtonElement;
        const title = t("nav.moreInWorkspace", {workspace:section.getAttribute("aria-label")!});
        if (action.textContent !== title) action.title = action.textContent = title;
      } else {
        more?.remove();
        more = undefined;
      }
    }

    toggle.onclick = () => toggleExpanded();

    function releaseRows() {
      for (const wrapper of visible.values()) releaseRow(wrapper);
    }

    function release() {
      preview.retire(select);
      releaseRows();
    }

    return {section, draw, release, get rows() { return group.rows; }, get record() { return group.record; }, update(next: Group, nested: boolean) {
      if (preview.active === select && (group.record !== next.record || group.workspace?.name !== next.workspace?.name)) {
        preview.retire(select);
      }
      const name = next.workspace?.name ?? t("nav.otherSessions");
      const refresh = next.workspace ? group?.workspace !== next.workspace : select.textContent !== name;
      if (refresh) {
        section.setAttribute("aria-label", name);
        toggle.setAttribute("aria-label", t("nav.toggleWorkspace", {workspace:name}));
        if (!next.workspace) select.textContent = name;
      }
      group = next;
      if (nested && !branch) {
        branch = doc.createElement("div");
        branch.className = "rsi-workspace-children";
        section.append(branch);
      } else if (!nested && branch) {
        branch.remove();
        branch = undefined;
      }
      const {activeWorkspaceId, activeSessionId} = controller.store.getSnapshot();
      const active = key === activeWorkspaceId;
      if (group.workspace) {
        const draft = active && !activeSessionId && viewOptions.archivedFilter !== "only";
        updateHeader!(group.workspace, refresh, active, draft);
      }
      draw();
      return branch;
    }};
  }

  const sections = new Map<string, ReturnType<typeof createSection>>();

  function drawDirectory() {
    const {workspaces, sessions: rawSessions, activeWorkspaceId, activeWorkspace, activeSessionId: selected, activeSummary,
      recentNext, recentError} = controller.store.getSnapshot();
    const {groupBy, archivedFilter} = viewOptions;
    const all = mergeSessionsForFilter(rawSessions);
    const pending = controller.deletingSessionIds;
    const activeSessionId = selected && pending?.has(selected) ? null : selected;
    const sessions = pending?.size ? all.filter(row => !pending.has(row.sessionId)) : all;
    const order = currentOrder(rawSessions);
    const label = t(groupBy === "flat" ? "nav.sessionList" : "nav.workspaceList");
    if (root.getAttribute("aria-label") !== label) root.setAttribute("aria-label", label);
    if (root.dataset.groupMode !== groupBy) root.dataset.groupMode = groupBy;

    // Virtualized flat mode (`O(visible)` DOM nodes for 3,000+ sessions).
    if (groupBy === "flat") {
      flatRowPitch = coarsePointer?.matches ? 44 : 34;
      let rows = sessions;
      if (
        archivedFilter !== "only" &&
        activeSessionId &&
        !activeSummary?.archived &&
        !sessions.some(s => s.sessionId === activeSessionId)
      ) {
        rows = [{
          sessionId: activeSessionId,
          workspaceId: activeWorkspaceId ?? undefined,
          cwd: activeWorkspace?.path ?? "",
          title: activeSummary?.title ?? null,
          draftKind: activeSummary?.draftKind,
        }, ...sessions];
      }
      const replaced = flatView?.source !== rows;
      const sorted = sortFlatForView(rows, activeSessionId, order);
      lastSelected = activeSessionId;
      if (!flatContainer || !flatVirtual || !flatContainer.isConnected) {
        clearFlatVirtual();
        clearSections();
        root.replaceChildren();
        flatContainer = doc.createElement("div");
        flatContainer.className = "rsi-session-flat-tree";
        flatContainer.setAttribute("role", "tree");
        flatContainer.setAttribute("aria-label", t("nav.sessionList"));
        root.append(flatContainer);
        coarsePointer?.addEventListener("change", render);
        flatVirtual = createVirtualList<SessionSummaryItem, "flat">({
          doc,
          host: flatContainer,
          scrollPort: root,
          threshold: 48,
          overscanPx: 0,
          fixedHeight: () => flatRowPitch,
          keyCache: flatKeyCache,
          getKey: item => item.sessionId,
          getFocusTarget: el => rowBindings.get(el)!.row,
          renderItem: (item, existing) => renderSessionRow(item, existing ?? flatRowPool.pop()),
          onUnmountItem: (_key, el) => parkFlatRow(el),
        });
      }
      flatVirtual.update(sorted, "flat", anchor ? {anchor} : undefined);
      if (replaced) releaseFlatPool();
      anchor = null;
      revealPage = revealFlatPage;
      renderPaging(sorted.length, recentNext, recentError);
      // A store update can render synchronously before the current directory read releases its slot.
      if (recentNext && !recentError && archivedFilter !== "only") queueMicrotask(fillFlatList);
      return;
    }

    clearFlatVirtual();
    if (flatView && (flatView.source !== sessions || flatView.order !== order || flatView.filter !== archivedFilter)) {
      flatView = undefined;
      releaseFlatPool();
    }
    const groups = new Map<string, Group>();
    const workspaceNames = labels(workspaces);
    for (const record of workspaces) {
      groups.set(record.id, {workspace:workspaceNames.get(record.id), record, rows:[], required:[], hasPin:false});
    }
    const workspaceId = sessionWorkspaceIds(workspaces);
    let currentListed = false;
    let totalVisibleSessions = 0;
    function append(item: SessionSummaryItem) {
      if (item.draftKind && item.sessionId !== activeSessionId) return;
      if (archivedFilter === "default" && item.archived) return;
      if (archivedFilter === "only" && !item.archived) return;
      const id = workspaceId(item);
      const key = id && groups.has(id) ? id : "";
      let group = groups.get(key);
      if (!group) {
        group = {rows:[], required:[], hasPin:false};
        groups.set(key, group);
      }
      if (item.draftKind) {
        group.activeBlank = item;
        currentListed = true;
        totalVisibleSessions++;
        if (lastSelected !== item.sessionId) rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
        return;
      }
      group.rows.push(item);
      totalVisibleSessions++;
      if (item.pinned && !item.archived) group.hasPin = true;
      if (item.sessionId === activeSessionId) {
        currentListed = true;
        if (lastSelected !== item.sessionId) rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
      }
    }
    for (const item of sessions) append(item);
    if (archivedFilter !== "only" && activeSessionId && !currentListed && !activeSummary?.archived) append({
      sessionId:activeSessionId,
      workspaceId:activeWorkspaceId ?? undefined, cwd:activeWorkspace?.path ?? "",
      title:activeSummary?.title ?? null, draftKind:activeSummary?.draftKind,
    });
    for (const group of groups.values()) {
      if (group.rows.length > 1 && (order || group.rows.some(r => r.lastActivityMs !== undefined))) {
        sortWorkspaceRows(group.rows, order);
      }
      for (let index = attentionLimit; index < group.rows.length; index++) {
        const item = group.rows[index]!;
        if (item.pinned || item.sessionId === activeSessionId || item.sessionId === revealedSession) {
          group.required.push(index);
        }
      }
    }
    if (archivedFilter === "only") {
      for (const [key, group] of groups) {
        if (group.rows.length === 0) groups.delete(key);
      }
    }
    lastSelected = activeSessionId;
    for (const [key, view] of sections) {
      if (groups.has(key)) continue;
      if (hasEffects()) view.release();
      view.section.remove();
      sections.delete(key);
    }
    groupWorkspaces(archivedFilter === "only" ? workspaces.filter(ws => groups.has(ws.id)) : workspaces,
      groupBy === "workspace-tree");
    const roots = workspaceSiblings.get("") ?? [];
    // Other sessions is a display group, never a workspace move anchor.
    const branches: [HTMLElement, string[]][] = [[root, groups.has("") ? [...roots, ""] : roots]];
    while (branches.length) {
      const [parent, siblings] = branches.pop()!;
      let cursor = parent.firstChild;
      if (cursor && cursor === orderNotice) cursor = cursor.nextSibling;
      for (const key of siblings) {
        let view = sections.get(key);
        if (!view) {
          view = createSection(key);
          sections.set(key, view);
        }
        const nested = key ? workspaceSiblings.get(key) : undefined;
        const branch = view.update(groups.get(key)!, !!nested);
        cursor = place(parent, view.section, cursor);
        if (branch && nested) branches.push([branch, nested]);
      }
    }
    syncWorkspaceMenu?.();
    revealPage = session => {
      if (!session) return root.querySelector<HTMLElement>(".rsi-session-item");
      revealedSession = session;
      const selector = `[data-session-id="${CSS.escape(session)}"]`;
      const visible = root.querySelector<HTMLElement>(selector);
      if (visible) return visible;
      for (const [key, group] of groups) {
        const index = group.rows.findIndex(item => item.sessionId === session);
        if (index < 0) continue;
        rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
        if (index >= attentionLimit) {
          const at = group.required.findIndex(existing => existing >= index);
          if (at < 0) group.required.push(index);
          else if (group.required[at] !== index) group.required.splice(at, 0, index);
        }
        sections.get(key)!.draw();
        return root.querySelector<HTMLElement>(selector);
      }
    };
    renderPaging(totalVisibleSessions, recentNext, recentError);
  }

  function setViewOptions(patch: Partial<WorkspaceViewOptions>) {
    if (patch.orderBy === "manual" && orderPage && !orderPage.read && orderPage.order === undefined) {
      clearOrder();
      if (viewOptions.orderBy === "manual" && watchers) render();
    }
    const next: WorkspaceViewOptions = { ...viewOptions, ...patch };
    if (
      next.groupBy === viewOptions.groupBy &&
      next.orderBy === viewOptions.orderBy &&
      next.archivedFilter === viewOptions.archivedFilter
    ) {
      return;
    }
    if (next.archivedFilter !== viewOptions.archivedFilter) clearArchives();
    if (next.orderBy !== "manual" || next.archivedFilter === "only") clearOrder();
    viewOptions = next;
    saveWorkspaceViewOptions(doc, viewOptions);
    if (watchers) render();
  }

  return {
    root,
    suspend,
    hide,
    labels,
    render,
    updateSelection,
    getViewOptions: (): Readonly<WorkspaceViewOptions> => viewOptions,
    setViewOptions,
    dispose() {
      clearOrder();
      clearArchives();
      hide();
      wsContextMenu?.dispose();
    },
  };
}
