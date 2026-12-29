import { localeStore, t } from "../../kernel/i18n.ts";
import type { Subagent, SubagentCatalog, TeamSummary, TeamTask } from "../../models/session-observations.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { activityStatusIcon, ACTIVE_ROW_LIMIT, PANEL_ROW_LIMIT, createPanelDetails, panelHeading } from "./panel-activity.ts";
import { icon } from "../../primitives/icon.ts";

export function createSharedTasks(
  doc: Document,
  read: WorkbenchController["readTeamTasks"],
  onToggle: () => void,
  onInspectSubagent?: (agent: Subagent) => void,
) {
  const section = doc.createElement("section");
  section.dataset.panelSection = "shared-tasks";
  const {head, title: heading} = panelHeading(section, "shared-tasks", collapsed => {
    if (collapsed) releaseRows();
    const wasFolded = folded;
    onToggle();
    if (!collapsed && wasFolded === folded) render();
  });
  const headingTitle = doc.createElement("span");
  const headingCount = doc.createElement("span");
  headingCount.className = "rsi-tasks-count";
  const headingProgress = doc.createElement("span");
  headingProgress.className = "rsi-sr-only";
  heading.append(headingTitle, headingCount, headingProgress);
  const list = doc.createElement("ol");
  list.className = "rsi-shared-tasks";
  const expand = doc.createElement("button");
  expand.type = "button";
  expand.dataset.teamFold = "";
  expand.className = "rsi-btn-ghost";
  const remainder = doc.createElement("p");
  remainder.className = "rsi-session-panel-note";
  section.append(head, list, expand, remainder);

  let session: string;
  let board: TeamSummary | undefined;
  let roster: SubagentCatalog | undefined;
  let agentsById: Map<string, Subagent> | undefined;
  let expanded = false;
  let folded = false;
  const hover = createPanelDetails(doc, "team");
  let locale = localeStore.getSnapshot();
  let rows = new Map<number, ReturnType<typeof makeRow>>();
  let selected: ReturnType<typeof makeRow> | undefined;
  let request: AbortController | undefined;
  const detail = doc.createElement("div");
  detail.className = "rsi-team-detail";
  const description = doc.createElement("p");
  description.setAttribute("role", "status");
  const ownerRow = doc.createElement("p");
  ownerRow.className = "rsi-team-owner";
  const ownerLabel = doc.createElement("span");
  ownerLabel.className = "rsi-team-owner-label";
  const ownerValue = doc.createElement("span");
  ownerValue.className = "rsi-team-owner-val";
  ownerRow.append(ownerLabel, ownerValue);
  const retry = doc.createElement("button");
  retry.type = "button";
  retry.dataset.teamRetry = "";
  retry.className = "rsi-btn-ghost";
  detail.append(description, ownerRow, retry);

  function releaseSelection() {
    request?.abort();
    request = undefined;
    selected?.button.setAttribute("aria-expanded", "false");
    selected = undefined;
    description.textContent = "";
    detail.remove();
  }

  function close() {
    hover.close();
    if (selected) releaseSelection();
  }

  function ensureRosterIndex() {
    if (agentsById || !roster) return;
    agentsById = new Map();
    for (const agents of roster.byParent.values()) {
      for (const agent of agents) {
        agentsById.set(agent.sessionId, agent);
      }
    }
  }

  function renderOwnerRow(id?: string) {
    ownerLabel.textContent = `${t("team.owner")}: `;
    const resolved = ownerName(id);
    const subagent = id && id !== session ? (ensureRosterIndex(), agentsById?.get(id)) : undefined;
    if (subagent && onInspectSubagent) {
      const link = ownerValue.querySelector("button") ?? doc.createElement("button");
      link.type = "button";
      link.className = "rsi-team-owner-link";
      link.textContent = resolved;
      link.onclick = () => onInspectSubagent(subagent);
      if (!link.parentNode) ownerValue.replaceChildren(link);
    } else {
      if (ownerValue.contains(doc.activeElement)) selected?.button.focus();
      ownerValue.textContent = resolved;
    }
  }

  async function show(row: ReturnType<typeof makeRow>, parent: HTMLElement = row.element) {
    selected = row;
    if (parent === row.element) row.button.setAttribute("aria-expanded", "true");
    if (detail.parentNode !== parent) parent.append(detail);
    description.textContent = t("team.loading");
    renderOwnerRow(row.task.owner);
    retry.hidden = true;
    request = new AbortController();
    const {signal} = request;
    const text = (await read(session, [row.task], signal).catch(() => undefined))?.[0];
    if (signal.aborted) return;
    request = undefined;
    if (text === undefined) {
      description.textContent = t("team.failed");
      retry.textContent = t("tasks.retry");
      retry.hidden = false;
    } else {
      description.textContent = text ?? t("team.changed");
    }
    if (detail.parentNode === row.element) row.element.scrollIntoView({block:"nearest"});
  }
  retry.onclick = () => {
    if (!selected) return;
    selected.button.focus();
    void show(selected);
  };

  function ownerName(id?: string) {
    if (!id) return t("team.unassigned");
    if (id === session) return t("team.lead");
    ensureRosterIndex();
    return agentsById?.get(id)?.taskName || id;
  }

  function makeRow(task: TeamTask) {
    const element = doc.createElement("li");
    const button = doc.createElement("button");
    button.type = "button";
    button.setAttribute("aria-expanded", "false");
    const subject = doc.createElement("span");
    subject.className = "rsi-team-subject";
    const info = doc.createElement("small");
    const owner = doc.createElement("span");
    button.append(subject, info, icon(doc, "chevron-down"));
    element.append(button);
    const row = {element, button, subject, info, owner, task};
    hover.bind(button, card => {
      if (selected) return;
      const title = doc.createElement("strong");
      title.textContent = row.task.subject;
      card.append(title);
      void show(row, card);
      return () => { if (detail.parentNode === card) releaseSelection(); };
    });
    button.onclick = () => {
      if (selected === row && detail.parentNode !== element) {
        element.append(detail);
        button.setAttribute("aria-expanded", "true");
        hover.close();
        element.scrollIntoView({block:"nearest"});
        return;
      }
      const opening = selected !== row;
      close();
      if (opening) void show(row);
    };
    return row;
  }

  function render(refreshLabels = false) {
    if (!board) return;
    headingTitle.textContent = t("team.shared");
    headingCount.textContent = String(board.total);
    const progressText = t("team.progress", {completed:board.completed, total:board.total});
    headingProgress.textContent = ` · ${progressText}`;
    heading.title = progressText;
    if (section.hasAttribute("data-section-collapsed")) return;
    const tasks = board.tasks;
    let count = 0;
    const previous = rows;
    rows = new Map();
    for (const task of tasks) {
      if (folded && !expanded) {
        if (count === ACTIVE_ROW_LIMIT) break;
        if (task.status === "completed") continue;
      }
      const i = count++;
      const existing = previous.get(task.id);
      const row = existing ?? makeRow(task);
      previous.delete(task.id);
      rows.set(task.id, row);
      if (selected === row && task.revision !== row.task.revision) close();
      if (!existing || task.revision !== row.task.revision) row.subject.textContent = task.subject;
      if (!existing || refreshLabels || task.revision !== row.task.revision || task.blocked !== row.task.blocked) {
        row.task = task;
        const state = task.blocked ? "blocked" : task.status;
        row.owner.textContent = " · " + ownerName(task.owner);
        row.info.replaceChildren(t("team." + state), row.owner);
        if (refreshLabels && selected === row) renderOwnerRow(task.owner);
        if (!existing || state !== row.element.dataset.status) {
          row.element.dataset.status = state;
          const symbol = activityStatusIcon(doc, state === "completed" ? "done" : state === "blocked" ? "attention" :
            state === "in_progress" ? "running" : "waiting");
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
    expand.hidden = !folded;
    expand.setAttribute("aria-expanded", String(expanded));
    expand.textContent = expanded ? t("team.less") : t("team.more", {count:tasks.length});
    remainder.hidden = tasks.length === board.total;
    if (!remainder.hidden) remainder.textContent = t("team.partial", {count:board.total - tasks.length});
  }
  expand.onclick = () => {
    expanded = !expanded;
    render();
  };

  function releaseRows() {
    close();
    rows.clear();
    list.replaceChildren();
  }

  function clear() {
    if (!board) return;
    releaseRows();
    board = undefined;
    roster = undefined;
    agentsById = undefined;
    section.remove();
  }
  return {
    element:section, clear,
    fold(next: boolean) {
      if (next === folded) return;
      folded = next;
      render();
    },
    update(target: string, tasks: TeamSummary, agents?: SubagentCatalog) {
      if (session !== target) {
        clear();
        expanded = false;
        folded = tasks.tasks.length > PANEL_ROW_LIMIT;
        session = target;
      }
      const language = localeStore.getSnapshot();
      const refreshLabels = roster !== agents || locale !== language;
      if (roster !== agents) {
        agentsById = undefined;
      }
      if (board !== tasks || refreshLabels) {
        locale = language;
        board = tasks;
        roster = agents;
        render(refreshLabels);
      }
    },
  };
}
