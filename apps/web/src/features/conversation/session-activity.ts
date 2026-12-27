import { localeStore, t } from "../../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { activityStatusIcon, ACTIVE_ROW_LIMIT, PANEL_ROW_LIMIT } from "./panel-activity.ts";
import { formatTimestampClock } from "../../plugins/message-clock.ts";

import type { Subagent, SubagentCatalog } from "../../models/session-observations.ts";

type ActivitySlot = `conversation.session.panel.activity.item.${"status" | "actions" | "details" | "content"}`;
export type ActivitySlots = Readonly<Partial<Record<ActivitySlot, SlotAuthorityHandle>>>;

interface ActivityLevel {
  update(): void;
  dispose(): void;
}

function* activeFirst(agents: Subagent[], branches: Map<string, Subagent[]>, expanded: boolean) {
  for (const agent of agents) if (agent.status !== "idle") yield agent;
  for (const agent of agents) if (agent.status === "idle" && branches.has(agent.sessionId)) yield agent;
  if (expanded) {
    for (const agent of agents) if (agent.status === "idle" && !branches.has(agent.sessionId)) yield agent;
  }
}

function renderStatusGlyph(doc: Document, status: Subagent["status"]): HTMLElement {
  const wrap = doc.createElement("span");
  wrap.className = "rsi-subagent-status-glyph";
  wrap.dataset.status = status;
  wrap.append(activityStatusIcon(doc, status === "idle" ? "inactive" : status));
  const sr = doc.createElement("span");
  sr.className = "rsi-sr-only";
  sr.textContent = t("sessionPanel." + status);
  wrap.append(sr);
  return wrap;
}

