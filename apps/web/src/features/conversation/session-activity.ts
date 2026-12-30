import { localeStore, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";
import { activityStatusIcon, ACTIVE_ROW_LIMIT, PANEL_ROW_LIMIT, panelHeading, placePanelRow } from "./panel-activity.ts";

import type { AgentLocation, Subagent, SubagentCatalog } from "../../models/session-observations.ts";

type ActivitySlot = `conversation.session.panel.activity.item.${"status" | "actions" | "details" | "content"}`;
export type ActivitySlots = Readonly<Partial<Record<ActivitySlot, SlotAuthorityHandle>>>;

type ActivityChange = "roster" | "labels" | "fold";

interface ActivityLevel {
  update(change?: ActivityChange): void;
  dispose(): void;
}

function* activeFirst(agents: Subagent[], branches: Map<string, Subagent[]>, expanded: boolean) {
  for (const agent of agents) if (agent.status !== "idle") yield agent;
  for (const agent of agents) if (agent.status === "idle" && branches.has(agent.sessionId)) yield agent;
  if (expanded) {
    for (const agent of agents) if (agent.status === "idle" && !branches.has(agent.sessionId)) yield agent;
  }
}

function statusIcon(doc: Document, status: Subagent["status"]) {
  return activityStatusIcon(doc, status === "idle" ? "inactive" : status);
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
      if (beside.parentNode === actions) inspect(item);
    };
  }
  element.append(open, status, actions, disclosure);
  const props = { itemId: item.sessionId };
  const fallback = doc.createElement("span");
  fallback.className = "rsi-subagent-status-glyph";
  const statusLabel = doc.createElement("span");
  statusLabel.className = "rsi-sr-only";
  fallback.append(statusIcon(doc, item.status), statusLabel);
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
  let releaseDetails: (() => void) | undefined;
  let childCount = 0;
  let branch: { host: HTMLUListElement; level: ActivityLevel } | undefined;
  const releaseBranch = () => {
    branch?.level.dispose();
    branch?.host.remove();
    branch = undefined;
  };
  const syncBranch = (change: ActivityChange = "roster") => {
    if (!childCount || !disclosure.open) {
      releaseBranch();
      return;
    }
    if (!branch) {
      const host = doc.createElement("ul");
      disclosure.append(host);
      branch = { host, level: mountLevel(host, item.sessionId) };
    }
    branch.level.update(change);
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
    update(next: Subagent, children: number, change: ActivityChange) {
      const statusChanged = item.status !== next.status;
      const updateName = change === "labels" || item.taskName !== next.taskName;
      const name = next.taskName || next.sessionId;
      item = next;
      if (updateName) {
        open.textContent = name;
        open.title = t("sessionPanel.openSubagent", {name});
        if (beside) {
          beside.title = t("childChat.openBeside");
          beside.setAttribute("aria-label", t("sessionPanel.inspectSubagent", {name}));
        }
      }
      if (updateName || children !== childCount) {
        childCount = children;
        disclosure.dataset.hasChildren = String(children > 0);
        summary.textContent = children ? t("sessionPanel.branch", {count: children}) : t("sessionPanel.itemDetails");
        const label = t("sessionPanel.subagentDetails", {name});
        summary.setAttribute("aria-label", children ? label + " · " + summary.textContent : label);
      }
      if (change === "labels" || statusChanged) statusLabel.textContent = t("sessionPanel." + next.status);
      if (statusChanged) {
        fallback.firstChild!.replaceWith(statusIcon(doc, next.status));
        statusSlot?.update({ props: { ...props, status: next.status } });
        actionsSlot?.update({ props: actionProps(next.status) });
      }
      syncBranch(change);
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
  dismissOverlay: () => void, onToggle: () => void, inspect?: (agent: Subagent) => void) {
  const element = doc.createElement("section");
  element.dataset.panelSection = "activity";
  const {head, title} = panelHeading(element, "activity", collapsed => {
    onToggle();
    if (collapsed) {
      root?.dispose();
      root = undefined;
    } else if (session) {
      root = mountLevel(list, session);
      root.update();
    }
  });
  const subagents = doc.createElement("span");
  const count = doc.createElement("span");
  count.className = "rsi-tasks-count";
  title.append(subagents, count);
  const list = doc.createElement("ul");
  list.className = "rsi-panel-subagents";
  element.append(head, list);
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
    function update(change: ActivityChange = "roster") {
      const focused = doc.activeElement;
      const hadFocus = focused && (focused === fold || host.contains(focused));
      const branches = catalog?.byParent;
      const agents = branches?.get(parent) ?? [];
      if (parent === session ? folded : agents.length > PANEL_ROW_LIMIT) {
        if (!fold) {
          fold = doc.createElement("button");
          fold.type = "button";
          fold.className = "rsi-btn-ghost rsi-activity-fold";
          fold.onclick = () => { expanded = !expanded; update("fold"); };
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
      let cursor = host.firstChild;
      for (const agent of fold ? activeFirst(agents, branches!, expanded) : agents) {
        const existing = previous.get(agent.sessionId);
        const row = existing ?? subagentRow(doc, registry, slots, agent, select, mountLevel, dismissOverlay, inspect);
        previous.delete(agent.sessionId);
        rows.set(agent.sessionId, row);
        if (!existing || change !== "fold") {
          row.update(agent, branches!.get(agent.sessionId)?.length ?? 0, existing ? change : "labels");
        }
        cursor = placePanelRow(host, row.element, cursor);
        if (fold && !expanded && rows.size === ACTIVE_ROW_LIMIT) break;
      }
      for (const row of previous.values()) row.dispose();
      if (hadFocus && !focused.isConnected) (fold ?? host.querySelector("button"))?.focus();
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
      root?.update("fold");
    },
    update(sessionId: string, next: SubagentCatalog) {
      if (session !== sessionId) clear();
      const locale = localeStore.getSnapshot();
      const labelsChanged = locale !== previousLocale;
      if (next === catalog && !labelsChanged) return;
      const total = next.byParent.get(sessionId)!.length;
      if (!catalog || labelsChanged) subagents.textContent = t("sessionPanel.subagents");
      const label = String(total);
      if (count.textContent !== label) count.textContent = label;
      session = sessionId;
      catalog = next;
      previousLocale = locale;
      if (element.hasAttribute("data-section-collapsed")) return;
      if (!root) {
        folded = total > PANEL_ROW_LIMIT;
        root = mountLevel(list, session);
      }
      root.update(labelsChanged ? "labels" : "roster");
    },
  };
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
    if (current !== row) {
      if (current) current.tabIndex = -1;
      current = row;
      row.tabIndex = 0;
    }
    row.focus();
  }
  function pathToParent(id: string): string[] | undefined {
    if (id === agent.parentId) return [];
    for (const child of tree.get(id) ?? []) {
      if (!tree.has(child.sessionId)) continue;
      const path = pathToParent(child.sessionId);
      if (path) {
        path.push(child.sessionId);
        return path;
      }
    }
  }
  function branch(parent:HTMLElement, id:string, level:number, path?:string[]) {
    for (const child of tree.get(id) ?? []) {
      const name = child.taskName || child.sessionId;
      const item = doc.createElement("div");
      item.setAttribute("role","treeitem");
      item.setAttribute("aria-level",String(level));
      item.setAttribute("aria-selected",String(agent.sessionId === child.sessionId));
      item.setAttribute("aria-label",name + " · " + t("sessionPanel." + child.status));
      item.dataset.agentId = child.sessionId;
      if (agent.sessionId === child.sessionId && !current) current = item;
      item.tabIndex = item === current ? 0 : -1;
      const line = doc.createElement("div");
      line.append(statusIcon(doc,child.status),name);
      item.append(line);
      const nested = tree.get(child.sessionId)?.length;
      let group:HTMLElement | undefined;
      let disclosure: HTMLButtonElement | undefined;
      function toggle(reveal?:string[]) {
        if (group) {
          group.remove();
          group = undefined;
        } else {
          group = doc.createElement("div");
          group.setAttribute("role","group");
          branch(group,child.sessionId,level+1,reveal);
          item.append(group);
        }
        item.ariaExpanded = disclosure!.ariaExpanded = String(!!group);
      }
      if (nested) {
        disclosure = doc.createElement("button");
        disclosure.type = "button";
        disclosure.tabIndex = -1;
        disclosure.setAttribute("aria-label", t("sessionPanel.branch", {count:nested}) + " · " + name);
        disclosure.append(icon(doc,"chevron-right"));
        disclosure.onclick = event => {
          event.stopPropagation();
          toggle();
          focus(item);
        };
        line.append(disclosure);
        item.ariaExpanded = disclosure.ariaExpanded = "false";
        if (path && child.sessionId === path.at(-1)) {
          path.pop();
          toggle(path);
        }
      }
      line.onclick = () => {
        popover.hidePopover();
        if (child.sessionId !== agent.sessionId) select(child);
        else switcher.focus();
      };
      item.onkeydown = event => {
        if (event.target !== item) return;
        switch (event.key) {
          case "ArrowLeft":
            if (group) toggle();
            else focus(item.parentElement?.closest<HTMLElement>('[role="treeitem"]') ?? undefined);
            break;
          case "ArrowRight":
            if (disclosure && !group) toggle();
            else focus(group?.firstElementChild as HTMLElement | undefined);
            break;
          case "Enter": case " ": line.click(); break;
          case "ArrowDown": case "ArrowUp": case "Home": case "End": {
            const rows = [...popover.querySelectorAll<HTMLElement>('[role="treeitem"]')];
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
      parent.append(item);
    }
  }
  popover.addEventListener("beforetoggle",event => {
    const open = event.newState === "open";
    switcher.setAttribute("aria-expanded",String(open));
    if (open && !popover.childElementCount) {
      branch(popover,root,1,agent.parentId === root ? undefined : pathToParent(root));
    }
  });
  popover.addEventListener("toggle", event => {
    if (event.newState === "open") focus(current ?? popover.firstElementChild as HTMLElement);
    else {
      current = undefined;
      popover.replaceChildren();
    }
  });
  switcher.onkeydown = event => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    switcher.click();
  };
  trail.append(back,sep,switcher,popover);
  return trail;
}
