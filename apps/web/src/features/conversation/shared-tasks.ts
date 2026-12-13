import { localeStore, t } from "../../kernel/i18n.ts";
import type { SubagentCatalog, TeamSummary, TeamTask } from "../../models/session-observations.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";

export function createSharedTasks(doc: Document, read: WorkbenchController["readTeamTask"]) {
  const section = doc.createElement("section");
  section.dataset.panelSection = "shared-tasks";
  const heading = doc.createElement("h3");
  heading.className = "rsi-session-panel-head";
  const list = doc.createElement("ol");
  list.className = "rsi-shared-tasks";
  const expand = doc.createElement("button");
  expand.type = "button";
  expand.dataset.teamFold = "";
  expand.className = "rsi-btn-ghost";
  const remainder = doc.createElement("p");
  remainder.className = "rsi-session-panel-note";
  section.append(heading, list, expand, remainder);

  let session: string;
  let board: TeamSummary | undefined;
  let roster: SubagentCatalog | undefined;
  let names: Map<string, string> | undefined;
  let expanded = false;
  let locale = localeStore.getSnapshot();
  let rows = new Map<number, ReturnType<typeof makeRow>>();
  let selected: ReturnType<typeof makeRow> | undefined;
  let request: AbortController | undefined;
  const detail = doc.createElement("div");
  detail.className = "rsi-team-detail";
  const description = doc.createElement("p");
  description.setAttribute("role", "status");
  const retry = doc.createElement("button");
  retry.type = "button";
  retry.dataset.teamRetry = "";
  retry.className = "rsi-btn-ghost";
  detail.append(description, retry);

  function close() {
    request?.abort();
    request = undefined;
    selected?.button.setAttribute("aria-expanded", "false");
    selected = undefined;
    description.textContent = "";
    detail.remove();
  }

  async function show(row: ReturnType<typeof makeRow>) {
    selected = row;
    row.button.setAttribute("aria-expanded", "true");
    if (detail.parentNode !== row.element) row.element.append(detail);
    description.textContent = t("team.loading");
    retry.hidden = true;
    request = new AbortController();
    const {signal} = request;
    const text = await read(session, row.task, signal).catch(() => undefined);
    if (signal.aborted) return;
    request = undefined;
    if (text === undefined) {
      description.textContent = t("team.failed");
      retry.textContent = t("tasks.retry");
      retry.hidden = false;
    } else {
      description.textContent = text ?? t("team.changed");
    }
    row.element.scrollIntoView({block:"nearest"});
  }
  retry.onclick = () => {
    if (!selected) return;
    selected.button.focus();
    void show(selected);
  };

  function ownerName(id?: string) {
    if (!id) return t("team.unassigned");
    if (id === session) return t("team.lead");
    if (!names && roster) {
      names = new Map();
      for (const agents of roster.byParent.values()) {
        for (const agent of agents) names.set(agent.sessionId, agent.taskName);
      }
    }
    return names?.get(id) || id;
  }

  function makeRow(task: TeamTask) {
    const element = doc.createElement("li");
    const button = doc.createElement("button");
    button.type = "button";
    button.setAttribute("aria-expanded", "false");
    const subject = doc.createElement("span");
    const info = doc.createElement("small");
    button.append(subject, info, icon(doc, "chevron-down"));
    element.append(button);
    const row = {element, button, subject, info, task};
    button.onclick = () => {
      const opening = selected !== row;
      close();
      if (opening) void show(row);
    };
    return row;
  }

  function render(refreshLabels = false) {
    if (!board) return;
    heading.textContent = t("team.shared") + " · " + t("team.progress", {completed:board.completed, total:board.total});
    const tasks = board.tasks;
    const fold = tasks.length > 10;
    const count = fold && !expanded ? 5 : tasks.length;
    const previous = rows;
    rows = new Map();
    for (let i = 0; i < count; i++) {
      const task = tasks[i]!;
      const existing = previous.get(task.id);
      const row = existing ?? makeRow(task);
      previous.delete(task.id);
      rows.set(task.id, row);
      if (selected === row && task.revision !== row.task.revision) close();
      if (!existing || task.revision !== row.task.revision) row.subject.textContent = task.subject;
      if (!existing || refreshLabels || task.revision !== row.task.revision || task.blocked !== row.task.blocked) {
        row.task = task;
        const state = task.blocked ? "blocked" : task.status;
        row.info.textContent = t("team." + state) + " · " + ownerName(task.owner);
        row.button.title = row.info.textContent;
        if (!existing || state !== row.element.dataset.status) {
          row.element.dataset.status = state;
          const symbol = icon(doc, state === "completed" ? "check" : state === "blocked" ? "alert" :
            state === "in_progress" ? "refresh-sm" : "clock");
          if (existing) row.button.firstElementChild!.replaceWith(symbol);
          else row.button.prepend(symbol);
        }
      }
      const before = list.children[i];
      if (row.element !== before) list.insertBefore(row.element, before ?? null);
    }
    for (const row of previous.values()) {
      if (selected === row) close();
      row.element.remove();
    }
    expand.hidden = !fold;
    expand.setAttribute("aria-expanded", String(expanded));
    expand.textContent = expanded ? t("team.less") : t("team.more", {count:tasks.length});
    remainder.hidden = tasks.length === board.total;
    if (!remainder.hidden) remainder.textContent = t("team.partial", {count:board.total - tasks.length});
  }
  expand.onclick = () => {
    expanded = !expanded;
    render();
  };

  function clear() {
    if (!board) return;
    close();
    board = undefined;
    roster = undefined;
    names = undefined;
    rows.clear();
    list.replaceChildren();
    section.remove();
  }
  return {
    clear,
    update(panel: HTMLElement, target: string, tasks: TeamSummary, agents?: SubagentCatalog) {
      if (session !== target) {
        clear();
        expanded = false;
        session = target;
      }
      const language = localeStore.getSnapshot();
      const refreshLabels = roster !== agents || locale !== language;
      if (roster !== agents) names = undefined;
      if (board !== tasks || refreshLabels) {
        locale = language;
        board = tasks;
        roster = agents;
        render(refreshLabels);
      }
      if (section.parentNode !== panel) panel.append(section);
    },
  };
}
