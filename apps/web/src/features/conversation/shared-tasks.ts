import { localeStore, t } from "../../kernel/i18n.ts";
import type { TeamSummary } from "../../models/session-observations.ts";
import type { SubagentCatalog } from "./session-activity.ts";

export function createSharedTasks(doc: Document) {
  const section = doc.createElement("section");
  section.className = "rsi-session-panel-section";
  section.dataset.panelSection = "shared-tasks";
  const heading = doc.createElement("h3");
  const list = doc.createElement("ol");
  list.className = "rsi-shared-tasks";
  const expand = doc.createElement("button");
  expand.type = "button";
  expand.className = "rsi-btn-ghost";
  const remainder = doc.createElement("p");
  remainder.className = "rsi-session-panel-note";
  section.append(heading, list, expand, remainder);
  let session: string | null = null;
  let board: TeamSummary | undefined;
  let roster: SubagentCatalog | undefined;
  let expanded = false;
  let locale = localeStore.getSnapshot();

  function render() {
    if (!board) return;
    heading.textContent = t("team.shared") + " · " + t("team.progress", {completed:board.completed, total:board.total});
    const rows = board.tasks;
    const fold = rows.length > 10;
    const names = new Map<string, string>();
    if (roster) {
      for (const agents of roster.byParent.values()) {
        for (const agent of agents) names.set(agent.sessionId, agent.taskName);
      }
    }
    const visible = fold && !expanded ? rows.slice(0, 5) : rows;
    list.replaceChildren(...visible.map(task => {
      const row = doc.createElement("li");
      row.dataset.status = task.status;
      const subject = doc.createElement("span");
      subject.textContent = task.subject;
      const info = doc.createElement("small");
      const status = t("team." + task.status);
      const owner = task.owner === session ? t("team.lead") : task.owner && (names.get(task.owner) || task.owner);
      info.textContent = owner ? status + " · " + owner : status;
      row.append(subject, info);
      return row;
    }));
    expand.hidden = !fold;
    expand.setAttribute("aria-expanded", String(expanded));
    expand.textContent = expanded ? t("team.less") : t("team.more", {count:rows.length});
    remainder.hidden = rows.length === board.total;
    if (!remainder.hidden) remainder.textContent = t("team.partial", {count:board.total - rows.length});
  }
  expand.onclick = () => {
    expanded = !expanded;
    render();
  };

  return {
    update(panel: HTMLElement, target: string | null, tasks?: TeamSummary, agents?: SubagentCatalog) {
      if (session !== target) expanded = false;
      const language = localeStore.getSnapshot();
      const changed = session !== target || board !== tasks || roster !== agents || locale !== language;
      session = target;
      locale = language;
      board = tasks;
      roster = agents;
      if (!tasks?.enabled || !tasks.total) {
        section.remove();
        return;
      }
      if (changed) render();
      if (section.parentNode !== panel) panel.append(section);
    },
  };
}
