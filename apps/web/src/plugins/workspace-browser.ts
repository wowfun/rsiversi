import { t } from "../kernel/i18n.ts";
import { conversationTitle } from "../models/navigation.ts";
import { sameWorkspace, type ConversationLabel, type SessionSummaryItem, type WorkbenchController, type WorkspaceItem } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";

interface Group {
  workspace?: WorkspaceItem;
  rows: SessionSummaryItem[];
  required: number[];
  hasPin: boolean;
  draw?: () => void;
}

const pageSize = 5;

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
  let lastSelected: string | null = null;
  let revealedSession: string | undefined;
  let reveal = (_session: string): HTMLElement | undefined => undefined;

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

  function render() {
    const {workspaces, sessions, activeWorkspaceId, activeWorkspace, activeSessionId, activeSummary,
      recentNext, recentError, canArchive} = controller.store.getSnapshot();
    root.setAttribute("aria-label", t("nav.workspaceList"));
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
  return {root, render, updateSelection};
}
