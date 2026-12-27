import { isActiveJob, type Job, type SessionObservations } from "../models/session-observations.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { decodeBase64Strict } from "../kernel/base64.ts";
import { activityStatusIcon, ACTIVE_ROW_LIMIT, createPanelDetails } from "../features/conversation/panel-activity.ts";
import { durationLabel } from "../primitives/duration.ts";
import { icon } from "../primitives/icon.ts";
import { createTerminalBlock } from "../primitives/terminal-block.ts";
import { SESSION_API } from "../models/session-store.ts";

type Tail = { base64: string; truncated: boolean };
type Sample = { status: Job["status"]; stdout: Tail; stderr: Tail };
type Row = {
  node: HTMLLIElement;
  heading: HTMLElement;
  dot: HTMLElement;
  name: HTMLElement;
  state: HTMLElement;
  elapsed: HTMLElement;
  job: Job;
  stop?: HTMLButtonElement;
};

function openOutput(row: Row, mux: MuxClient, target: string) {
  const doc = row.node.ownerDocument;
  const panel = doc.createElement("div");
  panel.className = "rsi-job-output";
  panel.dataset.jobOutputPanel = row.job.id;
  const notice = doc.createElement("p");
  notice.className = "rsi-job-notice";
  notice.setAttribute("role", "status");
  const terminal = createTerminalBlock(doc, {
    command: row.job.name,
    output: "",
    running: isActiveJob(row.job.status),
    copyText: row.job.name,
    runStateDot: false,
  });
  panel.append(notice, terminal.element);
  row.node.append(panel);
  row.heading.setAttribute("aria-expanded", "true");
  const decoder = new TextDecoder();
  const renderTail = (tail: Tail) => decoder.decode(decodeBase64Strict(tail.base64));
  let settled = false;
  let stop: (() => void) | undefined;
  try {
    stop = mux.subscribe<{ target: string; body: Sample }>(
      `/api/v2/${SESSION_API}/session/background-job-output/1/stream`,
      { target, input: { id: row.job.id, origin: row.job.origin } },
      {
        onItem: ({ target: binding, body }) => {
          if (binding !== target) {
            throw new Error(t("tasks.outputStopped"));
          }
          const stdout = renderTail(body.stdout);
          const stderr = renderTail(body.stderr);
          let combined = stdout;
          if (stdout && stderr && !stdout.endsWith("\n")) combined += "\n";
          combined += stderr;
          settled = !isActiveJob(body.status);
          terminal.update({ output: combined, running: !settled });
          notice.textContent = body.stdout.truncated || body.stderr.truncated ? t("tasks.outputGap") : "";
        },
        onEnd: () => {
          if (!settled) notice.textContent = t("tasks.outputStopped");
        },
        onError: error => {
          notice.textContent = error.message;
        },
      },
    );
  } catch (error) {
    notice.textContent = error instanceof Error ? error.message : String(error);
  }
  return () => {
    stop?.();
    terminal.dispose();
    panel.remove();
    row.heading.setAttribute("aria-expanded", "false");
  };
}