function subagentRow(doc: Document, registry: SlotRegistry, slots: ActivitySlots, item: Subagent, select: (item: Subagent) => void,
  mountLevel: (host: HTMLElement, parent: string) => ActivityLevel,
  dismissOverlay: () => void, inspect?: (agent: Subagent) => void) {
  const element = doc.createElement("li");
  element.className = "rsi-subagent-row";
  const open = doc.createElement("button");
  open.type = "button";
  open.className = "rsi-btn-ghost rsi-subagent-open";
  const status = doc.createElement("span");
  status.className = "rsi-subagent-status";
  const disclosure = doc.createElement("details");
  disclosure.className = "rsi-subagent-details";
  const summary = doc.createElement("summary");
  disclosure.append(summary);
  const actions = doc.createElement("span");
  actions.className = "rsi-subagent-actions";
  const beside = inspect && doc.createElement("button");
  if (beside) {
    beside.type = "button";
    beside.className = "rsi-btn-ghost rsi-open-subagent";
    beside.append(icon(doc, "chevron-right"));
    beside.onclick = () => {
      if (beside.parentNode !== actions) return;
      inspect(item);
      dismissOverlay();
    };
  }
  element.append(open, status, actions, disclosure);
  const props = { itemId: item.sessionId };
  const fallback = renderStatusGlyph(doc, item.status);
  const statusSlot = slots["conversation.session.panel.activity.item.status"]?.mountOutlet(status, {
    entryKey: "subagents", props: { ...props, status: item.status }, fallback,
  });
  if (!statusSlot) status.append(fallback);
  function actionProps(status: Subagent["status"]) {
    return (isActionValid: () => boolean) => ({
      ...props, status,
      dismissOverlay: () => { if (isActionValid()) dismissOverlay(); },
    });
  }
  const actionsSlot = slots["conversation.session.panel.activity.item.actions"]?.mountOutlet(actions, {
    entryKey: "subagents", props: actionProps(item.status), fallback: beside,
  });
  if (!actionsSlot && beside) actions.append(beside);
  let previousStatus = item.status;
  let releaseDetails: (() => void) | undefined;
  let childCount = 0;
  let branch: { host: HTMLUListElement; level: ActivityLevel } | undefined;
  const releaseBranch = () => {
    branch?.level.dispose();
    branch?.host.remove();
    branch = undefined;
  };
  const syncBranch = () => {
    if (!childCount || !disclosure.open) {
      releaseBranch();
      return;
    }
    if (!branch) {
      const host = doc.createElement("ul");
      disclosure.append(host);
      branch = { host, level: mountLevel(host, item.sessionId) };
    }
    branch.level.update();
  };
  const toggle = () => {
    releaseDetails?.();
    releaseDetails = undefined;
    if (!disclosure.open) return releaseBranch();
    const identity = doc.createElement("div");
    disclosure.append(identity);
    const release = registry.mountFactory("conversation.session.panel.details", identity, {title:item.sessionId}, {
      focusOnRemoval:() => summary.focus(),
    });
    const expanded: SlotOutletController[] = [];
    for (const kind of ["details", "content"] as const) {
      const handle = slots[`conversation.session.panel.activity.item.${kind}`];
      if (handle) {
        const host = doc.createElement("div");
        disclosure.append(host);
        expanded.push(handle.mountOutlet(host, { entryKey: "subagents", props }));
      }
    }
    syncBranch();
    releaseDetails = () => {
      release();
      identity.remove();
      for (const outlet of expanded) {
        outlet.dispose();
        outlet.element.remove();
      }
    };
  };
  const activate = () => {
    select(item);
    dismissOverlay();
  };
  open.addEventListener("click", activate);
  disclosure.addEventListener("toggle", toggle);
  return {
    element,
    update(next: Subagent, children: number) {
      item = next;
      childCount = children;
      open.textContent = next.taskName || next.sessionId;
      if (beside) {
        beside.title = t("childChat.openBeside");
        beside.setAttribute("aria-label", t("sessionPanel.inspectSubagent", { name: open.textContent }));
      }
      open.title = t("sessionPanel.openSubagent", { name: open.textContent });
      disclosure.dataset.hasChildren = String(children > 0);
      summary.textContent = children ? t("sessionPanel.branch", {count: children}) : t("sessionPanel.itemDetails");
      const label = t("sessionPanel.subagentDetails", { name: open.textContent });
      summary.setAttribute("aria-label", children ? label + " · " + summary.textContent : label);
      fallback.replaceChildren(...renderStatusGlyph(doc, next.status).childNodes);
      fallback.dataset.status = next.status;
      if (previousStatus !== next.status) {
        previousStatus = next.status;
        statusSlot?.update({ props: { ...props, status: next.status } });
        actionsSlot?.update({ props: actionProps(next.status) });
      }
      syncBranch();
    },
    dispose() {
      releaseBranch();
      if (beside) beside.onclick = null;
      open.removeEventListener("click", activate);
      disclosure.removeEventListener("toggle", toggle);
      releaseDetails?.();
      statusSlot?.dispose();
      actionsSlot?.dispose();
      element.remove();
    },
  };
}

