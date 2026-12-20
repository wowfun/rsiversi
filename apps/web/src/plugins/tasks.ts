import { t } from "../kernel/i18n.ts";
import type { SessionObservations } from "../models/session-observations.ts";
import { SESSION_API, type WorkbenchController } from "../models/session-store.ts";

interface WorkflowRun {
  run_id: string;
  phase: string | null;
  progress: string | null;
  outcome: { status: "completed" | "cancelled" | "interrupted" | "failed"; message?: string } | null;
  started: boolean;
  orphaned: boolean;
  cancelling: boolean;
}

function workflowStatus(run: WorkflowRun) {
  return t("tasks." + (run.outcome?.status ?? (run.orphaned ? "orphaned"
    : run.cancelling ? "cancelling" : run.started ? "running" : "queued")));
}

export function mountTasks(root: HTMLElement, controller: WorkbenchController, roster: SessionObservations | undefined) {
  const {mux} = controller;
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
      const {body} = await mux.call<{body: {runs: WorkflowRun[]; next: object | null}}>(
        `/api/v2/${SESSION_API}/session/list-workflows/3/read`,
        {target, input: {cursor, limit: 16}}, read.signal);
      if (read.signal.aborted) return;
      if (!cursor) list.replaceChildren();
      for (const run of body.runs) {
        const row = doc.createElement("li");
        row.className = "rsi-task-row";
        const heading = doc.createElement("div");
        const label = doc.createElement("span");
        label.textContent = run.phase ?? run.run_id;
        const status = doc.createElement("small");
        status.textContent = workflowStatus(run);
        heading.append(label, " ", status);
        row.append(heading);
        const detail = [run.progress, run.outcome?.message].filter(Boolean).join(" · ");
        if (detail) {
          const note = doc.createElement("p");
          note.textContent = detail;
          row.append(note);
        }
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
  return () => { read.abort(); };
}
