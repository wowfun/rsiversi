import { t } from "../kernel/i18n.ts";
import { conversationTitle } from "../models/navigation.ts";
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
  workspace?: WorkspaceItem;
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

export function displayWorkspaceName(ws: Pick<WorkspaceItem, "name" | "path" | "location">): string {
  if (
    ws.location.kind !== "ssh" &&
    ws.name === "default-workspace" &&
    /[/\\]RSIversi[/\\]default-workspace$/i.test(ws.path)
  ) {
    return t("workspace.default");
  }
  return ws.name;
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
  let reveal = (_session: string): HTMLElement | undefined => undefined;
  let flatVirtual: VirtualListController<SessionSummaryItem, "flat"> | null = null;
  let flatContainer: HTMLDivElement | null = null;
  let autoPaging = false;

  const FLAT_ROW_PITCH_PX = 34;
  const FLAT_ROW_POOL_LIMIT = 96;
  interface FlatRowBinding {
    item: SessionSummaryItem;
    sessionId: string;
    isActive: boolean;
    hasDescription: boolean;
    titleText: string;
    titleNode: Text;
    tooltipText: string;
    archiveSessionId: string;
    archiveTitle: string;
    archiveAriaLabel: string;
    row: HTMLButtonElement;
    titleEl: HTMLSpanElement;
    badgeEl: HTMLSpanElement | null;
    archiveBtn: HTMLButtonElement | null;
  }
  const flatRowPool: HTMLElement[] = [];
  const flatRowBindings = new WeakMap<HTMLElement, FlatRowBinding>();
  let flatSnapshotActiveId: string | null = null;
  let flatSnapshotCanArchive = false;

  function clearFlatVirtual(): void {
    flatVirtual?.dispose();
    flatVirtual = null;
    flatContainer = null;
    flatRowPool.length = 0;
  }

  function triggerAutoPageIfNeeded(): void {
    if (autoPaging || groupBy !== "flat" || !root.isConnected) return;
    const snap = controller.store.getSnapshot();
    if (!snap.recentNext || snap.recentError) return;
    const remaining = root.scrollHeight - (root.scrollTop + root.clientHeight);
    if (remaining <= FLAT_ROW_PITCH_PX * 10) {
      autoPaging = true;
      void controller.refreshRecentSessions("next", 256).finally(() => {
        autoPaging = false;
        if (!root.isConnected || groupBy !== "flat") return;
        const nextSnap = controller.store.getSnapshot();
        if (!nextSnap.recentNext || nextSnap.recentError) return;
        const nextRemaining = root.scrollHeight - (root.scrollTop + root.clientHeight);
        if (nextRemaining <= FLAT_ROW_PITCH_PX * 10) {
          queueMicrotask(() => triggerAutoPageIfNeeded());
        }
      });
    }
  }

  root.addEventListener("scroll", () => {
    if (groupBy === "flat" || flatVirtual !== null) {
      triggerAutoPageIfNeeded();
    }
  }, { passive: true });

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
    flatSnapshotActiveId = activeSessionId;
    const row = activeSessionId ? root.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(activeSessionId)}"]`)
      : activeWorkspaceId && root.querySelector<HTMLElement>(`[data-action="workspace-draft"][data-workspace-id="${CSS.escape(activeWorkspaceId)}"]`);
    if (row) markCurrent(row);
  }

  function createFlatRowElement(initialItem: SessionSummaryItem): HTMLElement {
    const wrapper = doc.createElement("div");
    wrapper.className = "rsi-session-flat-row";
    const row = doc.createElement("button");
    row.type = "button";
    row.className = "rsi-session-item";
    row.setAttribute("role", "treeitem");
    row.setAttribute("aria-selected", "false");
    const titleEl = doc.createElement("span");
    titleEl.className = "rsi-session-title";
    const titleNode = doc.createTextNode("");
    titleEl.append(titleNode);
    row.append(titleEl);
    wrapper.append(row);
    const binding: FlatRowBinding = {
      item: initialItem,
      sessionId: "",
      isActive: false,
      hasDescription: false,
      titleText: "",
      titleNode,
      tooltipText: "",
      archiveSessionId: "",
      archiveTitle: "",
      archiveAriaLabel: "",
      row,
      titleEl,
      badgeEl: null,
      archiveBtn: null,
    };
    flatRowBindings.set(wrapper, binding);
    row.addEventListener("pointerenter", ev => {
      if (ev.buttons === 0) controller.prefetchSessionHistory(binding.item.sessionId);
    });
    row.addEventListener("focus", () => {
      controller.prefetchSessionHistory(binding.item.sessionId);
    });
    row.addEventListener("pointerdown", ev => {
      if (ev.button === 0 && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey && !ev.altKey) {
        controller.prefetchSessionHistory(binding.item.sessionId);
      }
    });
    row.onclick = () => { navigate(); void controller.selectSession(binding.item); };
    return wrapper;
  }

  function updateFlatRowElement(
    wrapper: HTMLElement,
    binding: FlatRowBinding,
    item: SessionSummaryItem,
    activeSessionId: string | null,
    canArchive: boolean,
  ): HTMLElement {
    binding.item = item;
    const row = binding.row;
    const idChanged = binding.sessionId !== item.sessionId;
    if (idChanged) {
      binding.sessionId = item.sessionId;
      row.dataset.sessionId = item.sessionId;
      row.dataset.rowKey = `session:${item.sessionId}`;
    }
    const nextTooltip = item.title ?? item.sessionId;
    if (binding.tooltipText !== nextTooltip) {
      binding.tooltipText = nextTooltip;
      row.title = nextTooltip;
    }
    const needsDescription = item.title === null;
    if (needsDescription) {
      if (!binding.hasDescription || idChanged) {
        binding.hasDescription = true;
        row.setAttribute("aria-description", item.sessionId);
      }
    } else if (binding.hasDescription) {
      binding.hasDescription = false;
      row.removeAttribute("aria-description");
    }

    const isActive = item.sessionId === activeSessionId;
    if (isActive !== binding.isActive) {
      binding.isActive = isActive;
      row.setAttribute("aria-selected", String(isActive));
      if (isActive) {
        markCurrent(row);
      } else {
        row.removeAttribute("aria-current");
        row.classList.remove("is-active");
      }
    } else if (isActive) {
      markCurrent(row);
    }

    const nextTitle = conversationTitle(item.title, item.draftKind);
    if (binding.titleText !== nextTitle) {
      binding.titleText = nextTitle;
      binding.titleNode.data = nextTitle;
    }

    if (item.attention) {
      if (!binding.badgeEl) {
        const badge = doc.createElement("span");
        badge.className = "rsi-badge-attention";
        row.append(badge);
        binding.badgeEl = badge;
      }
      const label = t("nav.attention");
      if (binding.badgeEl.textContent !== label) binding.badgeEl.textContent = label;
    } else if (binding.badgeEl) {
      binding.badgeEl.remove();
      binding.badgeEl = null;
    }

    const showArchive = canArchive && item.draftKind !== "local";
    if (showArchive) {
      if (!binding.archiveBtn) {
        const archiveBtn = button("archive-session", "");
        archiveBtn.className = "rsi-btn-ghost rsi-row-action";
        archiveBtn.append(icon(doc, "archive"));
        archiveBtn.onclick = () => archive(binding.item);
        wrapper.append(archiveBtn);
        binding.archiveBtn = archiveBtn;
        binding.archiveSessionId = "";
        binding.archiveTitle = "";
        binding.archiveAriaLabel = "";
      }
      const archiveTitle = t("archive.title");
      if (binding.archiveSessionId !== item.sessionId) {
        binding.archiveSessionId = item.sessionId;
        binding.archiveBtn.dataset.archiveSession = item.sessionId;
      }
      if (binding.archiveTitle !== archiveTitle) {
        binding.archiveTitle = archiveTitle;
        binding.archiveBtn.title = archiveTitle;
      }
      const nextAria = `${archiveTitle} · ${nextTitle}`;
      if (binding.archiveAriaLabel !== nextAria) {
        binding.archiveAriaLabel = nextAria;
        binding.archiveBtn.setAttribute("aria-label", nextAria);
      }
    } else if (binding.archiveBtn) {
      binding.archiveBtn.remove();
      binding.archiveBtn = null;
      binding.archiveSessionId = "";
      binding.archiveTitle = "";
      binding.archiveAriaLabel = "";
    }

    return wrapper;
  }

  function renderGroupingBar(showToggle: boolean): void {
    if (!showToggle) return;
    const bar = doc.createElement("div");
    bar.className = "rsi-session-view-bar";
    const toggle = button(
      "toggle-session-grouping",
      t(groupBy === "flat" ? "nav.groupByWorkspace" : "nav.groupFlat"),
    );
    toggle.className = "rsi-btn-ghost rsi-session-group-toggle";
    toggle.dataset.groupMode = groupBy;
    toggle.setAttribute("aria-label", t("nav.toggleGrouping"));
    toggle.onclick = () => {
      groupBy = groupBy === "workspace" ? "flat" : "workspace";
      savePersistedGroupBy(doc, groupBy);
      render();
    };
    bar.append(toggle);
    root.append(bar);
  }

  function render() {
    const {workspaces, sessions, activeWorkspaceId, activeWorkspace, activeSessionId, activeSummary,
      recentNext, recentError, canArchive} = controller.store.getSnapshot();
    root.setAttribute("aria-label", t("nav.workspaceList"));
    root.dataset.groupMode = groupBy;

    // Virtualized flat mode (`O(visible)` DOM nodes for 3,000+ sessions).
    if (groupBy === "flat") {
      flatSnapshotActiveId = activeSessionId;
      flatSnapshotCanArchive = canArchive;
      const merged = [...sessions];
      if (activeSessionId && !merged.some(s => s.sessionId === activeSessionId) && !activeSummary?.archived) {
        merged.unshift({
          sessionId: activeSessionId,
          workspaceId: activeWorkspaceId ?? undefined,
          cwd: activeWorkspace,
          title: activeSummary?.title ?? null,
          draftKind: activeSummary?.draftKind,
          attention: false,
        });
      }
      const sorted = sortSessionsForFlatList(merged, activeSessionId);
      lastSelected = activeSessionId;
      if (!flatContainer || !flatVirtual || !flatContainer.isConnected) {
        clearFlatVirtual();
        root.replaceChildren();
        renderGroupingBar(true);
        flatContainer = doc.createElement("div");
        flatContainer.className = "rsi-session-flat-tree";
        flatContainer.setAttribute("role", "tree");
        flatContainer.setAttribute("aria-label", t("nav.workspaceList"));
        root.append(flatContainer);
        flatVirtual = createVirtualList<SessionSummaryItem, "flat">({
          doc,
          host: flatContainer,
          scrollPort: root,
          threshold: 48,
          overscanPx: FLAT_ROW_PITCH_PX * 2,
          fixedHeights: true,
          estimateHeight: () => FLAT_ROW_PITCH_PX,
          getKey: item => item.sessionId,
          renderItem: (item, existingEl) => {
            const reusable = existingEl ?? flatRowPool.pop();
            if (reusable) {
              const binding = flatRowBindings.get(reusable);
              if (binding) {
                return updateFlatRowElement(
                  reusable,
                  binding,
                  item,
                  flatSnapshotActiveId,
                  flatSnapshotCanArchive,
                );
              }
            }
            const created = createFlatRowElement(item);
            const binding = flatRowBindings.get(created)!;
            return updateFlatRowElement(
              created,
              binding,
              item,
              flatSnapshotActiveId,
              flatSnapshotCanArchive,
            );
          },
          onUnmountItem: (_key, el) => {
            if (flatRowPool.length < FLAT_ROW_POOL_LIMIT && flatRowBindings.has(el)) {
              flatRowPool.push(el);
            }
          },
        });
      }
      flatVirtual.update(sorted, "flat");
      reveal = session => {
        const mounted = flatVirtual?.scrollToKey(session);
        return mounted?.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(session)}"]`)
          ?? root.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(session)}"]`)
          ?? undefined;
      };
      const existingMore = root.querySelector<HTMLElement>('[data-action="page-sessions"]');
      if (recentNext || recentError) {
        if (!existingMore) {
          const more = button("page-sessions", t(recentError ? "tasks.refresh" : "history.moreTitles"));
          more.className = "rsi-btn-ghost rsi-full";
          more.onclick = async () => {
            more.setAttribute("aria-busy", "true");
            await controller.refreshRecentSessions(recentError ? "first" : "next", 256);
            more.removeAttribute("aria-busy");
          };
          root.append(more);
        }
      } else {
        existingMore?.remove();
      }
      if (recentNext && !recentError) {
        triggerAutoPageIfNeeded();
      }
      return;
    }

    clearFlatVirtual();
    const groups = new Map<string, Group>();
    for (const workspace of workspaces) {
      groups.set(workspace.id, {workspace, rows:[], required:[], hasPin:false});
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
      workspaceId:activeWorkspaceId ?? undefined, cwd:activeWorkspace,
      title:activeSummary?.title ?? null, draftKind:activeSummary?.draftKind, attention:false,
    });
    lastSelected = activeSessionId;
    root.replaceChildren();
    renderGroupingBar(sessions.length >= 64);
    for (const [key, group] of groups) {
      const ws = group.workspace;
      const target = ws?.location.kind === "ssh" ? ws.location.target : undefined;
      const baseName = ws ? displayWorkspaceName(ws) : "";
      const name = ws ? (target ? baseName + " · " + target : baseName) : t("nav.otherSessions");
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
      heading.append(toggle);
      const select = ws ? button("select-workspace", name) : doc.createElement("span");
      select.className = "rsi-workspace-name";
      let folderGlyph: SVGSVGElement | undefined;
      if (ws) {
        const label = doc.createElement("span");
        label.className = "rsi-session-title";
        label.textContent = name;
        const expanded = (rowsShown.get(key) ?? (key === activeWorkspaceId || group.hasPin ? pageSize : 0)) > 0;
        folderGlyph = icon(doc, expanded ? "folder-open" : "folder");
        select.replaceChildren(folderGlyph, label);
        select.dataset.workspaceId = key;
        select.title = target ? target + ":" + ws.path : ws.path;
        select.setAttribute("aria-description", select.title);
        if (key === activeWorkspaceId) select.setAttribute("aria-current", "true");
        select.onclick = () => {
          rowsShown.set(key, Math.max(pageSize, rowsShown.get(key) ?? 0));
          navigate();
          controller.selectWorkspace(key);
        };
      } else select.textContent = name;
      heading.append(select);
      if (ws) {
        const rowActions = doc.createElement("span");
        rowActions.className = "rsi-ws-row-actions";
        const menuBtn = button("toggle-workspace-menu", "");
        menuBtn.className = "rsi-btn-ghost";
        menuBtn.dataset.workspaceId = key;
        menuBtn.title = t("nav.toggleWorkspace", { workspace: name });
        menuBtn.setAttribute("aria-label", menuBtn.title);
        menuBtn.append(icon(doc, "more"));
        menuBtn.onclick = () => toggle.click();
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
        rowActions.append(menuBtn, newWsSession);
        heading.append(rowActions);
      }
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
        let nextRow = list.children.item(shown + (ws ? 1 : 0));
        function addRow(control: HTMLButtonElement) {
          const li = doc.createElement("li");
          li.append(control);
          list.insertBefore(li, nextRow);
          return li;
        }
        if (opening) {
          list.className = "rsi-session-list";
          section.append(list);
        }
        if (opening && ws) {
          const draft = button("workspace-draft", t("nav.newSession"));
          draft.setAttribute("role", "treeitem");
          draft.dataset.workspaceId = key;
          draft.className = "rsi-workspace-draft";
          if (key === activeWorkspaceId && !activeSessionId) markCurrent(draft);
          draft.onclick = () => { navigate(); controller.selectWorkspace(key, "blank"); };
          addRow(draft);
        }
        function addSession(item: SessionSummaryItem) {
          if (nextRow?.firstElementChild?.getAttribute("data-session-id") === item.sessionId) {
            nextRow = nextRow.nextElementSibling;
            return;
          }
          const row = doc.createElement("button");
          row.type = "button";
          row.className = "rsi-session-item";
          row.dataset.sessionId = item.sessionId;
          row.dataset.rowKey = `session:${item.sessionId}`;
          row.title = item.title ?? item.sessionId;
          if (item.title === null) row.setAttribute("aria-description", item.sessionId);
          if (item.sessionId === activeSessionId) markCurrent(row);
          const title = doc.createElement("span");
          title.className = "rsi-session-title";
          title.textContent = conversationTitle(item.title, item.draftKind);
          row.append(title);
          if (item.attention) {
            const badge = doc.createElement("span");
            badge.className = "rsi-badge-attention";
            badge.textContent = t("nav.attention");
            row.append(badge);
          }
          row.addEventListener("pointerenter", ev => {
            if (ev.buttons === 0) controller.prefetchSessionHistory(item.sessionId);
          });
          row.addEventListener("focus", () => {
            controller.prefetchSessionHistory(item.sessionId);
          });
          row.addEventListener("pointerdown", ev => {
            if (ev.button === 0 && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey && !ev.altKey) {
              controller.prefetchSessionHistory(item.sessionId);
            }
          });
          row.onclick = () => { navigate(); void controller.selectSession(item); };
          const li = addRow(row);
          if (item.pinned !== undefined && !item.archived) {
            const pin = button("pin-session", "");
            pin.dataset.pinSession = item.sessionId;
            pin.className = "rsi-btn-ghost rsi-row-action";
            pin.classList.toggle("is-pinned", item.pinned);
            pin.title = t(item.pinned ? "nav.unpin" : "nav.pin");
            pin.setAttribute("aria-label", `${pin.title} · ${title.textContent}`);
            pin.append(icon(doc, "pin"));
            pin.onclick = async () => {
              if (pin.hasAttribute("aria-busy")) return;
              pin.setAttribute("aria-busy", "true");
              try { await controller.setSessionPin(item.sessionId, !item.pinned); }
              catch (error) { controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)})); }
              finally { pin.removeAttribute("aria-busy"); }
            };
            li.append(pin);
          }
          if (canArchive && item.draftKind !== "local") {
            const action = button("archive-session", "");
            action.dataset.archiveSession = item.sessionId;
            action.className = "rsi-btn-ghost rsi-row-action";
            action.title = t("archive.title");
            action.setAttribute("aria-label", `${action.title} · ${title.textContent}`);
            action.append(icon(doc, "archive"));
            action.onclick = () => archive(item);
            li.append(action);
          }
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
            more = button("more-in-workspace", t("history.moreTitles"));
            more.dataset.workspaceId = key;
            more.className = "rsi-workspace-more";
            more.setAttribute("aria-label", t("nav.moreInWorkspace", {workspace:name}));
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
    reveal = session => {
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
        return root.querySelector<HTMLElement>(selector) ?? undefined;
      }
    };
    if (recentError) {
      const error = doc.createElement("p");
      error.setAttribute("role", "status");
      error.textContent = recentError;
      root.append(error);
    }
    if (recentNext || recentError) {
      const more = button("page-sessions", t(recentError ? "tasks.refresh" : "history.moreTitles"));
      more.className = "rsi-btn-ghost rsi-full";
      more.onclick = async () => {
        more.setAttribute("aria-busy", "true");
        await controller.refreshRecentSessions(recentError ? "first" : "next");
        more.removeAttribute("aria-busy");
        const view = controller.store.getSnapshot();
        if (view.recentError || !root.isConnected) return;
        const opener = root.querySelector<HTMLElement>('[data-action="page-sessions"]');
        if (doc.activeElement !== opener && doc.activeElement !== doc.body) return;
        const next = view.sessions[recentError ? 0 : sessions.length];
        (next && reveal(next.sessionId) || opener || root.parentElement?.querySelector<HTMLElement>('[data-action="search-history"]'))?.focus();
      };
      root.append(more);
    }
  }
  return {
    root,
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