export function createSessionActivity(doc: Document, registry: SlotRegistry, slots: ActivitySlots, select: (item: Subagent) => void,
  dismissOverlay: () => void, inspect?: (agent: Subagent) => void) {
  const element = doc.createElement("section");
  element.className = "rsi-session-panel-section";
  element.dataset.panelSection = "activity";
  const title = doc.createElement("h3");
  const turns = doc.createElement("p");
  turns.className = "rsi-session-panel-note";
  const subagents = doc.createElement("h4");
  const list = doc.createElement("ul");
  list.className = "rsi-panel-subagents";
  element.append(title, turns, subagents, list);
  let session: string | null = null;
  let catalog: SubagentCatalog | undefined;
  let root: ActivityLevel | undefined;
  let previousLocale = localeStore.getSnapshot();
  let folded = false;
  function mountLevel(host: HTMLElement, parent: string): ActivityLevel {
    let rows = new Map<string, ReturnType<typeof subagentRow>>();
    let fold: HTMLButtonElement | undefined;
    let releaseLabel: (() => void) | undefined;
    let expanded = false;
    function releaseFold() {
      if (!fold) return;
      releaseLabel?.();
      releaseLabel = undefined;
      fold.onclick = null;
      fold.remove();
      fold = undefined;
      expanded = false;
    }
    function update(refresh = true) {
      const focused = doc.activeElement;
      const hadFocus = focused && (focused === fold || host.contains(focused));
      const branches = catalog?.byParent;
      const agents = branches?.get(parent) ?? [];
      if (parent === session ? folded : agents.length > PANEL_ROW_LIMIT) {
        if (!fold) {
          fold = doc.createElement("button");
          fold.type = "button";
          fold.className = "rsi-btn-ghost rsi-activity-fold";
          fold.onclick = () => { expanded = !expanded; update(false); };
          host.parentNode!.insertBefore(fold, host);
        }
        const label = expanded ? t("sessionPanel.showFewer") : t("sessionPanel.showAll", {count:agents.length});
        if (fold.getAttribute("aria-label") !== label) {
          releaseLabel?.();
          fold.setAttribute("aria-label", label);
          fold.setAttribute("aria-expanded", String(expanded));
          releaseLabel = registry.mountFactory("conversation.session.panel.fold", fold, {label, expanded});
        }
      } else releaseFold();

      const previous = rows;
      rows = new Map();
      let index = 0;
      for (const agent of fold ? activeFirst(agents, branches!, expanded) : agents) {
        const existing = previous.get(agent.sessionId);
        const row = existing ?? subagentRow(doc, registry, slots, agent, select, mountLevel, dismissOverlay, inspect);
        previous.delete(agent.sessionId);
        rows.set(agent.sessionId, row);
        if (refresh || !existing) row.update(agent, branches!.get(agent.sessionId)?.length ?? 0);
        const before = host.children[index++];
        if (before !== row.element) host.insertBefore(row.element, before ?? null);
        if (fold && !expanded && index === ACTIVE_ROW_LIMIT) break;
      }
      for (const row of previous.values()) row.dispose();
      if (hadFocus && !focused.isConnected) (fold ?? host.querySelector("button"))?.focus({preventScroll:true});
    }
    return {
      update,
      dispose() {
        releaseFold();
        for (const row of rows.values()) row.dispose();
        rows.clear();
      },
    };
  }
  const clear = () => {
    root?.dispose();
    root = undefined;
    session = null;
    catalog = undefined;
  };
  return {
    element, clear,
    fold(next: boolean) {
      if (folded === next) return;
      folded = next;
      root?.update();
    },
    update(sessionId: string | null, runningTurns: number, next: SubagentCatalog | undefined) {
      if (session !== sessionId) clear();
      session = sessionId;
      title.textContent = t("sessionPanel.activity");
      turns.hidden = runningTurns === 0;
      turns.textContent = runningTurns ? t("sessionPanel.activeTurns") : "";
      list.hidden = !next?.byParent.size;
      subagents.hidden = list.hidden;
      subagents.textContent = t("sessionPanel.subagents");
      if (next === catalog && localeStore.getSnapshot() === previousLocale) return;
      catalog = next;
      if (session && !root) folded = (next?.byParent.get(session)?.length ?? 0) > PANEL_ROW_LIMIT;
      previousLocale = localeStore.getSnapshot();
      if (session && (root || catalog?.byParent.has(session))) {
        root ??= mountLevel(list, session);
        root.update();
      }
    },
  };
}

export interface AgentLocation {
  agent: Subagent;
  root: string;
  tree: SubagentCatalog["byParent"];
}

