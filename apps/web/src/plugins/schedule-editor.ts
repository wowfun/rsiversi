import { t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";
import { randomHex } from "../kernel/mux-client.ts";
import { uncertainCommandOutcome, type CommandInput, type WorkbenchController } from "../models/session-store.ts";

export type ReminderDelivery = {
  message_id: string;
  occurrence_ms: number;
  delivered_ms: number;
  available_ms: number;
  lifetime_round?: number;
  target_session_id?: string;
};

export type Reminder = {
  id: string;
  prompt: string;
  active: boolean;
  consumed: boolean;
  last_delivery?: ReminderDelivery | null;
  new_session_interval_secs?: number;
  due_ms: number;
  recurrence: {kind: "once"} | {kind: "every"; interval_ms: number} |
    {kind: "cron"; expression: string; time_zone: string};
};

export type ScheduleGroup = {position: {session_id: string}; archived: boolean; exhausted: boolean;
  reminders: {rule: Reminder; executing: boolean}[]};

type Timing = {kind:"at"; at_ms:number} | {kind:"every"; interval_ms:number} |
  {kind:"cron"; expression:string; time_zone:string};
type Change = {action:"create"; prompt:string; rule:Timing; new_session_interval_secs?:number}
  | {action:"edit"; expected:Reminder; prompt?:string; rule?:Timing; active?:boolean; new_session_interval_secs?:number | null};

export async function reminderCommand(
  controller: WorkbenchController,
  target: string,
  change: Change,
  workspace?: string,
  preparedRevision?: Promise<Awaited<ReturnType<WorkbenchController["prepareApplicationCommand"]>>>,
) {
  const revision = await (preparedRevision ?? controller.prepareApplicationCommand(target, workspace));
  return {command:"rsi.schedule.change", request_id:"cmd_" + randomHex(), expected_revision:revision, arguments:change};
}

function localDate(time: number) {
  const date = new Date(time);
  return Number.isFinite(date.getTime()) ? new Date(time - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16) : "";
}

type EditorTarget = {session: string; rule: Reminder} | {
  pages: ScheduleGroup[][];
  slots: SlotRegistry;
  pickWorkspace(picked: (id: string) => void): HTMLDialogElement;
  created(): void;
};

export function openScheduleEditor(root: HTMLElement, controller: WorkbenchController, source: EditorTarget) {
  const expected = "rule" in source ? source.rule : undefined;
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-schedule-editor";
  dialog.setAttribute("aria-labelledby", "rsi-reminder-title");
  const form = doc.createElement("form");
  const heading = doc.createElement("h2");
  heading.id = "rsi-reminder-title";
  heading.textContent = t(expected ? "schedule.edit" : "schedule.new");
  const fields = doc.createElement("fieldset");

  function field<K extends "textarea" | "input" | "select">(tag: K, key: string) {
    const label = doc.createElement("label");
    const input = doc.createElement(tag);
    input.className = tag === "select" ? "rsi-select" : "rsi-input";
    input.name = key;
    input.required = true;
    label.append(t("schedule." + key), input);
    fields.append(label);
    return input;
  }
  function option(select: HTMLSelectElement, value: string, label: string) {
    const item = doc.createElement("option");
    item.value = value;
    item.textContent = label;
    select.append(item);
    return item;
  }
  const prompt = field("textarea", "task");
  prompt.autofocus = true;
  prompt.rows = 4;
  prompt.value = expected?.prompt ?? "";
  let destination: HTMLSelectElement | undefined;
  let addDirectory: HTMLButtonElement | undefined;
  if ("pages" in source) {
    const select = field("select", "destination");
    destination = select;
    const state = controller.store.getSnapshot();
    const linkedConversations = new Map<string, string>();
    for (const page of source.pages) for (const group of page) {
      if (!group.archived) linkedConversations.set(group.position.session_id, group.reminders[0]!.rule.prompt);
    }
    const addWorkspace = (id: string, name: string) => {
      const item = option(select, id, t("schedule.newIn", {workspace: name}));
      item.dataset.workspace = id;
      return item;
    };
    for (const workspace of state.workspaces) {
      addWorkspace(workspace.id, workspace.name).selected = workspace.id === state.activeWorkspaceId;
    }
    for (const item of state.sessions) {
      if (item.archived || item.draftKind) continue;
      const session = option(select, item.sessionId, item.title || linkedConversations.get(item.sessionId) || item.cwd);
      if (item.sessionId === state.activeSessionId) session.selected = true;
      linkedConversations.delete(item.sessionId);
    }
    for (const [id, title] of linkedConversations) option(select, id, title);
    const host = doc.createElement("div");
    const controls = doc.createElement("div");
    controls.className = "rsi-schedule-destination";
    const label = select.parentElement!;
    const choose = doc.createElement("button");
    addDirectory = choose;
    choose.type = "button";
    choose.className = "rsi-btn";
    choose.title = t("workspace.add");
    choose.setAttribute("aria-label", choose.title);
    choose.dataset.action = "schedule-workspace";
    function showDestination() {
      label.hidden = select.disabled = !select.length;
      choose.replaceChildren(label.hidden ? choose.title : icon(doc, "folder-plus"));
    }
    showDestination();
    controls.append(label, choose);
    fields.append(host);
    let picker: HTMLDialogElement | undefined;
    choose.onclick = () => {
      picker = source.pickWorkspace(id => {
        select.value = id;
        if (select.selectedIndex < 0) {
          const workspace = controller.store.getSnapshot().workspaces.find(item => item.id === id)!;
          addWorkspace(id, workspace.name).selected = true;
          if (label.hidden) showDestination();
        }
        select.dispatchEvent(new Event("input", {bubbles:true}));
      });
      picker.addEventListener("close", () => { picker = undefined; }, {once:true});
    };
    const release = source.slots.mountFactory("workspace.picker", host, valid => ({
      get selectedId() { return select.selectedOptions[0]?.dataset.workspace; },
      placeContent(parent: HTMLElement) { if (valid()) parent.append(controls); },
    }), {requiredContent:controls, focusOnRemoval:() => choose.focus()});
    dialog.addEventListener("close", () => {
      release();
      picker?.close();
    }, {once:true});
  }
  const delivery = field("select", "delivery");
  option(delivery, "linked", t("schedule.linked"));
  option(delivery, "fresh", t("schedule.fresh"));
  const gap = field("input", "gap");
  gap.type = "number";
  gap.min = "60";
  gap.max = "604800";
  gap.value = String(expected?.new_session_interval_secs ?? 60);
  delivery.value = expected?.new_session_interval_secs ? "fresh" : "linked";
  const freshInterval = () => delivery.value === "fresh" ? gap.valueAsNumber : undefined;
  const cadence = field("select", "frequency");
  for (const value of ["once", "interval", "daily", "weekdays", "cron"]) option(cadence, value, t("schedule." + value));
  const once = field("input", "date");
  once.type = "datetime-local";
  const interval = field("input", "minutes");
  interval.type = "number";
  interval.min = "1";
  interval.step = "any";
  const time = field("input", "time");
  time.type = "time";
  const expression = field("input", "expression");
  const zone = field("input", "zone");
  zone.spellcheck = expression.spellcheck = false;
  const recurrence = expected?.recurrence;
  const calendar = recurrence?.kind === "cron" ? recurrence : null;
  const simple = calendar && /^(\d{1,2}) (\d{1,2}) \* \* (\*|1-5)$/.exec(calendar.expression);
  cadence.value = calendar ? simple ? simple[3] === "*" ? "daily" : "weekdays" : "cron"
    : recurrence?.kind === "every" ? "interval" : "once";
  once.value = localDate(recurrence?.kind === "once" ? expected!.due_ms : Date.now() + 3600000);
  interval.value = String(recurrence?.kind === "every" ? recurrence.interval_ms / 60000 : 60);
  time.value = simple ? simple[2]!.padStart(2, "0") + ":" + simple[1]!.padStart(2, "0") : "09:00";
  expression.value = calendar?.expression ?? "0 9 * * 1-5";
  zone.value = calendar?.time_zone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;

  function timing(): Timing {
    switch (cadence.value) {
      case "once": return {kind:"at", at_ms:new Date(once.value).getTime()};
      case "interval": return {kind:"every", interval_ms:Math.round(interval.valueAsNumber * 60000)};
      default: {
        const [hour, minute] = time.value.split(":").map(Number);
        const cron = cadence.value === "cron" ? expression.value.trim()
          : minute + " " + hour + " * * " + (cadence.value === "daily" ? "*" : "1-5");
        return {kind:"cron", expression:cron, time_zone:zone.value.trim()};
      }
    }
  }
  const initial = timing();
  function changed(rule: Timing) {
    switch (rule.kind) {
      case "at": return initial.kind !== "at" || rule.at_ms !== initial.at_ms;
      case "every": return initial.kind !== "every" || rule.interval_ms !== initial.interval_ms;
      case "cron": return initial.kind !== "cron" || rule.expression !== initial.expression || rule.time_zone !== initial.time_zone;
    }
  }

  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const actions = doc.createElement("footer");
  const cancel = doc.createElement("button");
  cancel.type = "button";
  cancel.className = "rsi-btn";
  cancel.textContent = t("common.cancel");
  cancel.onclick = () => dialog.close();
  const save = doc.createElement("button");
  save.type = "submit";
  save.className = "rsi-btn rsi-btn-primary";
  save.dataset.action = "save-reminder";
  actions.append(cancel, save);
  form.append(heading, fields, notice, actions);
  dialog.append(form);
  root.append(dialog);

  let busy = false;
  let available = true;
  let target = "session" in source ? source.session : "";
  let workspace: string | undefined;
  let retry: CommandInput | undefined;
  let preparedRevision:
    | {target: string; promise: Promise<Awaited<ReturnType<WorkbenchController["prepareApplicationCommand"]>>>}
    | undefined;

  function warmTargetRevision() {
    if (!("pages" in source)) return;
    const opt = destination?.selectedOptions[0];
    const existingTarget = opt && !opt.dataset.workspace ? opt.value : "";
    if (!existingTarget || preparedRevision?.target === existingTarget) return;
    const promise = controller.prepareApplicationCommand(existingTarget);
    promise.catch(() => {
      if (preparedRevision?.promise === promise) preparedRevision = undefined;
    });
    preparedRevision = {target: existingTarget, promise};
  }
  warmTargetRevision();

  function show(input: HTMLInputElement, visible: boolean) {
    input.parentElement!.hidden = input.disabled = !visible;
  }
  function showSchedule() {
    const value = cadence.value;
    show(gap, delivery.value === "fresh");
    show(once, value === "once");
    show(interval, value === "interval");
    show(time, value === "daily" || value === "weekdays");
    show(expression, value === "cron");
    show(zone, !time.disabled || !expression.disabled);
  }
  function refresh() {
    fields.disabled = busy || !!retry;
    save.textContent = t(retry ? "tasks.retry" : "schedule.save");
    save.disabled = busy || !available || destination?.value === "" || !prompt.value.trim() ||
      (!!expected && prompt.value === expected.prompt && !changed(timing()) &&
        freshInterval() === expected.new_session_interval_secs);
    if (!available) notice.textContent = t("schedule.disconnected");
  }
  if (destination) destination.oninput = () => {
    target = "";
    preparedRevision = undefined;
    warmTargetRevision();
  };
  cadence.oninput = delivery.oninput = showSchedule;
  form.oninput = () => { notice.textContent = ""; refresh(); };
  form.onkeydown = event => {
    if (event.key === "Enter" && event.isComposing) event.preventDefault();
  };
  form.onsubmit = async event => {
    event.preventDefault();
    if (save.disabled) return;
    if (!retry && destination?.selectedOptions[0]?.dataset.workspace &&
        new TextEncoder().encode(prompt.value).length > 2048) {
      notice.textContent = t("schedule.tooLong");
      return;
    }
    busy = true;
    refresh();
    try {
      if (!retry) {
        const rule = timing();
        const seconds = freshInterval();
        const change: Change = expected ? {action:"edit", expected,
          ...(expected.prompt !== prompt.value && {prompt:prompt.value}), ...(changed(rule) && {rule}),
          ...(expected.new_session_interval_secs !== seconds && {new_session_interval_secs:seconds ?? null})}
          : {action:"create", prompt:prompt.value, rule, ...(seconds && {new_session_interval_secs:seconds})};
        if (destination && !target) {
          workspace = destination.selectedOptions[0]!.dataset.workspace;
          target = workspace ? "sess_" + randomHex() : destination.value;
        }
        const prewarmed = !workspace && preparedRevision?.target === target ? preparedRevision.promise : undefined;
        preparedRevision = undefined;
        retry = await reminderCommand(controller, target, change, workspace, prewarmed);
        if (destination && workspace) addDirectory!.disabled = destination.disabled = true;
        workspace = undefined;
      }
      await controller.dispatchSessionCommand(target, retry);
      if (dialog.open) {
        dialog.close();
        if ("created" in source) source.created();
      }
    } catch (error) {
      if (!uncertainCommandOutcome(error)) retry = undefined;
      notice.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      busy = false;
      refresh();
    }
  };
  showSchedule();
  refresh();
  dialog.showModal();
  return {dialog, setAvailable(value: boolean) {
    if (value === available) return;
    available = value;
    refresh();
  }};
}
