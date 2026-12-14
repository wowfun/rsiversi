import { localeStore, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";

import type { Subagent, SubagentCatalog } from "../../models/session-observations.ts";

type ActivitySlot = `conversation.session.panel.activity.item.${"status" | "actions" | "details" | "content"}`;
export type ActivitySlots = Readonly<Partial<Record<ActivitySlot, SlotAuthorityHandle>>>;

interface ActivityLevel {
  update(): void;
  dispose(): void;
}

function subagentRow(doc: Document, slots: ActivitySlots, item: Subagent, select: (id: string) => void,
  mountLevel: (host: HTMLElement, parent: string) => ActivityLevel,
  dismissOverlay: () => void, inspect?: (id: string, label: string) => void) {
  const element = doc.createElement("li");
  const open = doc.createElement("button");
  open.type = "button";
  open.className = "rsi-btn-ghost";
  const status = doc.createElement("span");
  const disclosure = doc.createElement("details");
  const summary = doc.createElement("summary");
  const id = doc.createElement("code");
  id.textContent = item.sessionId;
  disclosure.append(summary, id);
  const actions = doc.createElement("span");
  const beside = inspect && doc.createElement("button");
  if (beside) {
    beside.type = "button";
    beside.className = "rsi-btn-ghost rsi-open-subagent";
    beside.append(icon(doc, "chevron-down"));
    beside.onclick = () => {
      if (beside.parentNode !== actions) return;
      inspect(item.sessionId, open.textContent || item.sessionId);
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
  const actionsSlot = slots["conversation.session.panel.activity.item.actions"]?.mountOutlet(actions, {
    entryKey: "subagents", props: { ...props, status: item.status, dismissOverlay }, fallback: beside,
  });
  if (!actionsSlot && beside) actions.append(beside);
  let previousStatus = item.status;
  const expanded: SlotOutletController[] = [];
  const clearExpanded = () => {
    for (const outlet of expanded) {
      outlet.dispose();
      outlet.element.remove();
    }
    expanded.length = 0;
  };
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
    syncBranch();
    clearExpanded();
    if (!disclosure.open) return;
    for (const kind of ["details", "content"] as const) {
      const handle = slots[`conversation.session.panel.activity.item.${kind}`];
      if (handle) {
        const host = doc.createElement("div");
        disclosure.append(host);
        expanded.push(handle.mountOutlet(host, { entryKey: "subagents", props }));
      }
    }
  };
  const activate = () => {
    select(item.sessionId);
    dismissOverlay();
  };
  open.addEventListener("click", activate);
  disclosure.addEventListener("toggle", toggle);
  return {
    element,
    update(next: Subagent, children: number) {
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
        actionsSlot?.update({ props: { ...props, status: next.status, dismissOverlay } });
      }
      syncBranch();
    },
    dispose() {
      releaseBranch();
      if (beside) beside.onclick = null;
      open.removeEventListener("click", activate);
      disclosure.removeEventListener("toggle", toggle);
      clearExpanded();
      statusSlot?.dispose();
      actionsSlot?.dispose();
      element.remove();
    },
  };
}

export function createSessionActivity(doc: Document, slots: ActivitySlots, select: (id: string) => void,
  dismissOverlay: () => void, inspect?: (id: string, label: string) => void) {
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
    return {
      update() {
        const previous = rows;
        rows = new Map();
        catalog?.byParent.get(parent)?.forEach((agent, index) => {
          const row = previous.get(agent.sessionId) ?? subagentRow(doc, slots, agent, select, mountLevel, dismissOverlay, inspect);
          previous.delete(agent.sessionId);
          rows.set(agent.sessionId, row);
          row.update(agent, catalog?.byParent.get(agent.sessionId)?.length ?? 0);
          const before = host.children[index];
          if (before !== row.element) host.insertBefore(row.element, before ?? null);
        });
        for (const row of previous.values()) row.dispose();
      },
      dispose() {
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
