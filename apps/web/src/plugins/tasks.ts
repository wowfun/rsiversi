import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { SESSION_API } from "../models/session-store.ts";
import { mountBackgroundJobs } from "./background-jobs.ts";
import type { SessionObservations } from "../models/session-observations.ts";

interface ScheduleGroup {
  archived: boolean;
  exhausted: boolean;
  reminders: {
    executing: boolean;
    rule: {
      prompt: string;
      active: boolean;
      consumed: boolean;
      recurrence: { kind: "once" | "every" } | { kind: "cron"; expression: string; time_zone: string };
    };
  }[];
}

interface Run {
  run_id: string;
  phase: string | null;
  started: boolean;
  orphaned: boolean;
  cancelling: boolean;
  outcome: {status: "completed" | "cancelled" | "interrupted" | "failed"} | null;
}

type Cursor = object | null;
type Rows = { items: { label: string; detail?: string; status: string }[]; next: Cursor };

export function mountTasks(root: HTMLElement, mux: MuxClient, roster: SessionObservations | undefined) {
  const target = roster?.target;
  const reads = new AbortController();
  const doc = root.ownerDocument;
  const api = `/api/v2/${SESSION_API}/session/`;

  function section(name: string, empty: string, read: (after: Cursor) => Promise<Rows>) {
    const region = doc.createElement("section");
    region.className = "rsi-tasks-section";
    region.setAttribute("aria-label", name);
    const title = doc.createElement("h3");
    title.textContent = name;
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const notice = doc.createElement("p");
    notice.setAttribute("role", "status");
    const refresh = doc.createElement("button");
    const more = doc.createElement("button");
    for (const button of [refresh, more]) {
      button.type = "button";
      button.className = "rsi-btn";
    }
    refresh.textContent = t("tasks.refresh");
    more.textContent = t("history.more");
    more.hidden = true;
    let next: Cursor = null;
    refresh.onclick = () => void load(null);
    more.onclick = () => void load(next);
    region.append(title, list, notice, refresh, more);
    root.append(region);
    async function load(after: Cursor) {
      const opener = doc.activeElement;
      region.setAttribute("aria-busy", "true");
      refresh.disabled = more.disabled = true;
      try {
        const page = await read(after);
        if (reads.signal.aborted) return;
        if (!after) list.replaceChildren();
        for (const item of page.items) {
          const row = doc.createElement("li");
          row.className = "rsi-task-row";
          const status = doc.createElement("small");
          status.textContent = t(`tasks.${item.status}`);
          row.append(item.label);
          if (item.detail) {
            const detail = doc.createElement("small");
            detail.textContent = item.detail;
            row.append(detail);
          }
          row.append(status);
          list.append(row);
        }
        next = page.next;
        more.hidden = !next;
        notice.textContent = list.childElementCount || next ? "" : empty;
      } catch (error) {
        if (reads.signal.aborted) return;
        notice.textContent = error instanceof Error ? error.message : String(error);
      } finally {
        region.removeAttribute("aria-busy");
        refresh.disabled = more.disabled = false;
        if (!reads.signal.aborted && doc.activeElement === doc.body && (opener === more || opener === refresh)) {
          (opener === more && !more.hidden ? more : refresh).focus();
        }
      }
    }
    void load(null);
  }

  section(t("tasks.schedules"), t("tasks.noSchedules"), async after => {
    const page = await mux.call<{sessions: ScheduleGroup[]; next: Cursor}>(
      api + "scheduled-tasks/4/read", after, reads.signal);
    const items = page.sessions.flatMap(group => group.reminders.map(({rule, executing}) => ({
      label: rule.prompt,
      detail: rule.recurrence.kind === "cron" ? `${rule.recurrence.expression} · ${rule.recurrence.time_zone}` : undefined,
      status: executing ? "delivering" : rule.consumed ? "delivered" : !rule.active ? "paused"
        : group.archived ? "archived" : group.exhausted ? "exhausted" : "scheduled",
    })));
    return {items, next: page.next};
  });
  if (target) section(t("tasks.workflows"), t("tasks.noWorkflows"), async cursor => {
    const {body} = await mux.call<{body: {runs: Run[]; next: Cursor}}>(
      api + "list-workflows/2/read", {target, input: {cursor, limit: 16}}, reads.signal);
    return {items: body.runs.map(run => ({
      label: run.phase ?? run.run_id,
      status: run.outcome?.status ?? (run.orphaned ? "orphaned" : run.cancelling ? "cancelling" : run.started ? "running" : "queued"),
    })), next: body.next};
  });
  const stopJobs = roster ? mountBackgroundJobs(root, mux, roster) : undefined;
  return () => {
    reads.abort();
    stopJobs?.();
  };
}
