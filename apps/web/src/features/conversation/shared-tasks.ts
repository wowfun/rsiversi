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

  function agentById(id: string) {
    if (!roster) return;
    if (!agentsById) {
      agentsById = new Map();
      for (const agents of roster.byParent.values()) {
        for (const agent of agents) agentsById.set(agent.sessionId, agent);
      }
    }
    return agentsById.get(id);
  }

  function renderOwner(row: ReturnType<typeof makeRow>) {
    const {owner:id} = row.task;
    const agent = id && id !== session ? agentById(id) : undefined;
    const name = !id ? t("team.unassigned") : id === session ? t("team.lead") : agent?.taskName || id;
    const summary = " · " + name;
    if (row.owner.textContent !== summary) row.owner.textContent = summary;
    if (row !== selected) return;
    if (agent && onInspectSubagent) {
      let link = ownerValue.querySelector("button");
      if (!link) {
        link = doc.createElement("button");
        link.type = "button";
        link.className = "rsi-team-owner-link";
        ownerValue.replaceChildren(link);
      }
      if (link.textContent !== name) link.textContent = name;
      link.onclick = () => onInspectSubagent(agent);
    } else if (ownerValue.childElementCount || ownerValue.textContent !== name) {
      if (ownerValue.contains(doc.activeElement)) row.button.focus();
      ownerValue.textContent = name;
    }
  }

  async function loadDescription(row: ReturnType<typeof makeRow>, reveal: boolean) {
    request?.abort();
    if (doc.activeElement === retry) row.button.focus();
    retry.hidden = true;
    description.textContent = t("team.loading");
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
    if (reveal && detail.parentNode === row.element) row.element.scrollIntoView({block:"nearest"});
  }
  retry.onclick = () => {
    if (selected) void loadDescription(selected, true);
  };

  function show(row: ReturnType<typeof makeRow>, parent: HTMLElement = row.element) {
    selected = row;
    if (parent === row.element) row.button.setAttribute("aria-expanded", "true");
    parent.append(detail);
    renderOwner(row);
    void loadDescription(row, true);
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
      show(row, card);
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
      if (opening) show(row);
    };
    return row;
  }

  function renderSummary(team: TeamSummary) {
    ownerLabel.textContent = `${t("team.owner")}: `;
    headingTitle.textContent = t("team.shared");
    headingCount.textContent = String(team.total);
    const progressText = t("team.progress", {completed:team.completed, total:team.total});
    headingProgress.textContent = ` · ${progressText}`;
    heading.title = progressText;
    const missing = team.total - team.tasks.length;
    remainder.hidden = !missing;
    if (missing) remainder.textContent = t("team.partial", {count:missing});
  }

  function render(refreshLabels = false) {
    if (!board || section.hasAttribute("data-section-collapsed")) return;
    const tasks = board.tasks;
    let cursor = list.firstChild;
    const previous = rows;
    rows = new Map();
    for (const task of tasks) {
      if (folded && !expanded) {
        if (rows.size === ACTIVE_ROW_LIMIT) break;
        if (task.status === "completed") continue;
      }
      const existing = previous.get(task.id);
      const row = existing ?? makeRow(task);
      previous.delete(task.id);
      rows.set(task.id, row);
      const revised = task.revision !== row.task.revision;
      if (!existing || task.subject !== row.task.subject) row.subject.textContent = task.subject;
      if (!existing || refreshLabels || revised || task.blocked !== row.task.blocked) {
        row.task = task;
        if (revised && selected === row) {
          if (detail.parentNode === row.element) void loadDescription(row, false);
          else hover.close();
        }
        renderOwner(row);
        const state = task.blocked ? "blocked" : task.status;
        const statusChanged = state !== row.element.dataset.status;
        if (statusChanged || refreshLabels) row.info.replaceChildren(t("team." + state), row.owner);
        if (statusChanged) {
          row.element.dataset.status = state;
          const symbol = activityStatusIcon(doc, state === "completed" ? "done" : state === "blocked" ? "attention" :
            state === "in_progress" ? "running" : "waiting");
          if (existing) row.button.firstElementChild!.replaceWith(symbol);
          else row.button.prepend(symbol);
        }
      }
      // Leave a displaced task for its own move or removal, keeping its successors in place.
      if (row.element === cursor || row.element === cursor?.nextSibling) {
        cursor = row.element.nextSibling;
      } else if (existing && list.moveBefore) {
        list.moveBefore(row.element, cursor);
      } else {
        const focus = existing && row.element.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null;
        list.insertBefore(row.element, cursor);
        focus?.focus({preventScroll:true});
      }
    }
    for (const row of previous.values()) {
      if (row.element.contains(doc.activeElement)) head.querySelector("button")!.focus();
      if (selected === row) close();
      row.element.remove();
    }
    expand.hidden = !folded;
    if (folded) {
      expand.setAttribute("aria-expanded", String(expanded));
      expand.textContent = expanded ? t("team.less") : t("team.more", {count:tasks.length});
    }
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
      const rosterChanged = roster !== agents;
      if (rosterChanged) {
        agentsById = undefined;
        roster = agents;
      }
      if (board !== tasks || locale !== language) {
        const translated = locale !== language;
        if (!board || translated || board.total !== tasks.total || board.completed !== tasks.completed ||
          board.tasks.length !== tasks.tasks.length) renderSummary(tasks);
        locale = language;
        board = tasks;
        render(rosterChanged || translated);
      } else if (rosterChanged) {
        for (const row of rows.values()) {
          if (row.task.owner && row.task.owner !== session) renderOwner(row);
        }
      }
    },
  };
}
