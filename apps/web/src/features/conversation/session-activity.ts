import { localeStore, t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";

export interface ActiveSubagent {
  sessionId: string;
  taskName: string;
  status: "running" | "waiting";
}

type ActivitySlot = `conversation.session.panel.activity.item.${"status" | "details" | "content"}`;
export type ActivitySlots = Readonly<Partial<Record<ActivitySlot, SlotAuthorityHandle>>>;

function subagentRow(doc: Document, slots: ActivitySlots, item: ActiveSubagent, select: (id: string) => void,
  inspect?: (id: string, label: string) => void) {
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
  let beside: HTMLButtonElement | undefined;
  if (inspect) {
    beside = doc.createElement("button");
    beside.type = "button";
    beside.onclick = () => inspect(item.sessionId, open.textContent || item.sessionId);
    disclosure.append(beside);
  }
  element.append(open, status, disclosure);
  const props = { itemId: item.sessionId };
  const fallback = doc.createTextNode("");
  const statusSlot = slots["conversation.session.panel.activity.item.status"]?.mountOutlet(status, {
    entryKey: "subagents", props: { ...props, status: item.status }, fallback,
  });
  if (!statusSlot) status.append(fallback);
  let previousStatus = item.status;
  const expanded: SlotOutletController[] = [];
  const clearExpanded = () => {
    for (const outlet of expanded) {
      outlet.dispose();
      outlet.element.remove();
    }
    expanded.length = 0;
  };
  const toggle = () => {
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
  const activate = () => select(item.sessionId);
  open.addEventListener("click", activate);
  disclosure.addEventListener("toggle", toggle);
  return {
    element,
    update(next: ActiveSubagent) {
      open.textContent = next.taskName || next.sessionId;
      if (beside) beside.textContent = t("childChat.openBeside");
      open.title = t("sessionPanel.openSubagent", { name: open.textContent });
      summary.textContent = t("sessionPanel.itemDetails");
      summary.setAttribute("aria-label", t("sessionPanel.subagentDetails", { name: open.textContent }));
      fallback.textContent = t(next.status === "running" ? "sessionPanel.running" : "sessionPanel.waiting");
      if (previousStatus !== next.status) {
        previousStatus = next.status;
        statusSlot?.update({ props: { ...props, status: next.status } });
      }
    },
    dispose() {
      if (beside) beside.onclick = null;
      open.removeEventListener("click", activate);
      disclosure.removeEventListener("toggle", toggle);
      clearExpanded();
      statusSlot?.dispose();
      element.remove();
    },
  };
}

export function createSessionActivity(doc: Document, slots: ActivitySlots, select: (id: string) => void,
  inspect?: (id: string, label: string) => void) {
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
  let rows = new Map<string, ReturnType<typeof subagentRow>>();
  let session: string | null = null;
  let previousAgents: readonly ActiveSubagent[] | undefined;
  let previousLocale = localeStore.getSnapshot();
  const clear = () => {
    for (const row of rows.values()) row.dispose();
    rows.clear();
    session = null;
    previousAgents = undefined;
  };
  return {
    element, clear,
    update(sessionId: string | null, runningTurns: number, agents: readonly ActiveSubagent[]) {
      if (session !== sessionId) clear();
      session = sessionId;
      title.textContent = t("sessionPanel.activity");
      turns.hidden = runningTurns === 0;
      turns.textContent = runningTurns ? t("sessionPanel.activeTurns") : "";
      list.hidden = !agents.length;
      subagents.hidden = list.hidden;
      subagents.textContent = t("sessionPanel.subagents");
      if (agents === previousAgents && localeStore.getSnapshot() === previousLocale) return;
      previousAgents = agents;
      previousLocale = localeStore.getSnapshot();
      const previous = rows;
      rows = new Map();
      agents.forEach((agent, index) => {
        const row = previous.get(agent.sessionId) ?? subagentRow(doc, slots, agent, select, inspect);
        previous.delete(agent.sessionId);
        rows.set(agent.sessionId, row);
        row.update(agent);
        const before = list.children[index];
        if (before !== row.element) list.insertBefore(row.element, before ?? null);
      });
      for (const row of previous.values()) row.dispose();
    },
  };
}
