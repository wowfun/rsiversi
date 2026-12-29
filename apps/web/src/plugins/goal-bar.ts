import { setDotState, stateDot } from "../primitives/state-dot.ts";
import { t } from "../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { randomHex, type MuxClient } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { ProjectedGoal, SessionObservations } from "../models/session-observations.ts";
import { SESSION_API, readCommandReceipt, uncertainCommandOutcome, type CommandRevisionWire } from "../models/session-store.ts";

type GoalAction = {action:"edit"; id:string; objective:string; max_rounds?:number}
  | {action:"create"; id:string; objective:string; constraints:string; max_rounds?:number}
  | {action:"clear" | "pause" | "resume"; id:string};
type Request = {request_id:string; expected_revision:CommandRevisionWire; action:GoalAction};
type Activation = {available:boolean; armed:boolean};

export function createGoalBar(doc: Document, mux: MuxClient, slots: SlotRegistry, focusPrompt: () => void) {
  let session: SessionObservations | undefined;
  let projection: ProjectedGoal | null = null;
  let live: Activation | undefined;
  let editor: {id?:string; limit?:number; revision:CommandRevisionWire} | undefined;
  let pending: Request | undefined;
  let uncertain: Request | undefined;
  let view: ReturnType<typeof mount> | undefined;
  let stopProjection: (() => void) | undefined;
  let stopActivation: (() => void) | undefined;

  function mount() {
    const region = doc.createElement("section");
    region.className = "rsi-goal-bar";
    region.dataset.goalBar = "";
    const summary = doc.createElement("div");
    summary.className = "rsi-goal-summary";
    const indicator = stateDot(doc, "idle");
    indicator.setAttribute("aria-hidden","true");
    const phase = doc.createElement("strong");
    const bubble = doc.createElement("div");
    bubble.className = "rsi-goal-command";
    const prefix = doc.createElement("code");
    prefix.textContent = "/goal";
    const objective = doc.createElement("span");
    bubble.append(prefix, " ", objective);
    const reason = doc.createElement("small");
    summary.append(indicator,phase,bubble,reason);
    const fields = doc.createElement("div");
    fields.className = "rsi-goal-fields";
    function field(control: HTMLElement) {
      const label = doc.createElement("label");
      const caption = doc.createTextNode("");
      label.append(caption, control);
      fields.append(label);
      return caption;
    }
    const input = doc.createElement("textarea");
    input.rows = 2;
    const inputLabel = field(input);
    const rounds = doc.createElement("input");
    rounds.type = "number";
    rounds.min = "1";
    rounds.step = "1";
    const roundsLabel = field(rounds);
    const actions = doc.createElement("div");
    actions.className = "rsi-goal-actions";
    const notice = doc.createElement("div");
    notice.setAttribute("role", "status");
    function button(run: () => void, style = "rsi-btn-ghost") {
      const item = doc.createElement("button");
      item.type = "button";
      item.className = "rsi-btn " + style;
      item.onclick = run;
      actions.append(item);
      return item;
    }
    function actionLabel(button: HTMLButtonElement, glyph: WorkbenchIcon, label: string) {
      if (button.title === label) return;
      const caption = doc.createElement("span");
      caption.className = "rsi-sr-only";
      caption.textContent = button.title = label;
      button.replaceChildren(icon(doc,glyph),caption);
    }
    const toggle = button(() => {
      if (projection) void submit({action:live?.armed && projection.value.phase === "active" ? "pause" : "resume",
        id:projection.value.id}, projection.revision);
    });
    const edit = button(() => { if (projection) openEditor(projection.revision); });
    const clear = button(() => { if (projection) void submit({action:"clear",id:projection.value.id}, projection.revision); });
    const save = button(() => {
      if (!editor) return;
      const objective = input.value.trim();
      const limit = rounds.value && rounds.valueAsNumber !== editor.limit ? {max_rounds:rounds.valueAsNumber} : {};
      void submit(editor.id ? {action:"edit",id:editor.id,objective,...limit} :
        {action:"create", id:"goal_"+randomHex(),objective,constraints:"",...limit}, editor.revision);
    }, "rsi-btn-primary");
    const cancel = button(() => {
      editor = undefined;
      notice.textContent = "";
      render();
      if (projection) edit.focus();
      else focusPrompt();
    });
    const retry = button(() => { if (uncertain) void issue(uncertain); });
    region.append(summary, fields, actions, notice);
    const release = slots.register({pluginId:"workbench", id:"goal", slot:"conversation.input.dock", order:0,
      render(container) { container.append(region); }});
    function update() {
      const goal = projection?.value;
      const active = goal?.phase === "active";
      const armed = active && live?.armed === true;
      region.setAttribute("aria-label", t("goal.label"));
      summary.hidden = !goal || Boolean(editor);
      if (goal && !editor) {
        if (!fields.hidden) input.value = rounds.value = "";
        const disarmed = active && live?.available && !live.armed;
        phase.textContent = t(disarmed ? "goal.disarmed" : "goal."+goal.phase);
        setDotState(indicator, goal.phase === "blocked" ? "warning" : active && !disarmed ? "ongoing" : "idle");
        indicator.title = phase.textContent;
        objective.textContent = objective.title = goal.objective;
        reason.textContent = reason.title = goal.phase === "blocked" ? goal.reason ?? "" : "";
        reason.hidden = !reason.textContent;
        const pause = armed || active && !live;
        actionLabel(toggle,pause ? "pause" : "play",t(pause ? "goal.pause" : "goal.resume"));
        actionLabel(edit,"edit-outline",t("goal.edit"));
        actionLabel(clear,"trash",t("goal.clear"));
      }
      fields.hidden = !editor;
      if (editor) {
        inputLabel.data = t("goal.objective");
        roundsLabel.data = t("goal.rounds");
        rounds.placeholder = t("goal.defaultLimit");
        save.textContent = t(editor.id ? "goal.save" : "goal.start");
        cancel.textContent = t("common.cancel");
      }
      if (uncertain) retry.textContent = t("goal.retry");
      toggle.hidden = clear.hidden = edit.hidden = Boolean(editor);
      save.hidden = cancel.hidden = !editor;
      retry.hidden = !uncertain;
      const busy = Boolean(pending || uncertain);
      const capacity = goal && (goal.allocated_rounds < goal.max_rounds || goal.allocated_rounds === goal.max_rounds
        && goal.reservation?.settlement?.type === "continuation_disarmed");
      toggle.disabled = busy || !live?.available || !armed && !capacity;
      clear.disabled = edit.disabled = cancel.disabled = input.readOnly = rounds.readOnly = busy;
      if (editor) save.disabled = busy || !validInput();
      retry.disabled = Boolean(pending);
    }
    function validInput() {
      const limit = rounds.valueAsNumber;
      return Boolean(input.value.trim()) && rounds.validity.valid &&
        (rounds.value ? Number.isSafeInteger(limit) : !editor?.id);
    }
    fields.oninput = () => { save.disabled = !validInput(); };
    fields.onkeydown = event => {
      if (event.isComposing) return;
      if (event.key === "Escape") { event.preventDefault(); cancel.click(); }
      if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); save.click(); }
    };
    return {region, input, rounds, notice, edit, release, update};
  }

  function controls() {
    return view ??= mount();
  }

  function render() {
    if (projection || editor) {
      controls().update();
    } else if (view) {
      if (view.region.contains(doc.activeElement)) focusPrompt();
      view.release();
      view = undefined;
    }
  }
  function openEditor(revision: CommandRevisionWire) {
    if (pending || uncertain) return;
    editor = {id:projection?.value.id, limit:projection?.value.max_rounds, revision};
    const {input, rounds, notice} = controls();
    rounds.value = editor.limit === undefined ? "" : String(editor.limit);
    input.value = projection?.value.objective ?? "";
    notice.textContent = "";
    render();
    input.focus();
  }
  function submit(action: GoalAction, revision: CommandRevisionWire) {
    return issue({request_id:"goal_ctl_"+randomHex(),expected_revision:revision,action});
  }
  async function issue(request: Request) {
    if (!session || pending || !view) return;
    pending = request;
    const target = session.target;
    view.notice.textContent = "";
    render();
    let accepted = false;
    try {
      await mux.call(`/api/v2/${SESSION_API}/session/goal-control/2/mutation`, {target,input:request});
      accepted = true;
    } catch (error) {
      if (pending !== request) return;
      if (uncertainCommandOutcome(error)) {
        uncertain = request;
        accepted = !!await readCommandReceipt(mux, target, request.request_id, "rsi.goal.command");
      } else uncertain = undefined;
      if (pending === request && !accepted) view.notice.textContent = error instanceof Error ? error.message : String(error);
    }
    if (pending !== request) return;
    pending = undefined;
    if (accepted) { editor = undefined; uncertain = undefined; }
    render();
    if (accepted && (request.action.action === "edit" || request.action.action === "create")) {
      if (projection) view.edit.focus();
      else focusPrompt();
    }
  }
  function project() {
    const next = session?.goal.getSnapshot() ?? null;
    const changed = next?.value.id !== projection?.value.id;
    const changingEditor = changed && editor && view?.region.contains(doc.activeElement);
    if (changed) {
      editor = undefined;
      uncertain = pending = undefined;
      if (view) view.notice.textContent = "";
    }
    projection = next;
    if (next && !stopActivation && session) {
      const {notice} = controls();
      stopActivation = mux.subscribe<{body:Activation}>(`/api/v2/${SESSION_API}/session/goal-observe/1/stream`,
        {target:session.target,input:null}, {
          onItem: ({body}) => {
            if (live?.available === body.available && live.armed === body.armed) return;
            live = body;
            render();
          },
          onEnd: () => { live = undefined; render(); },
          onError: error => { live = undefined; notice.textContent = error.message; render(); },
        });
    } else if (!next) { stopActivation?.(); stopActivation = undefined; live = undefined; }
    render();
    if (changingEditor && next) view?.edit.focus();
  }
  function bind(next: SessionObservations | undefined) {
    if (session === next) return;
    stopProjection?.();
    stopActivation?.();
    stopActivation = undefined;
    session = next;
    live = undefined;
    editor = uncertain = pending = undefined;
    if (view) view.notice.textContent = "";
    stopProjection = session?.goal.subscribe(project);
    project();
  }
  return {bind, openEditor, localize:render, dispose:() => bind(undefined)};
}
