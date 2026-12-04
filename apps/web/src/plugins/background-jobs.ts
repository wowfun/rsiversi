import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { decodeBase64Strict } from "../models/model-live.ts";
import { SESSION_API, stripTerminalAnsiChunk } from "../models/session-store.ts";

interface Job {
  id: string;
  origin: string | null;
  name: string;
  status: "running" | "stopping" | "completed" | "failed" | "outcome_unknown" | "cancelled";
  started_ms: number;
  finished_ms: number | null;
  output_retained: boolean;
}

type Target = {session_id: string; header_key: string};
type Tail = {base64: string; truncated: boolean};
type Sample = {status: Job["status"]; stdout: Tail; stderr: Tail};
type Row = {node: HTMLLIElement; heading: HTMLElement; name: HTMLElement; state: HTMLElement; job: Job};

function live(status: Job["status"]) {
  return status === "running" || status === "stopping";
}

function openOutput(row: Row, mux: MuxClient, target: Target) {
  const doc = row.node.ownerDocument;
  const panel = doc.createElement("div");
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  notice.textContent = t("tasks.waitingOutput");
  const text = doc.createElement("pre");
  panel.className = "rsi-job-output";
  panel.append(notice, text);
  row.node.append(panel);
  row.heading.setAttribute("aria-expanded", "true");
  const decoder = new TextDecoder();
  const renderTail = (tail: Tail) => stripTerminalAnsiChunk("", decoder.decode(decodeBase64Strict(tail.base64))).visible;
  let terminal = false;
  let stop: (() => void) | undefined;
  try {
    stop = mux.subscribe<{target: Target; body: Sample}>(
      `/api/v2/${SESSION_API}/session/background-job-output/1/stream`,
      {target, input:{id:row.job.id, origin:row.job.origin}},
      {
        onItem: ({target: binding, body}) => {
          if (binding.session_id !== target.session_id || binding.header_key !== target.header_key) {
            throw new Error(t("tasks.outputStopped"));
          }
          const stdout = renderTail(body.stdout);
          const stderr = renderTail(body.stderr);
          text.textContent = stdout && stderr && !stdout.endsWith("\n") ? stdout + "\n" + stderr : stdout + stderr;
          terminal = !live(body.status);
          notice.textContent = body.stdout.truncated || body.stderr.truncated ? t("tasks.outputGap") :
            text.textContent ? "" : t(terminal ? "tasks.emptyOutput" : "tasks.waitingOutput");
        },
        onEnd: () => { if (!terminal) notice.textContent = t("tasks.outputStopped"); },
        onError: error => { notice.textContent = error.message; },
      },
    );
  } catch (error) { notice.textContent = error instanceof Error ? error.message : String(error); }
  return () => {
    stop?.();
    panel.remove();
    row.heading.setAttribute("aria-expanded", "false");
  };
}

export function mountBackgroundJobs(root: HTMLElement, mux: MuxClient, target: Target) {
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
  const mounted = new Map<string, Row>();
  let selected: Row | undefined;
  let closeOutput: (() => void) | undefined;
  function collapse() {
    closeOutput?.();
    selected = undefined;
    closeOutput = undefined;
  }
  function jobRow(job: Job) {
    const observable = Boolean(job.origin) && (live(job.status) || job.output_retained);
    let row = mounted.get(job.id);
    if (!row || row.job.origin !== job.origin || (row.heading.tagName === "BUTTON") !== observable) {
      if (row) {
        if (selected === row) collapse();
        row.node.remove();
      }
      const node = doc.createElement("li");
      node.className = "rsi-task-row";
      const heading = doc.createElement(observable ? "button" : "div");
      heading.className = "rsi-job-heading";
      const name = doc.createElement("span");
      const state = doc.createElement("small");
      heading.append(name, state);
      node.append(heading);
      const created = {node, heading, name, state, job};
      if (heading instanceof HTMLButtonElement) {
        heading.type = "button";
        heading.setAttribute("aria-expanded", "false");
        heading.onclick = () => {
          const closing = selected === created;
          collapse();
          if (!closing) {
            selected = created;
            closeOutput = openOutput(created, mux, target);
          }
        };
      }
      mounted.set(job.id, created);
      row = created;
    }
    row.job = job;
    if (row.name.textContent !== job.name) row.name.textContent = job.name;
    const status = t(`tasks.${job.status}`);
    if (row.state.textContent !== status) row.state.textContent = status;
    return row.node;
  }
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
      const visible = parent !== finished || finished.open;
      const folds = rows.length > 6;
      more.hidden = !visible || !folds;
      const end = !visible ? 0 : folds && !expanded ? 5 : rows.length;
      for (let index = 0; index < end; index++) {
        const row = jobRow(rows[index]!);
        const current = list.children.item(index);
        if (current !== row) list.insertBefore(row, current);
      }
      while (list.children.length > end) list.lastElementChild!.remove();
      if (folds) {
        more.textContent = expanded ? t("tasks.lessJobs") : t("tasks.moreJobs", {count: rows.length - 5});
        more.setAttribute("aria-expanded", String(expanded));
      }
    }
    more.onclick = () => { expanded = !expanded; render(); releaseHidden(); };
    if (parent === finished) finished.addEventListener("toggle", () => { render(); releaseHidden(); });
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
  function releaseHidden() {
    for (const [id, row] of mounted) {
      if (region.contains(row.node)) continue;
      if (selected === row) collapse();
      mounted.delete(id);
    }
  }
  function render(rows: Job[]) {
    const firstFinished = finished.hidden;
    rows.sort((a, b) => (b.finished_ms ?? b.started_ms) - (a.finished_ms ?? a.started_ms));
    const live: Job[] = [];
    const settled: Job[] = [];
    for (const job of rows) {
      (job.finished_ms === null ? live : settled).push(job);
    }
    finished.hidden = !settled.length;
    if (firstFinished && settled.length) finished.open = !live.length;
    summary.textContent = t("tasks.finishedJobs", {count: settled.length});
    setActive(live);
    setFinished(settled);
    releaseHidden();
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
  return () => { collapse(); stop?.(); };
}