export function agentBreadcrumb(doc: Document, location: AgentLocation, parent: () => void,
  select: (agent: Subagent) => void) {
  const {agent,root,tree} = location;
  const trail = doc.createElement("span");
  trail.className = "rsi-agent-path";
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost rsi-agent-parent";
  back.textContent = t("childChat.parent");
  back.onclick = parent;
  const sep = doc.createElement("span");
  sep.className = "rsi-agent-sep";
  sep.setAttribute("aria-hidden","true");
  sep.textContent = "/";
  const switcher = doc.createElement("button");
  switcher.type = "button";
  switcher.className = "rsi-agent-switcher";
  switcher.setAttribute("aria-haspopup","tree");
  switcher.setAttribute("aria-expanded","false");
  const label = doc.createElement("span");
  label.textContent = agent.taskName || agent.sessionId;
  switcher.title = label.textContent;
  switcher.setAttribute("aria-label",t("childChat.siblings") + " · " + label.textContent);
  switcher.append(label,icon(doc,"switcher-chevrons"));
  const popover = doc.createElement("div");
  popover.className = "rsi-agent-tree";
  popover.popover = "auto";
  popover.setAttribute("role","tree");
  popover.setAttribute("aria-label",t("childChat.siblings"));
  switcher.popoverTargetElement = popover;
  let current:HTMLElement | undefined;
  function focus(row:HTMLElement | undefined) {
    if (!row) return;
    if (current) current.tabIndex = -1;
    current = row;
    row.tabIndex = 0;
    row.focus();
  }
  function branch(parent:HTMLElement, id:string, level:number) {
    for (const child of tree.get(id) ?? []) {
      const item = doc.createElement("div");
      item.setAttribute("role","treeitem");
      item.setAttribute("aria-level",String(level));
      item.setAttribute("aria-selected",String(agent.sessionId === child.sessionId));
      item.setAttribute("aria-label",child.taskName || child.sessionId);
      item.dataset.agentId = child.sessionId;
      item.tabIndex = -1;
      if (agent.sessionId === child.sessionId) current = item;
      const line = doc.createElement("div");
      const nested = tree.get(child.sessionId)?.length;
      let group:HTMLElement | undefined;
      if (nested) {
        const arrow = icon(doc,"chevron-right");
        arrow.onclick = event => {
          event.stopPropagation();
          toggle(!group!.hidden);
          focus(item);
        };
        line.append(arrow);
        group = doc.createElement("div");
        group.setAttribute("role","group");
        item.setAttribute("aria-expanded","true");
        branch(group,child.sessionId,level+1);
      }
      function toggle(hidden:boolean) {
        group!.hidden = hidden;
        item.setAttribute("aria-expanded",String(!hidden));
      }
      line.append(renderStatusGlyph(doc,child.status),child.taskName || child.sessionId);
      line.onclick = () => {
        popover.hidePopover();
        if (child.sessionId !== agent.sessionId) select(child);
        else switcher.focus();
      };
      item.onkeydown = event => {
        if (event.target !== item) return;
        switch (event.key) {
          case "ArrowLeft":
            if (group && !group.hidden) toggle(true);
            else focus(item.parentElement?.closest<HTMLElement>('[role="treeitem"]') ?? undefined);
            break;
          case "ArrowRight":
            if (group?.hidden) toggle(false);
            else focus(group?.firstElementChild as HTMLElement | undefined);
            break;
          case "Enter": case " ": line.click(); break;
          case "ArrowDown": case "ArrowUp": case "Home": case "End": {
            const rows = [...popover.querySelectorAll<HTMLElement>('[role="treeitem"]')].filter(row => !row.closest("[hidden]"));
            const index = rows.indexOf(item);
            focus(event.key === "Home" ? rows[0] : event.key === "End" ? rows.at(-1) :
              rows[index + (event.key === "ArrowDown" ? 1 : -1)]);
            break;
          }
          default: return;
        }
        event.preventDefault();
        event.stopPropagation();
      };
      item.append(line);
      if (group) item.append(group);
      parent.append(item);
    }
  }
  popover.addEventListener("beforetoggle",event => {
    const open = event.newState === "open";
    switcher.setAttribute("aria-expanded",String(open));
    if (!open) return;
    if (!popover.childElementCount) branch(popover,root,1);
    const rect = switcher.getBoundingClientRect();
    popover.style.top = Math.round(rect.bottom+4)+"px";
    popover.style.left = Math.max(8,Math.min(rect.left,doc.documentElement.clientWidth-288))+"px";
    queueMicrotask(() => focus(current ?? popover.firstElementChild as HTMLElement));
  });
  switcher.onkeydown = event => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    popover.showPopover();
  };
  trail.append(back,sep,switcher,popover);
  return trail;
}


