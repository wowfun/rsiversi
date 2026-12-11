import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import type { SessionObservations } from "../models/session-observations.ts";
import { SESSION_API } from "../models/session-store.ts";
import { mountBackgroundJobs } from "./background-jobs.ts";

interface Run {
  run_id: string;
  phase: string | null;
  started: boolean;
  orphaned: boolean;
  cancelling: boolean;
  outcome: {status: "completed" | "cancelled" | "interrupted" | "failed"} | null;
}

export function mountTasks(root: HTMLElement, mux: MuxClient, roster: SessionObservations | undefined) {
  const doc = root.ownerDocument;
  const region = doc.createElement("section");
  region.className = "rsi-tasks-section";
  const title = doc.createElement("h3");
  title.textContent = t("tasks.workflows");
  region.setAttribute("aria-label", title.textContent);
  const list = doc.createElement("ul");
  list.className = "rsi-file-list";
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  region.append(title, list, notice);
  root.append(region);
  if (!roster) {
    notice.textContent = t("tasks.noWorkflows");
    return () => {};
  }

  const target = roster.target;
  const read = new AbortController();
  const refresh = doc.createElement("button");
  const more = doc.createElement("button");
  for (const button of [refresh, more]) {
    button.type = "button";
    button.className = "rsi-btn";
  }
  refresh.textContent = t("tasks.refresh");
  more.textContent = t("history.more");
  more.hidden = true;
  region.append(refresh, more);
  let next: object | null = null;
  async function load(cursor: object | null) {
    const opener = doc.activeElement;
    region.setAttribute("aria-busy", "true");
    refresh.disabled = more.disabled = true;
    try {
      const {body} = await mux.call<{body: {runs: Run[]; next: object | null}}>(
        `/api/v2/${SESSION_API}/session/list-workflows/2/read`,
        {target, input: {cursor, limit: 16}}, read.signal);
      if (read.signal.aborted) return;
      if (!cursor) list.replaceChildren();
      for (const run of body.runs) {
        const row = doc.createElement("li");
        row.className = "rsi-task-row";
        const status = doc.createElement("small");
        status.textContent = t("tasks." + (run.outcome?.status ?? (run.orphaned ? "orphaned"
          : run.cancelling ? "cancelling" : run.started ? "running" : "queued")));
        row.append(run.phase ?? run.run_id, status);
        list.append(row);
      }
      next = body.next;
      more.hidden = !next;
      notice.textContent = list.childElementCount || next ? "" : t("tasks.noWorkflows");
    } catch (error) {
      if (!read.signal.aborted) notice.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      refresh.disabled = more.disabled = false;
      region.removeAttribute("aria-busy");
      if (!read.signal.aborted && doc.activeElement === doc.body && (opener === more || opener === refresh)) {
        (opener === more && !more.hidden ? more : refresh).focus();
      }
    }
  }
  refresh.onclick = () => void load(null);
  more.onclick = () => void load(next);
  void load(null);
  const stopJobs = mountBackgroundJobs(root, mux, roster);
  return () => { read.abort(); stopJobs(); };
}