export function createBackgroundJobs(doc: Document, mux: MuxClient, roster: SessionObservations) {
  const { target } = roster;
  const region = doc.createElement("section");
  region.className = "rsi-tasks-section";
  region.dataset.section = "background-jobs";
  region.tabIndex = -1;
  const title = doc.createElement("h3");
  const titleText = doc.createTextNode(t("tasks.jobs"));
  const countBadge = doc.createElement("span");
  countBadge.className = "rsi-tasks-count";
  countBadge.hidden = true;
  title.append(titleText, countBadge);
  region.setAttribute("aria-label", t("tasks.jobs"));
  const active = doc.createElement("div");
  const finished = doc.createElement("details");
  finished.hidden = true;
  const summary = doc.createElement("summary");
  finished.append(summary);
  const mounted = new Map<string, Row>();
  const hover = createPanelDetails(doc, "job");
  let armed: HTMLButtonElement | undefined;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  function disarm() {
    if (!armed) return;
    clearTimeout(expiry);
    armed.removeAttribute("aria-description");
    delete armed.dataset.armed;
    armed.replaceChildren(icon(doc, "stop"));
    armed = undefined;
  }
  function release(row: Row) {
    if (selected === row) collapse();
    if (armed === row.stop) disarm();
    hover.close(row.heading);
  }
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
        release(row);
        row.node.remove();
      }
      const node = doc.createElement("li");
      node.className = "rsi-task-row";
      const heading = doc.createElement(observable ? "button" : "div");
      heading.className = "rsi-job-heading";
      const dot = doc.createElement("span");
      dot.className = "rsi-job-status-dot";
      dot.setAttribute("aria-hidden", "true");
      const name = doc.createElement("span");
      name.className = "rsi-job-name";
      const state = doc.createElement("small");
      state.className = "rsi-sr-only";
      const elapsed = doc.createElement("time");
      heading.append(dot, name, state, elapsed);
      node.append(heading);
      const created: Row = { node, heading, dot, name, state, elapsed, job };
      hover.bind(heading, card => {
        const title = doc.createElement("strong");
        title.textContent = created.job.description ?? created.job.name;
        card.append(title);
        if (created.job.description) {
          const command = doc.createElement("code");
          command.textContent = created.job.name;
          card.append(command);
        }
        const status = doc.createElement("small");
        status.textContent = t("tasks." + created.job.status) + " · " + created.elapsed.textContent;
        card.append(status);
      });
      if (heading instanceof HTMLButtonElement) {
        heading.type = "button";
        heading.setAttribute("aria-expanded", "false");
        const chevron = doc.createElement("span");
        chevron.className = "rsi-job-chevron";
        chevron.setAttribute("aria-hidden", "true");
        chevron.append(icon(doc, "chevron-down"));
        node.append(chevron);
        heading.onclick = () => {
          hover.close();
          const closing = selected === created;
          collapse();
          if (!closing) {
            selected = created;
            closeOutput = openOutput(created, mux, target);
          }
        };
      } else heading.tabIndex = 0;
      mounted.set(job.id, created);
      row = created;
    }
    if (row.job.description !== job.description || row.job.name !== job.name || row.job.status !== job.status) {
      hover.close(row.heading);
    }
    row.job = job;
    if (row.dot.dataset.status !== job.status) {
      row.dot.dataset.status = job.status;
      row.dot.replaceChildren(activityStatusIcon(doc, job.status === "stopping" ? "waiting" :
        job.status === "completed" ? "done" : job.status === "outcome_unknown" ? "attention" :
        job.status === "cancelled" ? "canceled" : job.status));
    }
    const name = job.description ?? job.name;
    if (row.name.textContent !== name) row.name.textContent = name;
    if (job.finished_ms !== null) showElapsed(row, job.finished_ms);
    const status = t(`tasks.${job.status}`);
    if (row.state.textContent !== status) row.state.textContent = status;
    if (roster.owner.getSnapshot() && job.status === "running" && job.origin) {
      if (!row.stop) {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-btn rsi-job-stop";
        button.append(icon(doc, "stop"));
        button.onblur = disarm;
        button.onkeydown = event => {
          if (event.key !== "Escape" || armed !== button) return;
          event.stopPropagation();
          disarm();
        };
        button.onpointerleave = event => {
          if (event.pointerType !== "touch" && armed === button) disarm();
        };
        button.onclick = async event => {
          if (armed !== button) {
            disarm();
            armed = button;
            button.dataset.armed = "";
            button.textContent = t("tasks.stopJob");
            button.setAttribute("aria-description", t("tasks.confirmStop"));
            if (event.pointerType === "touch") expiry = setTimeout(disarm, 4000);
            return;
          }
          disarm();
          button.disabled = true;
          notice.textContent = "";
          try {
            await mux.call(`/api/v2/${SESSION_API}/session/job-kill/1/mutation`, {
              target,
              input: { id: job.id, origin: job.origin },
            });
          } catch (error) {
            if (!region.contains(button)) return;
            notice.textContent = error instanceof Error ? error.message : String(error);
            button.disabled = false;
          }
        };
        row.node.insertBefore(button, row.heading.nextSibling);
        row.stop = button;
      }
      row.stop.title = t("tasks.stopJob");
      row.stop.setAttribute("aria-label", t("tasks.stopNamedJob", { name }));
    } else if (row.stop) {
      if (armed === row.stop) disarm();
      const focused = doc.activeElement === row.stop;
      row.stop.remove();
      row.stop = undefined;
      if (focused) (row.heading instanceof HTMLButtonElement ? row.heading : region).focus();
    }
    return row.node;
  }
  let folded: boolean | undefined;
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
      const limit = folded === undefined ? 5 : ACTIVE_ROW_LIMIT;
      const folds = folded === undefined ? rows.length > 6 : folded && rows.length > limit;
      more.hidden = !visible || !folds;
      const end = !visible ? 0 : folds && !expanded ? limit : rows.length;
      for (let index = 0; index < end; index++) {
        const row = jobRow(rows[index]!);
        const current = list.children.item(index);
        if (current !== row) list.insertBefore(row, current);
      }
      while (list.children.length > end) list.lastElementChild!.remove();
      if (folds) {
        more.textContent = expanded ? t("tasks.lessJobs") : t("tasks.moreJobs", { count: rows.length - limit });
        more.setAttribute("aria-expanded", String(expanded));
      }
    }
    more.onclick = () => {
      expanded = !expanded;
      render();
      releaseHidden();
    };
    if (parent === finished) {
      finished.addEventListener("toggle", () => {
        render();
        releaseHidden();
      });
    }
    return (next: Job[]) => {
      rows = next;
      render();
    };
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
  function showElapsed({ job, elapsed }: Row, now: number) {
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
      release(row);
      mounted.delete(id);
    }
    syncClock();
  }
  function refresh() {
    const snapshot = roster.jobs.getSnapshot();
    const activeJobs = snapshot?.active ?? [];
    const jobsTitle = t("tasks.jobs");
    if (titleText.data !== jobsTitle) {
      titleText.data = jobsTitle;
      region.setAttribute("aria-label", jobsTitle);
      retry.textContent = t("tasks.retry");
    }
    const countText = activeJobs.length ? String(activeJobs.length) : "";
    if (countBadge.textContent !== countText) {
      countBadge.textContent = countText;
      countBadge.hidden = !countText;
    }
    const settled = snapshot?.finished ?? [];
    const firstFinished = finished.hidden;
    finished.hidden = !settled.length;
    if (firstFinished && settled.length) finished.open = !activeJobs.length;
    summary.textContent = t("tasks.finishedJobs", { count: settled.length });
    setActive(activeJobs);
    setFinished(settled);
    releaseHidden();
    region.hidden = !snapshot?.error && !activeJobs.length && !settled.length;
    region.setAttribute("aria-busy", String(snapshot === null));
    retry.hidden = !snapshot?.error;
    if (snapshot?.error) notice.textContent = snapshot.error;
    if (activeJobs.some(job => job.status === "running" && job.origin)) roster.requestOwner();
  }
  retry.onclick = () => {
    notice.textContent = "";
    roster.retry();
  };
  const unsubscribeOwner = roster.owner.subscribe(refresh);
  return {
    region,
    target,
    refresh,
    fold(next?: boolean) {
      if (folded === next) return;
      folded = next;
      if (folded) finished.open = false;
      refresh();
    },
    dispose() {
      disarm();
      hover.close();
      unsubscribeOwner();
      collapse();
      clearInterval(timer);
      doc.removeEventListener("visibilitychange", syncClock);
      region.remove();
    },
  };
}
