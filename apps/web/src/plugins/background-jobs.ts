import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { SESSION_API } from "../models/session-store.ts";

interface Job {
  name: string;
  status: "running" | "stopping" | "completed" | "failed" | "outcome_unknown" | "cancelled";
  started_ms: number;
  finished_ms: number | null;
}

export function mountBackgroundJobs(root: HTMLElement, mux: MuxClient, target: {session_id: string; header_key: string}) {
  const doc = root.ownerDocument;
  const region = doc.createElement("section");
  region.className = "rsi-tasks-section";
  region.dataset.section = "background-jobs";
  const title = doc.createElement("h3");
  title.textContent = t("tasks.jobs");
  region.setAttribute("aria-label", title.textContent);
  const active = doc.createElement("div");
  const finished = doc.createElement("details");
  const summary = doc.createElement("summary");
  finished.append(summary);
  function group(parent: HTMLElement) {
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const more = doc.createElement("button");
    more.type = "button";
    more.className = "rsi-btn";
    parent.append(list, more);
    let expanded = false;
    let rows: Job[] = [];
    function render() {
      list.replaceChildren();
      const visible = parent !== finished || finished.open;
      const folds = rows.length > 6;
      more.hidden = !visible || !folds;
      if (!visible) return;
      const end = folds && !expanded ? 5 : rows.length;
      for (const job of rows.slice(0, end)) {
        const row = doc.createElement("li");
        row.className = "rsi-task-row";
        const status = doc.createElement("small");
        status.textContent = t(`tasks.${job.status}`);
        row.append(job.name, status);
        list.append(row);
      }
      if (folds) {
        more.textContent = expanded ? t("tasks.lessJobs") : t("tasks.moreJobs", {count: rows.length - 5});
        more.setAttribute("aria-expanded", String(expanded));
      }
    }
    more.onclick = () => { expanded = !expanded; render(); };
    if (parent === finished) finished.addEventListener("toggle", render);
    return (next: Job[]) => { rows = next; render(); };
  }
  const setActive = group(active);
  const setFinished = group(finished);
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const retry = doc.createElement("button");
  retry.type = "button";
  retry.className = "rsi-btn";
  retry.textContent = t("tasks.retry");
  region.append(title, active, finished, notice, retry);
  root.prepend(region);

  let stop: (() => void) | undefined;
  function render(rows: Job[]) {
    const firstFinished = finished.hidden;
    rows.sort((a, b) => (b.finished_ms ?? b.started_ms) - (a.finished_ms ?? a.started_ms));
    const live: Job[] = [];
    const settled: Job[] = [];
    for (const job of rows) {
      (job.status === "running" || job.status === "stopping" ? live : settled).push(job);
    }
    finished.hidden = !settled.length;
    if (firstFinished && settled.length) finished.open = !live.length;
    summary.textContent = t("tasks.finishedJobs", {count: settled.length});
    setActive(live);
    setFinished(settled);
    region.hidden = !rows.length;
    region.removeAttribute("aria-busy");
  }
  function failed(message: string) {
    render([]);
    region.hidden = false;
    notice.textContent = message;
    retry.hidden = false;
  }
  function connect() {
    stop?.();
    region.hidden = finished.hidden = retry.hidden = true;
    region.setAttribute("aria-busy", "true");
    notice.textContent = "";
    try {
      // BackgroundJobs is bit 5 in the Session surface view.
      stop = mux.subscribe<{ source: string; stopped?: boolean; body: Job[] }>(
        `/api/v2/${SESSION_API}/session/surface-observe/3/stream`,
        {target, input:{sources: 1 << 5, cursor:{control_seq:0, fact_seq:0}}},
        {
          onItem: frame => {
            if (frame.stopped || frame.source !== "background_jobs") failed(t("tasks.jobsStopped"));
            else render(frame.body);
          },
          onError: error => failed(error.message),
          onEnd: () => { if (retry.hidden) failed(t("tasks.jobsStopped")); },
        },
      );
    } catch (error) { failed(error instanceof Error ? error.message : String(error)); }
  }
  retry.onclick = connect;
  connect();
  return () => stop?.();
}
