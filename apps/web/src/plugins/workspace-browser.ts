import { t } from "../kernel/i18n.ts";
import { conversationTitle, workspaceLabels, type WorkspaceLabel } from "../models/navigation.ts";
import {
  sameWorkspace,
  sortSessionsForFlatList,
  type ConversationLabel,
  type SessionSummaryItem,
  type WorkbenchController,
  type WorkspaceItem,
} from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { createVirtualList, type VirtualListController } from "../primitives/virtual-list.ts";

interface Group {
  workspace?: WorkspaceLabel;
  rows: SessionSummaryItem[];
  required: number[];
  hasPin: boolean;
  draw?: () => void;
}

const pageSize = 5;
const GROUP_BY_STORAGE_KEY = "rsi.navigation.groupBy";

function loadPersistedGroupBy(doc: Document): "workspace" | "flat" {
  try {
    const storage = doc.defaultView?.localStorage ?? globalThis.localStorage;
    return storage?.getItem(GROUP_BY_STORAGE_KEY) === "flat" ? "flat" : "workspace";
  } catch {
    return "workspace";
  }
}

function savePersistedGroupBy(doc: Document, mode: "workspace" | "flat"): void {
  try {
    const storage = doc.defaultView?.localStorage ?? globalThis.localStorage;
    if (!storage) return;
    if (mode === "flat") {
      storage.setItem(GROUP_BY_STORAGE_KEY, "flat");
    } else {
      storage.removeItem(GROUP_BY_STORAGE_KEY);
    }
  } catch {
    // Ignore storage access errors in restricted frames.
  }
}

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
  archive: (target: ConversationLabel) => void, conversationVisible: () => boolean) {
  const root = doc.createElement("nav");
  root.className = "rsi-session-scroll";
  // An absent group follows the current workspace and pins. Zero folds the group.
  const rowsShown = new Map<string, number>();
  let groupBy: "workspace" | "flat" = loadPersistedGroupBy(doc);
  let lastSelected: string | null = null;
  let revealedSession: string | undefined;
  let revealPage: (offset: number) => HTMLElement | null | undefined;
  let flatVirtual: VirtualListController<SessionSummaryItem, "flat"> | null = null;
  let flatContainer: HTMLDivElement | null = null;
  let catalog: WorkspaceItem[] | undefined;
  let defaultName: string;
  let names: Map<string, WorkspaceLabel>;

  function labels(workspaces: WorkspaceItem[]) {
    const localized = t("workspace.default");
    if (catalog !== workspaces || defaultName !== localized) {
      catalog = workspaces;
      defaultName = localized;
      names = workspaceLabels(workspaces, localized);
    }
    return names;
  }

  const coarsePointer = doc.defaultView?.matchMedia?.("(pointer: coarse)");
  let flatRowPitch: number;
  const FLAT_ROW_POOL_LIMIT = 96;
  interface SessionRow {
    item: SessionSummaryItem;
    row: HTMLButtonElement;
    title: Text;
    active: boolean;
    badge?: HTMLSpanElement;
    pin?: HTMLButtonElement;
    archive?: HTMLButtonElement;
  }
  const flatRowPool: HTMLElement[] = [];
  const flatRows = new WeakMap<HTMLElement, SessionRow>();

  function clearFlatVirtual(): void {
    if (!flatVirtual) return;
    coarsePointer?.removeEventListener("change", render);
    flatVirtual.dispose();
    flatVirtual = null;
    flatContainer = null;
    flatRowPool.length = 0;
  }

  function fillFlatList(): void {
    if (groupBy !== "flat" || !root.isConnected) return;
    const {recentNext, recentError} = controller.store.getSnapshot();
    if (recentNext && !recentError && root.scrollHeight - root.scrollTop - root.clientHeight <= flatRowPitch * 10) {
      void controller.refreshRecentSessions("next", 256);
    }
  }

  root.addEventListener("scroll", fillFlatList, {passive:true});

  let pageAction: HTMLButtonElement | undefined;
  let pageError: HTMLParagraphElement | undefined;

  function renderPaging(hasNext: boolean, error: string | null) {
    if (!error) pageError?.remove();
    if (!hasNext && !error) {
      pageAction?.remove();
      return;
    }
    if (!pageAction) {
      const more = button("page-sessions", "");
      more.className = "rsi-btn-ghost rsi-full";
      more.onclick = async () => {
        if (more.getAttribute("aria-busy") === "true") return;
        const {recentError, sessions} = controller.store.getSnapshot();
        more.setAttribute("aria-busy", "true");
        await controller.refreshRecentSessions(recentError ? "first" : "next", groupBy === "flat" ? 256 : undefined);
        more.removeAttribute("aria-busy");
        const view = controller.store.getSnapshot();
        if (view.recentError || !root.isConnected || (doc.activeElement !== more && doc.activeElement !== doc.body)) return;
        const target = revealPage(recentError ? 0 : sessions.length)
          ?? (more.isConnected ? more : root.parentElement?.querySelector<HTMLElement>('[data-action="search-history"]'));
        target?.focus();
      };
      pageAction = more;
    }
    const label = t(error ? "tasks.refresh" : "nav.loadOlder");
    if (pageAction.textContent !== label) pageAction.textContent = label;
    if (!pageAction.parentNode) root.append(pageAction);
    if (error) {
      if (!pageError) {
        pageError = doc.createElement("p");
        pageError.setAttribute("role", "status");
      }
      if (!pageError.parentNode) root.insertBefore(pageError, pageAction);
      if (pageError.textContent !== error) pageError.textContent = error;
    }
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

  function createSessionRow(wrapper: HTMLElement, item: SessionSummaryItem): SessionRow {
    const row = doc.createElement("button");
    row.type = "button";
    row.className = "rsi-session-item";
    const label = doc.createElement("span");
    label.className = "rsi-session-title";
    const title = doc.createTextNode("");
    label.append(title);
    row.append(label);
    wrapper.append(row);
    const binding = {item, row, title, active:false};
    if (groupBy === "flat") {
      wrapper.className = "rsi-session-flat-row";
      row.setAttribute("role", "treeitem");
      flatRows.set(wrapper, binding);
    }
    const prefetch = () => controller.prefetchSessionHistory(binding.item.sessionId);
    row.addEventListener("pointerenter", ev => {
      if (ev.buttons === 0) prefetch();
    });
    row.addEventListener("focus", prefetch);
    row.addEventListener("pointerdown", ev => {
      if (ev.button === 0 && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey && !ev.altKey) prefetch();
    });
    row.onclick = () => { navigate(); void controller.selectSession(binding.item); };
    return binding;
  }

  function pinButton(binding: SessionRow) {
    const pin = button("pin-session", "");
    pin.className = "rsi-btn-ghost rsi-row-action";
    pin.append(icon(doc, "pin"));
    pin.onclick = async () => {
      if (pin.getAttribute("aria-busy") === "true") return;
      const {sessionId, pinned} = binding.item;
      pin.setAttribute("aria-busy", "true");
      try { await controller.setSessionPin(sessionId, !pinned); }
      catch (error) { controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)})); }
      finally { pin.removeAttribute("aria-busy"); }
    };
    return pin;
  }

  function labelAction(control: HTMLButtonElement, label: string, title: string, titleChanged: boolean) {
    if (!titleChanged && control.title === label) return;
    control.title = label;
    control.setAttribute("aria-label", `${label} · ${title}`);
  }

  function renderSessionRow(item: SessionSummaryItem, reused?: HTMLElement) {
    const flat = groupBy === "flat";
    const wrapper = reused ?? doc.createElement(flat ? "div" : "li");
    const binding = reused ? flatRows.get(reused)! : createSessionRow(wrapper, item);
    const previous = reused && binding.item;
    binding.item = item;
    const {row, title} = binding;
    const changed = previous?.sessionId !== item.sessionId;
    if (changed) {
      row.dataset.sessionId = item.sessionId;
      row.dataset.rowKey = `session:${item.sessionId}`;
    }
    if (changed || previous.title !== item.title) {
      row.title = item.title ?? item.sessionId;
      if (item.title === null) row.setAttribute("aria-description", item.sessionId);
      else if (previous?.title === null) row.removeAttribute("aria-description");
    }
    const {activeSessionId, canArchive} = controller.store.getSnapshot();
    const active = item.sessionId === activeSessionId;
    if (flat && (!reused || active !== binding.active)) row.setAttribute("aria-selected", String(active));
    if (active) markCurrent(row);
    else if (binding.active) {
      row.removeAttribute("aria-current");
      row.classList.remove("is-active");
    }
    binding.active = active;

    const text = conversationTitle(item.title, item.draftKind);
    const titleChanged = title.data !== text;
    if (titleChanged) title.data = text;
    if (item.attention) {
      if (!binding.badge) {
        binding.badge = doc.createElement("span");
        binding.badge.className = "rsi-badge-attention";
        row.append(binding.badge);
      }
      const label = t("nav.attention");
      if (binding.badge.textContent !== label) binding.badge.textContent = label;
    } else if (binding.badge) {
      binding.badge.remove();
      binding.badge = undefined;
    }

    const showPin = item.pinned !== undefined && !item.archived;
    // Let an outstanding change finish on its original button, even when the row is reused.
    if (binding.pin && (!showPin || (changed && binding.pin.getAttribute("aria-busy") === "true"))) {
      binding.pin.remove();
      binding.pin = undefined;
    }
    if (showPin) {
      const created = !binding.pin;
      if (!binding.pin) {
        binding.pin = pinButton(binding);
        wrapper.insertBefore(binding.pin, binding.archive ?? null);
      }
      const pin = binding.pin;
      if (created || changed) pin.dataset.pinSession = item.sessionId;
      if (created || previous?.pinned !== item.pinned) pin.classList.toggle("is-pinned", item.pinned);
      labelAction(pin, t(item.pinned ? "nav.unpin" : "nav.pin"), text, titleChanged);
    }
    if (canArchive && item.draftKind !== "local") {
      const created = !binding.archive;
      if (!binding.archive) {
        const action = button("archive-session", "");
        action.className = "rsi-btn-ghost rsi-row-action";
        action.append(icon(doc, "archive"));
        action.onclick = () => archive(binding.item);
        wrapper.append(action);
        binding.archive = action;
      }
      if (created || changed) binding.archive.dataset.archiveSession = item.sessionId;
      labelAction(binding.archive, t("archive.title"), text, titleChanged);
    } else if (binding.archive) {
      binding.archive.remove();
      binding.archive = undefined;
    }
    return wrapper;
  }

  function render() {
    const {workspaces, sessions, activeWorkspaceId, activeWorkspace, activeSessionId, activeSummary,
      recentNext, recentError} = controller.store.getSnapshot();
    root.setAttribute("aria-label", t(groupBy === "flat" ? "nav.sessionList" : "nav.workspaceList"));
    root.dataset.groupMode = groupBy;

    // Virtualized flat mode (`O(visible)` DOM nodes for 3,000+ sessions).
    if (groupBy === "flat") {
      flatRowPitch = coarsePointer?.matches ? 44 : 34;
      let rows = sessions;
      if (activeSessionId && !activeSummary?.archived && !sessions.some(s => s.sessionId === activeSessionId)) {
        rows = [{
          sessionId: activeSessionId,
          workspaceId: activeWorkspaceId ?? undefined,
          cwd: activeWorkspace?.path ?? "",
          title: activeSummary?.title ?? null,
          draftKind: activeSummary?.draftKind,
          attention: false,
        }, ...sessions];
      }
      const sorted = sortSessionsForFlatList(rows, activeSessionId);
      lastSelected = activeSessionId;
      if (!flatContainer || !flatVirtual || !flatContainer.isConnected) {
        clearFlatVirtual();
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
          overscanPx: flatRowPitch * 2,
          fixedHeights: true,
          estimateHeight: () => flatRowPitch,
          getKey: item => item.sessionId,
          getFocusTarget: el => flatRows.get(el)!.row,
          renderItem: (item, existing) => renderSessionRow(item, existing ?? flatRowPool.pop()),
          onUnmountItem: (_key, el) => {
            if (flatRowPool.length < FLAT_ROW_POOL_LIMIT) flatRowPool.push(el);
          },
        });
      }
      flatVirtual.update(sorted, "flat");
      revealPage = offset => {
        const item = offset === 0 ? sorted[0] : sessions[offset];
        return item && flatVirtual?.scrollToKey(item.sessionId)?.querySelector<HTMLElement>(".rsi-session-item");
      };
      renderPaging(!!recentNext, recentError);
      // A store update can render synchronously before the current directory read releases its slot.
      if (recentNext && !recentError) queueMicrotask(fillFlatList);
      return;
    }

    clearFlatVirtual();
    const groups = new Map<string, Group>();
    for (const [id, workspace] of labels(workspaces)) {
      groups.set(id, {workspace, rows:[], required:[], hasPin:false});
    }
    let paths: Map<string, WorkspaceItem[]> | undefined;
    let currentListed = false;
    function append(item: SessionSummaryItem) {
      let id = item.workspaceId;
      if (!id && item.workspaceCoordinates) {
        if (!paths) {
          paths = new Map();
          for (const ws of workspaces) {
            const samePath = paths.get(ws.path);
            if (samePath) samePath.push(ws);
            else paths.set(ws.path, [ws]);
          }
        }
        id = paths.get(item.workspaceCoordinates.path)?.find(ws => sameWorkspace(ws, item.workspaceCoordinates))?.id;
      }
      const key = id && groups.has(id) ? id : "";
      let group = groups.get(key);
      if (!group) {
        group = {rows:[], required:[], hasPin:false};
        groups.set(key, group);
      }
      const index = group.rows.length;
      group.rows.push(item);
      if (item.pinned) group.hasPin = true;
      if (item.sessionId === activeSessionId) {
        currentListed = true;
        if (lastSelected !== item.sessionId) rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
      }
      if (index >= pageSize && (item.sessionId === activeSessionId || item.sessionId === revealedSession ||
          item.pinned || (item.attention && index < 50))) group.required.push(index);
    }
    for (const item of sessions) append(item);
    if (activeSessionId && !currentListed && !activeSummary?.archived) append({
      sessionId:activeSessionId,
      workspaceId:activeWorkspaceId ?? undefined, cwd:activeWorkspace?.path ?? "",
      title:activeSummary?.title ?? null, draftKind:activeSummary?.draftKind, attention:false,
    });
    lastSelected = activeSessionId;
    root.replaceChildren();
    for (const [key, group] of groups) {
      const ws = group.workspace;
      const name = ws?.name ?? t("nav.otherSessions");
      const section = doc.createElement("div");
      section.setAttribute("role", "group");
      section.className = "rsi-workspace-group";
      section.setAttribute("aria-label", name);
      const heading = doc.createElement("div");
      heading.className = "rsi-workspace-row";
      const toggle = button("toggle-workspace", "");
      toggle.dataset.workspaceId = key;
      toggle.className = "rsi-disclosure";
      toggle.setAttribute("aria-label", t("nav.toggleWorkspace", {workspace:name}));
      const select = ws ? button("select-workspace", name) : doc.createElement("span");
      select.className = "rsi-workspace-name";
      heading.append(toggle, select);
      let folderGlyph: SVGSVGElement | undefined;
      let draftRow: HTMLButtonElement | undefined;
      if (ws) {
        const label = doc.createElement("span");
        label.className = "rsi-session-title";
        label.textContent = name;
        const expanded = (rowsShown.get(key) ?? (key === activeWorkspaceId || group.hasPin ? pageSize : 0)) > 0;
        folderGlyph = icon(doc, expanded ? "folder-open" : "folder");
        select.replaceChildren(folderGlyph, label);
        select.dataset.workspaceId = key;
        select.title = ws.path;
        select.setAttribute("aria-description", select.title);
        if (key === activeWorkspaceId) select.setAttribute("aria-current", "true");
        select.onclick = () => openWorkspace("recent");
        const rowActions = doc.createElement("span");
        rowActions.className = "rsi-ws-row-actions";
        const draft = button("workspace-draft", "");
        draft.dataset.workspaceId = key;
        draft.onclick = () => openWorkspace("blank");
        function openWorkspace(conversation: "blank" | "recent") {
          rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
          navigate();
          controller.selectWorkspace(key, conversation);
        }
        const currentDraft = key === activeWorkspaceId && !activeSessionId;
        if (currentDraft || controller.hasRetainedWorkspaceDraft(key)) {
          draft.className = "rsi-workspace-draft";
          draft.textContent = t("nav.windowDraft");
          if (currentDraft) markCurrent(draft);
          draftRow = draft;
        } else {
          draft.className = "rsi-btn-ghost";
          draft.title = `${t("nav.windowDraft")} · ${name}`;
          draft.setAttribute("aria-label", draft.title);
          draft.append(icon(doc, "edit-sm"));
          rowActions.append(draft);
        }
        const newWsSession = button("new-workspace-session", "");
        newWsSession.className = "rsi-btn-ghost";
        newWsSession.dataset.workspaceId = key;
        newWsSession.title = `${t("nav.newSession")} · ${name}`;
        newWsSession.setAttribute("aria-label", newWsSession.title);
        newWsSession.append(icon(doc, "add"));
        newWsSession.onclick = () => {
          navigate();
          void controller.startNewSession(key);
        };
        rowActions.append(newWsSession);
        heading.append(rowActions);
      } else select.textContent = name;
      section.append(heading);
      root.append(section);
      let children: HTMLUListElement | undefined;
      let shown = 0;
      function draw() {
        const limit = rowsShown.get(key) ?? (key === activeWorkspaceId || !ws || group.hasPin ? pageSize : 0);
        toggle.setAttribute("aria-expanded", String(limit > 0));
        if (folderGlyph) {
          const desired = limit > 0 ? "folder-open" : "folder";
          if (folderGlyph.getAttribute("data-icon") !== desired) {
            const nextGlyph = icon(doc, desired);
            folderGlyph.replaceWith(nextGlyph);
            folderGlyph = nextGlyph;
          }
        }
        if (!limit) {
          children?.remove();
          children = undefined;
          shown = 0;
          return;
        }
        const opening = !children;
        const list = children ??= doc.createElement("ul");
        let nextRow = list.children.item(shown + (draftRow ? 1 : 0));
        function addRow(control: HTMLButtonElement) {
          const li = doc.createElement("li");
          li.append(control);
          list.insertBefore(li, nextRow);
          return li;
        }
        if (opening) {
          list.className = "rsi-session-list";
          section.append(list);
          if (draftRow) addRow(draftRow);
        }
        function addSession(item: SessionSummaryItem) {
          if (nextRow?.firstElementChild?.getAttribute("data-session-id") === item.sessionId) {
            nextRow = nextRow.nextElementSibling;
            return;
          }
          list.insertBefore(renderSessionRow(item), nextRow);
        }
        const count = Math.min(group.rows.length, limit);
        for (; shown < count; ++shown) addSession(group.rows[shown]!);
        let firstHidden = count;
        for (const index of group.required) {
          if (index < count) continue;
          addSession(group.rows[index]!);
          if (index === firstHidden) firstHidden++;
        }
        if (firstHidden < group.rows.length) {
          let more = nextRow?.firstElementChild as HTMLButtonElement | null;
          if (!more) {
            more = button("more-in-workspace", t("nav.moreInWorkspace", {workspace:name}));
            more.dataset.workspaceId = key;
            more.className = "rsi-workspace-more";
            more.title = more.textContent ?? "";
            addRow(more);
          }
          more.onclick = () => {
            rowsShown.set(key, firstHidden + pageSize);
            draw();
            section.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(group.rows[firstHidden]!.sessionId)}"]`)?.focus();
          };
        } else nextRow?.remove();
      }
      toggle.onclick = () => {
        const open = toggle.getAttribute("aria-expanded") !== "true";
        rowsShown.set(key, open ? pageSize : 0);
        draw();
      };
      group.draw = draw;
      draw();
    }
    revealPage = offset => {
      if (!offset) return root.querySelector<HTMLElement>(".rsi-session-item");
      const session = sessions[offset]?.sessionId;
      if (!session) return;
      revealedSession = session;
      const selector = `[data-session-id="${CSS.escape(session)}"]`;
      const visible = root.querySelector<HTMLElement>(selector);
      if (visible) return visible;
      for (const [key, group] of groups) {
        const index = group.rows.findIndex(item => item.sessionId === session);
        if (index < 0) continue;
        rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
        if (index >= pageSize) {
          const at = group.required.findIndex(existing => existing >= index);
          if (at < 0) group.required.push(index);
          else if (group.required[at] !== index) group.required.splice(at, 0, index);
        }
        group.draw?.();
        return root.querySelector<HTMLElement>(selector);
      }
    };
    renderPaging(!!recentNext, recentError);
  }
  return {
    root,
    labels,
    render,
    updateSelection,
    getGroupBy: () => groupBy,
    setGroupBy(next: "workspace" | "flat") {
      if (groupBy === next) return;
      groupBy = next;
      savePersistedGroupBy(doc, groupBy);
      render();
    },
    dispose() {
      clearFlatVirtual();
    },
  };
}
