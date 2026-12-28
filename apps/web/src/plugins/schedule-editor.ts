import type { Reminder, TaskEntry, Timing, ScheduleGroup } from "../models/schedule.ts";
import { t } from "../kernel/i18n.ts";
import { randomHex } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { SCHEDULE_API } from "../kernel/wire-contracts.ts";
import { conversationTitle, workspaceLabels } from "../models/navigation.ts";
import { uncertainCommandOutcome, type CommandInput, type WorkbenchController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { schedulePicker, scheduleWeekdays, localParts } from "./schedule-pickers.ts";

export const workspaceSchedule = `/api/v2/${SCHEDULE_API}/schedule/`;

type Edit = {title?:string; prompt?:string; rule?:Timing; active?:boolean; new_session_interval_secs?:number|null};
type Change = {action:"create";title?:string;prompt:string;rule:Timing;new_session_interval_secs?:number}
  | ({action:"edit";expected:Reminder} & Edit);

export async function reminderCommand(controller: WorkbenchController, target:string, change: Change) {
  const revision = await controller.prepareApplicationCommand(target);
  return {command:"rsi.schedule.change", request_id:"cmd_" + randomHex(), expected_revision:revision, arguments:change};
}

type Fields = ReturnType<typeof defaults>;
type Destination = "linked" | "new" | "new_once";
export type Draft = {
  values:Fields;
  original:Fields;
  entry?:TaskEntry;
  retry?:{target:string; input: CommandInput};
  saving?:boolean;
  failure?:{message:string; checkTasks?:boolean};
};

function defaults(controller: WorkbenchController, entry?:TaskEntry) {
  const state = controller.store.getSnapshot();
  const rule = entry?.rule;
  const timing = rule?.recurrence;
  const start = new Date(rule?.due_ms ?? Date.now() + 3600000);
  const local = localParts(start);
  const target:Destination = entry?.workspace?.target ?? (entry
    ? rule?.new_session_interval_secs ? "new" : "linked"
    : "new_once");
  return {
    title:rule?.title ?? "",
    task:rule?.prompt ?? "",
    target,
    workspace:entry?.workspace?.workspace_id ?? state.activeWorkspaceId ?? state.workspaces[0]?.id ?? "",
    session:entry?.group?.position.session_id ?? state.activeSessionId ?? "",
    frequency:timing?.kind === "every" ? "interval" : timing?.kind === "weekly" && timing.weekdays_mask === 127 ? "daily"
      : timing?.kind ?? "once",
    date:local.date,
    time:timing && "time" in timing ? timing.time : local.time,
    zone:timing && "time_zone" in timing ? timing.time_zone : Intl.DateTimeFormat().resolvedOptions().timeZone,
    mask:timing?.kind === "weekly" ? timing.weekdays_mask : 1 << ((start.getDay() + 6) % 7),
    day:timing?.kind === "monthly" ? timing.day : start.getDate(),
    interval:timing?.kind === "every" ? timing.interval_ms / 60000 : 60,
    gap:rule?.new_session_interval_secs ?? 60,
    expression:timing?.kind === "cron" ? timing.expression : "0 9 * * 1-5",
    rrule:timing?.kind === "rrule" ? timing.rrule : "",
  };
}

function scheduleTiming(fields:Fields):Timing {
  const {time}=fields;
  const time_zone=fields.zone.trim();
  switch (fields.frequency) {
    case "once": return {kind:"at_local",date:fields.date,time,time_zone};
    case "interval": return {kind:"every",interval_ms:Math.round(fields.interval*60000)};
    case "weekly": return {kind:"weekly",time,time_zone,weekdays_mask:fields.mask};
    case "monthly": return {kind:"monthly",time,time_zone,day:fields.day};
    case "rrule": return {kind:"rrule",rrule:fields.rrule.trim()};
    case "cron": return {kind:"cron",expression:fields.expression.trim(),time_zone};
    default: return {kind:"daily",time,time_zone};
  }
}

function changes(previous:Fields, current:Fields): Edit | undefined {
  const title=current.title.trim();
  const kind=current.frequency==="weekly" && current.mask===127 ? "daily" : current.frequency;
  const timingChanged=kind!==previous.frequency || (
    kind==="interval" ? current.interval!==previous.interval :
    kind==="rrule" ? current.rrule.trim()!==previous.rrule :
    current.zone.trim()!==previous.zone || (kind==="cron" ? current.expression.trim()!==previous.expression :
      current.time!==previous.time || kind==="once" && current.date!==previous.date ||
      kind==="weekly" && current.mask!==previous.mask || kind==="monthly" && current.day!==previous.day)
  );
  const deliveryChanged=previous.target!==current.target || current.target==="new" && previous.gap!==current.gap;
  if (title===previous.title && current.task===previous.task && !timingChanged && !deliveryChanged) return;
  const patch:Edit={};
  if (previous.title !== title) patch.title=title;
  if (previous.task !== current.task) patch.prompt=current.task;
  if (timingChanged) patch.rule=scheduleTiming(current);
  if (deliveryChanged) {
    patch.new_session_interval_secs=current.target === "new" ? current.gap : null;
  }
  return patch;
}

export function scheduleEditor(doc:Document,controller:WorkbenchController,source:{
  entry?:TaskEntry;
  draft?:Draft;
  slots:SlotRegistry;
  pages:ScheduleGroup[][];
  pickWorkspace(picked:(id:string)=>void):HTMLDialogElement;
  retain(draft:Draft|undefined):void;
  discard():void;
  checkTasks():void;
  settled(draft:Draft,id?:string):void;
}) {
  const entry=source.draft?.entry ?? source.entry;
  const original=source.draft?.original ?? defaults(controller,entry);
  const initial=source.draft?.values ?? original;
  const linked=entry?.group?.position.session_id;
  const workspace=entry?.workspace;
  const form=doc.createElement("form");
  form.className="rsi-schedule-editor";
  const fields=doc.createElement("fieldset");
  const rows=doc.createElement("div");
  rows.className="rsi-rule-rows";

  function field<K extends "textarea"|"input"|"select">(tag:K,name:string,copy=name,body:HTMLElement=rows) {
    const container = doc.createElement("div");
    container.className=body===rows?"rsi-rule-row":"rsi-rule-field";
    const label=doc.createElement("label");
    const input=doc.createElement(tag);
    input.id="rsi-rule-"+name;
    input.name=name;
    input.required=true;
    input.className=tag==="select"?"rsi-select":"rsi-input";
    label.htmlFor=input.id;
    label.textContent=t("schedule."+copy);
    container.append(label,input);
    body.append(container);
    return input;
  }
  function option(select:HTMLSelectElement,value:string,label:string) {
    const item=doc.createElement("option");
    item.value=value;
    item.textContent=label;
    select.append(item);
    return item;
  }
  function button(action:string, label:string) {
    const control=doc.createElement("button");
    control.type="button";
    control.dataset.action=action;
    control.className="rsi-btn";
    control.textContent=label;
    return control;
  }
  const title=field("input","title","title",fields);
  title.required=!entry || !!entry.rule.title;
  title.value=initial.title;
  if (!title.required) title.placeholder=initial.task.split("\n",1)[0] ?? "";
  const prompt=field("textarea","task","task",fields);
  prompt.rows=5;
  prompt.className="rsi-rule-instruction";
  prompt.value=initial.task;
  fields.append(rows);

  const delivery=field("select","delivery");
  if (!linked) option(delivery,"new_once",t("schedule.new_once"));
  option(delivery,"new",t("schedule.newEach"));
  if (!workspace) option(delivery,"linked",t("schedule.existing"));
  delivery.value=initial.target;
  const destination=entry ? undefined : field("select","destination");
  function loadConversations(destination:HTMLSelectElement) {
    const {sessions}=controller.store.getSnapshot();
    const fixed=source.draft?.retry?.target ?? (source.draft?.saving ? initial.session : undefined);
    if (fixed) {
      const current=sessions.find(item=>item.sessionId===fixed);
      option(destination,fixed,conversationTitle(current?.title || current?.cwd || fixed));
      return;
    }
    const conversations=new Map<string,string>();
    for (const item of sessions) if (!item.archived && !item.draftKind) {
      conversations.set(item.sessionId,item.title || item.cwd);
    }
    for (const page of source.pages) for (const group of page) {
      const id=group.position.session_id;
      if (!group.archived && !conversations.has(id)) conversations.set(id,group.reminders[0]?.rule.title ?? id);
    }
    const selected=conversations.has(initial.session) ? initial.session : "";
    if (!selected) option(destination,"",t("schedule.noSession")).disabled=true;
    for (const [id,label] of conversations) option(destination,id,conversationTitle(label));
    destination.value=selected;
  }

  const workspaceField = linked ? undefined : mountWorkspaceField();
  function mountWorkspaceField() {
    const folder=field("select","workspace");
    const host=doc.createElement("div");
    const controls=doc.createElement("div");
    controls.className="rsi-schedule-destination";
    folder.replaceWith(host);
    const choose=button("schedule-workspace",t("workspace.add"));
    choose.title=t("workspace.add");
    choose.setAttribute("aria-label",choose.title);
    function loadWorkspaces(selected:string) {
      folder.replaceChildren();
      const labels=workspaceLabels(controller.store.getSnapshot().workspaces);
      if (selected && !labels.has(selected)) option(folder,selected,t("schedule.unavailableWorkspace")).disabled=true;
      if (!selected && labels.size) option(folder,"",t("workspace.choose")).disabled=true;
      for (const [id, label] of labels) option(folder,id,label.name);
      folder.value=selected;
      if (folder.length && !choose.firstElementChild) choose.replaceChildren(icon(doc,"folder-plus"));
      if (!folder.length) choose.textContent=choose.title;
    }
    loadWorkspaces(initial.workspace);
    controls.append(folder,choose);
    let picker:HTMLDialogElement|undefined;
    choose.onclick=()=>{
      picker=source.pickWorkspace(id=>{
        folder.value=id;
        folder.dispatchEvent(new Event("input",{bubbles:true}));
      });
      picker.addEventListener("close",()=>{picker=undefined;},{once:true});
    };
    const release=source.slots.mountFactory("workspace.picker",host,valid=>({
      get selectedId(){return folder.value;},
      placeContent(parent:HTMLElement) {if(valid()) parent.append(controls);},
    }),{requiredContent:controls,focusOnRemoval:()=>choose.focus()});
    return {
      folder, row:host.parentElement!,
      refresh(){loadWorkspaces(folder.value);},
      dispose(){release();picker?.close();},
    };
  }

  const gap=field("input","gap");
  gap.type="number"; gap.min="60"; gap.max="604800"; gap.value=String(initial.gap);
  const frequency=field("select","frequency");
  for (const kind of ["once","interval","daily","weekly","weekdays","monthly","cron","rrule"]) option(frequency,kind,t("schedule."+kind));
  frequency.value=initial.frequency==="weekly" && initial.mask===31 ? "weekdays" : initial.frequency;
  const date=field("input","date","dateOnly");
  date.value=initial.date;
  schedulePicker(date,"date");
  const interval=field("input","minutes");
  interval.type="number"; interval.min="1"; interval.step="any"; interval.value=String(initial.interval);
  const week=doc.createElement("div");
  week.className="rsi-rule-week";
  week.setAttribute("role","group");
  week.setAttribute("aria-label",t("schedule.week"));
  let mask=initial.mask;
  function loadWeekdays() {
    for (const [n, name] of scheduleWeekdays().names.entries()) {
      const day=button("weekday", name);
      day.setAttribute("aria-pressed",String(!!(mask & 1<<n)));
      day.onclick=()=>{
        mask^=1<<n;
        day.setAttribute("aria-pressed",String(!!(mask & 1<<n)));
        frequency.value=mask===31 ? "weekdays" : "weekly";
        changed();
      };
      week.append(day);
    }
  }
  rows.append(week);
  const monthly=field("input","day");
  monthly.type="number"; monthly.min="1"; monthly.max="31"; monthly.value=String(initial.day);
  const time=field("input","time");
  time.value=initial.time;
  schedulePicker(time,"time");
  const expression=field("input","expression");
  expression.spellcheck=false;
  expression.value=initial.expression;
  const rrule=field("textarea","rrule");
  rrule.rows=4; rrule.spellcheck=false; rrule.value=initial.rrule;
  rrule.placeholder="DTSTART:20270101T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=1MO";
  const zone=field("input","zone");
  zone.value=initial.zone;
  schedulePicker(zone,"zone");

  function show(input: HTMLInputElement|HTMLSelectElement|HTMLTextAreaElement, visible:boolean) {
    input.closest<HTMLElement>(".rsi-rule-row")!.hidden=input.disabled=!visible;
  }
  function reveal() {
    const kind=frequency.value;
    const showDestination=delivery.value==="linked";
    if (destination) {
      if (showDestination && !destination.length) loadConversations(destination);
      show(destination,showDestination);
    }
    if (workspaceField) workspaceField.row.hidden=workspaceField.folder.disabled=showDestination;
    show(gap,delivery.value==="new");
    show(date,kind==="once");
    show(interval,kind==="interval");
    week.hidden=kind!=="weekly" && kind!=="weekdays";
    if (!week.hidden && !week.childElementCount) loadWeekdays();
    show(monthly,kind==="monthly");
    show(time,["once","daily","weekly","weekdays","monthly"].includes(kind));
    show(expression,kind==="cron");
    show(rrule,kind==="rrule");
    show(zone,!time.disabled || !expression.disabled);
  }

  function values():Fields {
    return {
      title:title.value,task:prompt.value,target:delivery.value as Destination,
      session:linked ?? destination?.value ?? "",workspace:workspaceField?.folder.value ?? "",
      frequency:frequency.value==="weekdays" ? "weekly" : frequency.value,date:date.value,time:time.value,zone:zone.value,
      mask,day:monthly.valueAsNumber,interval:interval.valueAsNumber,gap:gap.valueAsNumber,
      expression:expression.value,rrule:rrule.value,
    };
  }
  const notice=doc.createElement("p");
  notice.setAttribute("role","status");
  const actions=doc.createElement("footer");
  actions.className="rsi-schedule-detail-footer";
  const discard=button("discard-reminder",t(entry?"schedule.discard":"common.cancel"));
  const save=button("save-reminder",t("schedule.save"));
  save.classList.add("rsi-btn-primary");
  save.type="submit";
  actions.append(discard,save);
  form.append(fields,notice,actions);
  let draft=source.draft;
  let available=true;
  let check:HTMLButtonElement|undefined;
  if (draft?.failure?.checkTasks) {
    notice.id="rsi-task-save-status";
    notice.tabIndex=-1;
    check=button("check-created-reminder",t("schedule.checkTasks"));
    check.setAttribute("aria-describedby",notice.id);
    check.onclick=source.checkTasks;
    notice.after(check);
  }

  function refresh(current=values()) {
    const busy=!!draft?.saving;
    const retry=draft?.retry;
    const unavailable=current.target!=="linked" && workspaceField?.folder.selectedOptions[0]?.disabled;
    const needsDestination=unavailable && (!workspace || current.workspace!==original.workspace ||
      changes(original,{...current,title:original.title}));
    const message=draft?.failure?.message ?? (draft && !busy && current.workspace && needsDestination
      ? t("schedule.chooseAvailableWorkspace") : "");
    if (notice.textContent!==message) notice.textContent=message;
    if (check) {
      if (draft?.failure?.checkTasks) {
        check.disabled = !available;
        if (available && doc.activeElement === notice) check.focus();
      } else {
        check.remove();
        check=undefined;
      }
    }
    const missing=title.required && !current.title.trim() || !current.task.trim() ||
      (current.target==="linked" ? !current.session : !linked && !current.workspace || !!needsDestination);
    fields.disabled=busy || !!retry;
    const label=t(retry?"tasks.retry":entry?"schedule.saveChanges":"schedule.save");
    if (save.textContent!==label) save.textContent=label;
    discard.disabled=busy || !!entry && !draft;
    save.disabled=discard.disabled || !available || !retry && missing;
  }
  function changed(event?:Event) {
    if (event?.target===frequency && frequency.value==="weekdays") {
      mask=31;
      week.replaceChildren();
    }
    if (event?.target===frequency || event?.target===delivery) reveal();
    const current=values();
    const unchanged=entry && (!workspace || current.workspace===original.workspace) &&
      !changes(original,current);
    draft=unchanged?undefined:{values:current,original,entry};
    source.retain(draft);
    refresh(current);
  }
  discard.onclick=source.discard;
  form.oninput=changed;
  form.onkeydown=event=>{if(event.key==="Enter" && event.isComposing) event.preventDefault();};
  form.onsubmit=async event=>{
    event.preventDefault();
    if(!draft || save.disabled) return;
    const submitted=draft;
    const current=submitted.values;
    if(current.frequency==="weekly" && !mask) {
      submitted.failure={message:t("schedule.noWeekdays")};
      refresh(current);
      return;
    }
    submitted.saving=true;
    submitted.failure=undefined;
    refresh(current);
    let id:string|undefined;
    try {
      if (linked || current.target==="linked") {
        const target=linked??current.session;
        const retry=submitted.retry??={target,input:await reminderCommand(controller,target,entry
          ? {action:"edit",expected:entry.rule,...changes(original,current)}
          : {action:"create",title:current.title,prompt:current.task,rule:scheduleTiming(current)})};
        await controller.dispatchSessionCommand(retry.target,retry.input);
      } else {
        const receipt=await controller.mux.call<{id:string}>(workspaceSchedule+"change/1/mutation",workspace
          ? {action:"edit",id:workspace.reminder.id,revision:workspace.revision,
              ...(current.workspace!==workspace.workspace_id && {workspace_id:current.workspace}),
              ...(current.target!==workspace.target && {target:current.target}),patch:changes(original,current)??{}}
          : {action:"create",workspace_id:current.workspace,target:current.target,title:current.title,
              prompt:current.task,rule:scheduleTiming(current),...(current.target==="new" && {new_session_interval_secs:current.gap})});
        id=receipt.id;
      }
    } catch(error) {
      submitted.saving=false;
      const unknown=uncertainCommandOutcome(error);
      if(!unknown) submitted.retry=undefined;
      submitted.failure=unknown && !entry && current.target!=="linked"
        ? {message:t("schedule.createUncertain"),checkTasks:true}
        : {message:error instanceof Error?error.message:String(error)};
    }
    source.settled(submitted,id);
  };
  reveal();
  refresh();
  return {form,focus(){
      const target=check?.disabled ? notice : check ?? (draft?.retry ? save : title);
      target.focus();
    },
    refreshWorkspaces(){if (workspaceField) {workspaceField.refresh();refresh();}},
    setAvailable(allowed:boolean){if (allowed!==available) {available=allowed;refresh();}},
    dispose(){workspaceField?.dispose();form.remove();}};
}
