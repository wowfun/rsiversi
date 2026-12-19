import { isActiveJob, type Job, type SessionObservations } from "../models/session-observations.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { decodeBase64Strict } from "../kernel/base64.ts";
import { durationLabel } from "../primitives/duration.ts";
import { appendAnsi } from "../primitives/ansi.ts";
import { SESSION_API } from "../models/session-store.ts";

type Tail = {base64: string; truncated: boolean};
type Sample = {status: Job["status"]; stdout: Tail; stderr: Tail};
type Row = {node: HTMLLIElement; heading: HTMLElement; name: HTMLElement; state: HTMLElement; elapsed: HTMLElement; job: Job; stop?: HTMLButtonElement};

function openOutput(row: Row, mux: MuxClient, target: string) {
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
  const renderTail = (tail: Tail) => decoder.decode(decodeBase64Strict(tail.base64));
  let terminal = false;
  let stop: (() => void) | undefined;
  try {
    stop = mux.subscribe<{target: string; body: Sample}>(
      `/api/v2/${SESSION_API}/session/background-job-output/1/stream`,
      {target, input:{id:row.job.id, origin:row.job.origin}},
      {
        onItem: ({target: binding, body}) => {
          if (binding !== target) {
            throw new Error(t("tasks.outputStopped"));
          }
          const stdout = renderTail(body.stdout);
          const stderr = renderTail(body.stderr);
          text.replaceChildren();
          appendAnsi(text, stdout);
          if (text.lastChild && stderr && !text.lastChild.textContent?.endsWith("\n")) text.append("\n");
          appendAnsi(text, stderr);
          terminal = !isActiveJob(body.status);
          notice.textContent = body.stdout.truncated || body.stderr.truncated ? t("tasks.outputGap") :
            text.hasChildNodes() ? "" : t(terminal ? "tasks.emptyOutput" : "tasks.waitingOutput");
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

export function createBackgroundJobs(doc: Document, mux: MuxClient, roster: SessionObservations) {
  const {target} = roster;
  const region = doc.createElement("section");
  region.className = "rsi-tasks-section";
  region.dataset.section = "background-jobs";
  region.tabIndex = -1;
  const title = doc.createElement("h3");
  title.textContent = t("tasks.jobs");
  region.setAttribute("aria-label", title.textContent);
  const active = doc.createElement("div");
  const finished = doc.createElement("details");
  finished.hidden = true;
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
    const observable = Boolean(job.origin) && (isActiveJob(job.status) || job.output_retained);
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
      const elapsed = doc.createElement("time");
      const meta = doc.createElement("div");
      meta.append(state, elapsed);
      heading.append(name, meta);
      node.append(heading);
      const created = {node, heading, name, state, elapsed, job};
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
    if (row.name.textContent !== job.name) row.name.textContent = row.heading.title = job.name;
    if (job.finished_ms !== null) showElapsed(row, job.finished_ms);
    const status = t(`tasks.${job.status}`);
    if (row.state.textContent !== status) row.state.textContent = status;
    if (roster.owner.getSnapshot() && job.status === "running" && job.origin) {
      if (!row.stop) {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-btn rsi-job-stop";
        button.textContent = t("tasks.stopJob");
        button.onclick = async () => {
          button.disabled = true;
          notice.textContent = "";
          try {
            await mux.call(`/api/v2/${SESSION_API}/session/stop-background-job/1/mutation`,
              {target, input:{id:job.id, origin:job.origin}});
          } catch (error) {
            if (!region.contains(button)) return;
            notice.textContent = error instanceof Error ? error.message : String(error);
            button.disabled = false;
          }
        };
        row.node.insertBefore(button, row.heading.nextSibling);
        row.stop = button;
      }
      if (row.stop.textContent !== t("tasks.stopJob")) row.stop.textContent = t("tasks.stopJob");
      row.stop.setAttribute("aria-label", t("tasks.stopNamedJob", {name:job.name}));
    } else if (row.stop) {
      const focused = doc.activeElement === row.stop;
      row.stop.remove();
      row.stop = undefined;
      if (focused) (row.heading instanceof HTMLButtonElement ? row.heading : region).focus();
    }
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
  let timer: ReturnType<typeof setInterval> | undefined;
  function showElapsed({job, elapsed}: Row, now: number) {
    const seconds = Math.max(0, Math.floor((now - job.started_ms) / 1000));
    elapsed.textContent = durationLabel(seconds);
  }
  function tick() {
    const now = Date.now();
    for (const row of mounted.values()) if (row.job.finished_ms === null) showElapsed(row, now);
  }
  function syncClock() {
    if (doc.hidden || !active.firstElementChild?.childElementCount) {
      clearInterval(timer);
      timer = undefined;
    } else {
      tick();
      timer ??= setInterval(tick, 1000);
    }
  }
  doc.addEventListener("visibilitychange", syncClock);

  function releaseHidden() {
    for (const [id, row] of mounted) {
      if (region.contains(row.node)) continue;
      if (selected === row) collapse();
      mounted.delete(id);
    }
    syncClock();
  }
  function refresh() {
    const snapshot = roster.jobs.getSnapshot();
    const activeJobs = snapshot?.active ?? [];
    if (title.textContent !== t("tasks.jobs")) {
      title.textContent = t("tasks.jobs");
      region.setAttribute("aria-label", title.textContent);
      retry.textContent = t("tasks.retry");
    }
    const settled = snapshot?.finished ?? [];
    const firstFinished = finished.hidden;
    finished.hidden = !settled.length;
    if (firstFinished && settled.length) finished.open = !activeJobs.length;
    summary.textContent = t("tasks.finishedJobs", {count: settled.length});
    setActive(activeJobs);
    setFinished(settled);
    releaseHidden();
    region.hidden = !snapshot?.error && !activeJobs.length && !settled.length;
    region.setAttribute("aria-busy", String(snapshot === null));
    retry.hidden = !snapshot?.error;
    if (snapshot?.error) notice.textContent = snapshot.error;
    if (activeJobs.some(job => job.status === "running" && job.origin)) roster.requestOwner();
  }
  retry.onclick = () => { notice.textContent = ""; roster.retry(); };
  const unsubscribeOwner = roster.owner.subscribe(refresh);
  return {region, target, refresh, dispose() {
    unsubscribeOwner();
    collapse();
    clearInterval(timer);
    doc.removeEventListener("visibilitychange", syncClock);
    region.remove();
  }};
}
