import { localeStore, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";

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

function subagentRow(doc: Document, registry: SlotRegistry, slots: ActivitySlots, item: Subagent, select: (item: Subagent) => void,
  mountLevel: (host: HTMLElement, parent: string) => ActivityLevel,
  dismissOverlay: () => void, inspect?: (agent: Subagent) => void) {
  const element = doc.createElement("li");
  const open = doc.createElement("button");
  open.type = "button";
  open.className = "rsi-btn-ghost";
  const status = doc.createElement("span");
  const disclosure = doc.createElement("details");
  const summary = doc.createElement("summary");
  disclosure.append(summary);
  const actions = doc.createElement("span");
  const beside = inspect && doc.createElement("button");
  if (beside) {
    beside.type = "button";
    beside.className = "rsi-btn-ghost rsi-open-subagent";
    beside.append(icon(doc, "chevron-down"));
    beside.onclick = () => {
      if (beside.parentNode !== actions) return;
      inspect(item);
      dismissOverlay();
    };
  }
  element.append(open, status, actions, disclosure);
  const props = { itemId: item.sessionId };
  const fallback = doc.createTextNode("");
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
      summary.textContent = children ? t("sessionPanel.branch", {count: children}) : t("sessionPanel.itemDetails");
      const label = t("sessionPanel.subagentDetails", { name: open.textContent });
      summary.setAttribute("aria-label", children ? label + " · " + summary.textContent : label);
      fallback.textContent = t("sessionPanel." + next.status);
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
      if (agents.length > 10) {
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
        if (fold && !expanded && index === 4) break;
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
  siblings: readonly Subagent[];
}

export function agentBreadcrumb(doc: Document, location: AgentLocation, parent: () => void,
  select: (agent: Subagent) => void) {
  const {agent, siblings} = location;
  const trail = doc.createElement("span");
  trail.className = "rsi-agent-path";
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost";
  back.textContent = t("childChat.parent");
  back.onclick = parent;
  const current = doc.createElement("select");
  current.setAttribute("aria-label", t("childChat.siblings"));
  for (const sibling of siblings) {
    const item = doc.createElement("option");
    item.textContent = sibling.taskName || sibling.sessionId;
    item.value = sibling.sessionId;
    item.selected = agent.sessionId === sibling.sessionId;
    current.append(item);
  }
  current.onchange = () => select(siblings[current.selectedIndex]!);
  current.disabled = siblings.length < 2;
  trail.append(back, "›", current);
  return trail;
}
