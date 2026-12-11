import { createStore } from "../kernel/store.ts";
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

type Tail = {base64: string; truncated: boolean};
type Sample = {status: Job["status"]; stdout: Tail; stderr: Tail};
type Row = {node: HTMLLIElement; heading: HTMLElement; name: HTMLElement; state: HTMLElement; job: Job; stop?: HTMLButtonElement};

function live(status: Job["status"]) {
  return status === "running" || status === "stopping";
}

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
  const renderTail = (tail: Tail) => stripTerminalAnsiChunk("", decoder.decode(decodeBase64Strict(tail.base64))).visible;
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

type Roster = {active: Job[]; finished: Job[]; error?: string};
export function observeSessionJobs(mux: MuxClient, target: string) {
  const state = createStore<Roster | null>(null);
  let stop: (() => void) | undefined;
  const failed = (error: string) => state.setState({active: [], finished: [], error});
  function connect() {
    stop?.();
    state.setState(null);
    try {
      stop = mux.subscribe<{source: string; stopped?: boolean; body: Job[]}>(
        `/api/v2/${SESSION_API}/session/surface-observe/4/stream`,
        {target, input:{sources: 1 << 5, cursor:{control_seq:0, fact_seq:0}}},
        {
          onItem: frame => {
            if (frame.stopped || frame.source !== "background_jobs") return failed(t("tasks.jobsStopped"));
            const active: Job[] = [], finished: Job[] = [];
            for (const job of frame.body) (live(job.status) ? active : finished).push(job);
            active.sort((a, b) => b.started_ms - a.started_ms);
            finished.sort((a, b) => (b.finished_ms ?? b.started_ms) - (a.finished_ms ?? a.started_ms));
            state.setState({active, finished});
          },
          onError: error => failed(error.message),
          onEnd: () => { if (!state.getSnapshot()?.error) failed(t("tasks.jobsStopped")); },
        },
      );
    } catch (error) { failed(error instanceof Error ? error.message : String(error)); }
  }
  function disconnect() {
    stop?.();
    stop = undefined;
  }
  return {target, state, retry: connect, dispose: disconnect,
    setAvailable(available: boolean) {
      if (available && !stop) connect();
      else if (!available && stop) { disconnect(); state.setState(null); }
    },
  };
}

export type SessionJobs = ReturnType<typeof observeSessionJobs>;

export function mountBackgroundJobs(root: HTMLElement, mux: MuxClient, roster: SessionJobs) {
  const {target} = roster;
  const reads = new AbortController();
  let canStop: boolean | undefined;
  let checkingOwner = false;
  const doc = root.ownerDocument;
  const region = doc.createElement("section");
  region.className = "rsi-tasks-section";
  region.dataset.section = "background-jobs";
  region.tabIndex = -1;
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
    if (canStop && job.status === "running" && job.origin) {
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
  root.prepend(region);

  function releaseHidden() {
    for (const [id, row] of mounted) {
      if (region.contains(row.node)) continue;
      if (selected === row) collapse();
      mounted.delete(id);
    }
  }
  function refresh() {
    const snapshot = roster.state.getSnapshot();
    const activeJobs = snapshot?.active ?? [];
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
    if (canStop === undefined && !checkingOwner && activeJobs.some(job => job.status === "running" && job.origin)) {
      checkingOwner = true;
      void mux.call<{body:boolean}>(`/api/v2/${SESSION_API}/session/is-host-owner/1/read`,
        {target, input:null}, reads.signal).then(reply => {
          if (reads.signal.aborted) return;
          canStop = reply.body;
          if (canStop) refresh();
        }).catch(() => {}).finally(() => { checkingOwner = false; });
    }
  }
  retry.onclick = () => { notice.textContent = ""; roster.retry(); };
  const unsubscribe = roster.state.subscribe(refresh);
  refresh();
  return () => { unsubscribe(); reads.abort(); collapse(); };
}
