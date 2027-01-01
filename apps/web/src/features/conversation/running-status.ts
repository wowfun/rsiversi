import { t } from "../../kernel/i18n.ts";
import { hasPendingInteraction, type ModelRequest, type WorkbenchModelState } from "../../models/session-store.ts";
import { durationLabel } from "../../primitives/duration.ts";
import { icon } from "../../primitives/icon.ts";

type Retry = NonNullable<ModelRequest["retry"]>;

export function stopButton(doc: Document) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-composer-icon rsi-stop";
  button.append(icon(doc, "stop"));
  return button;
}

export function syncStopPermission(button: HTMLButtonElement, owner: boolean | null) {
  const label = t("composer.cancel");
  button.setAttribute("aria-label", label);
  button.ariaDisabled = owner === false ? "true" : null;
  button.title = owner === false ? t("composer.stopOwner") : label;
}

export function liveRetry(requests:readonly ModelRequest[]) {
  const latest = requests.at(-1);
  if (!latest) return;
  if (latest.retry) return {request:latest, retry:latest.retry, waiting:true};
  if (latest.settled_seq) return;
  const previous = requests.at(-2);
  if (previous?.retry?.effect_id === latest.effect_id && previous.turn_id === latest.turn_id) {
    return {request:previous, retry:previous.retry, waiting:false};
  }
}

/** One visible clock drives elapsed work and the active retry row. */
export function runningStatus(doc:Document, retryLabel:(id:string) => HTMLElement | undefined) {
  const element = doc.createElement("div");
  element.className = "rsi-chat-running";
  element.hidden = true;
  const status = doc.createElement("span");
  status.setAttribute("role","status");
  const clock = doc.createElement("span");
  clock.setAttribute("aria-hidden","true");
  const elapsed = clock.appendChild(doc.createTextNode(""));
  element.append(icon(doc,"role-sparkle"),status,clock);

  let timer:ReturnType<typeof setInterval> | undefined;
  let started:number | undefined;
  let current:{retry:Retry; title:HTMLElement; original:string; deadline:number; waiting:boolean} | undefined;

  function tick() {
    const now = Date.now();
    if (started !== undefined) {
      const label = durationLabel(Math.max(1,Math.floor((now-started)/1000)));
      if (elapsed.data !== label) elapsed.data = label;
    }
    if (current) {
      const {title,deadline,retry,waiting} = current;
      const seconds = Math.ceil((deadline-now)/1000);
      const label = waiting && seconds > 0 ? t("history.retryCountdown",{number:retry.number,seconds})
        : t("history.retryInFlight",{number:retry.number});
      if (title.textContent !== label) title.textContent = label;
      if (started === undefined && seconds <= 0) stopTimer();
    }
  }

  function stopRetry() {
    if (current) {
      current.title.textContent = current.original;
      current = undefined;
    }
  }

  function stopTimer() {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
  }

  function hide() {
    stopTimer();
    stopRetry();
    if (!element.hidden) element.hidden = true;
  }

  function sync(state:WorkbenchModelState, admitted?:number) {
    const request = state.modelRequests.at(-1);
    const compacting = request?.purpose === "context_compaction" && !request.settled_seq;
    if ((!state.activeSessionRunning && !(compacting && !request.turn_id)) ||
        hasPendingInteraction(state)) return hide();
    if (element.hidden) element.hidden = false;
    const label = t(compacting ? "history.compacting" : "fold.working");
    if (status.textContent !== label) status.textContent = label;
    started = admitted ?? (compacting ? request.timestamp_ms : undefined);
    if (started === undefined && elapsed.data) elapsed.data = "";

    const active = liveRetry(state.modelRequests);
    const entry = active && state.entries.at(-1);
    const title = active && entry?.notice?.kind === "retry" && entry.factSeq === active.request.settled_seq
      ? retryLabel(entry.id) : undefined;
    if (!active || !title) stopRetry();
    else if (current?.retry === active.retry && current.title === title) current.waiting = active.waiting;
    else {
      stopRetry();
      current = {retry:active.retry, title, original:title.textContent, waiting:active.waiting,
        deadline:Date.now() + active.retry.delay_ms};
    }
    if (doc.hidden || !state.connected) return stopTimer();
    tick();
    if (started === undefined && (!current?.waiting || current.deadline <= Date.now())) stopTimer();
    else timer ??= setInterval(tick,1000);
  }

  return {element,sync,hide};
}