function triggerMeta(entry: ConversationEntry): { glyph: WorkbenchIcon; titleKey: string; compact?: boolean } {
  const source = entry.notice?.kind === "context" ? entry.notice.source : "application";
  if (source === "continuation" && !entry.text) {
    return { glyph: "triangle-right", titleKey: "trigger.continuation", compact: true };
  }
  if (source === "agent") return { glyph: "paper-plane", titleKey: "trigger.agent" };
  if (source === "completion") {
    const body = entry.text || "";
    if (/background job/i.test(body)) return { glyph: "terminal", titleKey: "trigger.job" };
    if (/cancel|stop|abort/i.test(body)) return { glyph: "agents-outline", titleKey: "trigger.subagentCancelled" };
    if (/fail|error/i.test(body)) return { glyph: "agents-outline", titleKey: "trigger.subagentFailed" };
    return { glyph: "agents-outline", titleKey: "trigger.subagent" };
  }
  return { glyph: "context-injection-outline", titleKey: "trigger.request" };
}

export function renderTurnTrigger(doc: Document, entry: ConversationEntry, existing?: HTMLElement): HTMLElement {
  const meta = triggerMeta(entry);
  if (meta.compact) {
    const line = existing?.dataset.generationContinuation !== undefined ? existing : doc.createElement("div");
    line.className = "rsi-turn-continuation";
    line.dataset.generationContinuation = "";
    const glyphWrap = doc.createElement("span");
    glyphWrap.className = "rsi-turn-trigger-icon";
    glyphWrap.setAttribute("aria-hidden", "true");
    glyphWrap.append(icon(doc, meta.glyph));
    const text = doc.createElement("span");
    text.textContent = t(meta.titleKey);
    line.replaceChildren(glyphWrap, text);
    return line;
  }
  const section = existing?.dataset.turnTrigger !== undefined ? existing : doc.createElement("section");
  section.className = "rsi-turn-trigger";
  section.dataset.turnTrigger = "";
  const header = doc.createElement("button");
  header.type = "button";
  header.className = "rsi-turn-trigger-head";
  header.setAttribute("aria-expanded", "false");
  const glyphWrap = doc.createElement("span");
  glyphWrap.className = "rsi-turn-trigger-icon";
  glyphWrap.setAttribute("aria-hidden", "true");
  glyphWrap.append(icon(doc, meta.glyph));
  const title = doc.createElement("span");
  title.className = "rsi-turn-trigger-title";
  title.textContent = t(meta.titleKey);
  header.append(glyphWrap, title);
  const stamp = formatTimestampClock(entry.timestampMs ?? Date.now());
  if (stamp) {
    const time = doc.createElement("time");
    time.className = "rsi-turn-trigger-time";
    time.dateTime = stamp.dateTime;
    time.textContent = stamp.label;
    header.append(time);
  }
  const chevron = icon(doc, "chevron-down");
  chevron.classList.add("rsi-turn-trigger-chevron");
  header.append(chevron);

  const body = doc.createElement("div");
  body.className = "rsi-turn-trigger-body";
  body.hidden = true;
  const explanation = doc.createElement("p");
  explanation.className = "rsi-turn-trigger-explanation";
  explanation.textContent = t("trigger.explanation");
  const detail = doc.createElement("div");
  detail.className = "rsi-turn-trigger-content";
  detail.textContent = entry.text || "";
  body.append(explanation, detail);

  header.onclick = () => {
    const nextOpen = body.hidden !== false;
    body.hidden = !nextOpen;
    header.setAttribute("aria-expanded", String(nextOpen));
    section.classList.toggle("is-open", nextOpen);
  };
  section.replaceChildren(header, body);
  return section;
}
