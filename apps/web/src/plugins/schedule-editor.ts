import { sameTaskVersion, type Reminder, type TaskEntry, type Timing, type ScheduleGroup } from "../models/schedule.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, randomHex } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { SCHEDULE_API } from "../kernel/wire-contracts.ts";
import { conversationTitle, workspaceLabels } from "../models/navigation.ts";
import { uncertainCommandOutcome, type CommandInput, type WorkbenchController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { schedulePicker, scheduleWeekdays, localParts } from "./schedule-pickers.ts";

export const workspaceSchedule = `/api/v2/${SCHEDULE_API}/schedule/`;

export function taskRejection(error:unknown) {
  return error instanceof MuxCallError && (error.kind==="api" || error.kind==="domain") &&
    (error.detail as {code?:string})?.code==="invalid" ? error.kind : undefined;
}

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
  saving?:"request"|"catalog";
  failure?:"schedule.createUncertain"|"schedule.noWeekdays"|"schedule.saveRejected"|{message:string};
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
    session:entry ? entry.group?.position.session_id ?? "" : state.activeSessionId ?? "",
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

function stage(values:Fields,original:Fields,entry?:TaskEntry):Draft|undefined {
  if (entry && (!entry.workspace || values.workspace===original.workspace) && !changes(original,values)) return;
  return {values,original,entry};
}

type EditorSource = {
  entry?:TaskEntry;
  draft?:Draft;
  slots:SlotRegistry;
  pages:ScheduleGroup[][];
  pickWorkspace(picked:(id:string)=>void):HTMLDialogElement;
  retain(draft:Draft|undefined):void;
  replaceDraft(draft?:Draft):void;
  checkTasks():void;
  settled(draft:Draft,id?:string):void;
};

export function scheduleEditor(doc:Document,controller:WorkbenchController,source:EditorSource,
  previous?:ReturnType<typeof mountForm>) {
  const entry=source.draft?.entry ?? source.entry;
  const original=source.draft?.original ?? defaults(controller,entry);
  if (!source.draft && entry && previous?.adopt(source,entry,original)) return previous;
  previous?.dispose();
  return mountForm(doc,controller,source,entry,original);
}

function mountForm(doc:Document,controller:WorkbenchController,source:EditorSource,
  entry:TaskEntry|undefined,original:Fields) {
  const initial=source.draft?.values ?? original;
  const linked=entry?.group?.position.session_id;
  let workspace=entry?.workspace;
  const form=doc.createElement("form");
  form.id="rsi-task-editor";
  form.className="rsi-schedule-editor";
  const fields=doc.createElement("fieldset");
  const rows=doc.createElement("fieldset");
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
  function option(select:HTMLSelectElement|DocumentFragment,value:string,label:string) {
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
  const edited={...initial};
  const title=field("input","title","title",fields);
  const prompt=field("textarea","task","task",fields);
  prompt.rows=5;
  prompt.className="rsi-rule-instruction";
  function fillText(values:Fields,previous?:Fields) {
    if (previous?.title!==values.title) title.value=edited.title=values.title;
    if (previous?.task!==values.task) prompt.value=edited.task=values.task;
    title.required=!entry || !!entry.rule.title;
    title.placeholder=title.required ? "" : values.task.split("\n",1)[0] ?? "";
  }
  fillText(initial);
  fields.append(rows);

  const delivery=field("select","delivery");
  if (!linked) option(delivery,"new_once",t("schedule.new_once"));
  option(delivery,"new",t("schedule.newEach"));
  if (!workspace) option(delivery,"linked",t("schedule.existing"));
  delivery.value=initial.target;
  let destination=entry ? undefined : field("select","destination");
  function loadConversations(destination:HTMLSelectElement) {
    const {sessions}=controller.store.getSnapshot();
    const fixed=draft?.retry?.target ?? (draft?.saving ? draft.values.session : undefined);
    const length=destination.length;
    const current=fixed ?? (length ? destination.value : initial.session);
    const conversations=new Map<string,string|undefined>();
    if (fixed) {
      const item=sessions.find(item=>item.sessionId===fixed);
      conversations.set(fixed,item?.title || item?.cwd || fixed);
    } else {
      for (const item of sessions) {
        conversations.set(item.sessionId,item.archived || item.draftKind ? undefined : item.title || item.cwd);
      }
      for (const page of source.pages) for (const group of page) {
        const id=group.position.session_id;
        if (group.archived) conversations.set(id,undefined);
        else if (!conversations.has(id)) conversations.set(id,group.reminders[0]?.rule.title ?? id);
      }
    }
    const selected=conversations.get(current)===undefined ? "" : current;
    let additions:DocumentFragment|undefined;
    let index=0;
    function show(id:string,label:string) {
      const item=index<length ? destination.options[index] : undefined;
      index++;
      if (item?.value===id && item.textContent===label) return;
      const title=id ? conversationTitle(label) : label;
      if (!item) {
        option(additions??=doc.createDocumentFragment(),id,title).disabled=!id;
        return;
      }
      if (item.value!==id) item.value=id;
      if (item.textContent!==title) item.textContent=title;
      if (item.disabled!==!id) item.disabled=!id;
    }
    if (!selected) show("",t("schedule.noSession"));
    for (const [id,label] of conversations) if (label!==undefined) show(id,label);
    if (additions) destination.append(additions);
    if (index<length) destination.length=index;
    if (destination.value!==selected) destination.value=selected;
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
      close(){picker?.close();},
      dispose(){release();picker?.close();},
    };
  }

  const frequency=field("select","frequency");
  const frequencyRow=frequency.parentElement!;
  for (const kind of ["once","interval","daily","weekly","weekdays","monthly","cron","rrule"]) option(frequency,kind,t("schedule."+kind));
  frequency.value=edited.frequency==="weekly" && edited.mask===31 ? "weekdays" : edited.frequency;
  function weekdays() {
    const week=doc.createElement("div");
    week.className="rsi-rule-week";
    week.setAttribute("role","group");
    week.setAttribute("aria-label",t("schedule.week"));
    for (const [n, name] of scheduleWeekdays().names.entries()) {
      const day=button("weekday", name);
      day.setAttribute("aria-pressed",String(!!(edited.mask & 1<<n)));
      day.onclick=()=>{
        edited.mask^=1<<n;
        day.setAttribute("aria-pressed",String(!!(edited.mask & 1<<n)));
        frequency.value=edited.mask===31 ? "weekdays" : "weekly";
        changed();
      };
      week.append(day);
    }
    rows.append(week);
  }

  function timedInput(key:"date"|"time"|"zone"|"expression") {
    const input=field("input",key,key==="date"?"dateOnly":key);
    input.value=edited[key];
    input.oninput=()=>{edited[key]=input.value;};
    if (key==="expression") input.spellcheck=false;
    else schedulePicker(input,key);
  }
  function numberInput(key:"gap"|"interval"|"day",min:number,max?:number) {
    const input=field("input",key==="interval"?"minutes":key);
    input.type="number";
    input.min=String(min);
    if (max!==undefined) input.max=String(max);
    else input.step="any";
    input.valueAsNumber=edited[key];
    input.oninput=()=>{edited[key]=input.valueAsNumber;};
    return input;
  }
  function mountTiming() {
    while (frequencyRow.nextElementSibling) frequencyRow.nextElementSibling.remove();
    const kind=frequency.value==="weekdays" ? "weekly" : frequency.value;
    edited.frequency=kind;
    if (kind==="rrule") {
      const rule=field("textarea","rrule");
      rule.rows=4;
      rule.spellcheck=false;
      rule.value=edited.rrule;
      rule.oninput=()=>{edited.rrule=rule.value;};
      rule.placeholder="DTSTART:20270101T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=1MO";
      return;
    }
    if (kind==="interval") {
      numberInput("interval",1);
      return;
    }
    if (kind==="monthly") numberInput("day",1,31);
    if (kind==="weekly") weekdays();
    if (kind==="once") timedInput("date");
    timedInput(kind==="cron"?"expression":"time");
    timedInput("zone");
  }

  let gapRow:HTMLElement|undefined;
  function showDestination() {
    const existing=delivery.value==="linked";
    if (destination) {
      if (existing) loadConversations(destination);
      destination.parentElement!.hidden=destination.disabled=!existing;
    }
    if (workspaceField) workspaceField.row.hidden=workspaceField.folder.disabled=existing;
    if (delivery.value!=="new") {
      gapRow?.remove();
      gapRow=undefined;
    } else if (!gapRow) {
      gapRow=numberInput("gap",60,604800).parentElement!;
      frequencyRow.before(gapRow);
    }
  }

  function readFields() {
    edited.title=title.value;
    edited.task=prompt.value;
    edited.target=delivery.value as Destination;
    edited.session=linked ?? destination?.value ?? "";
    edited.workspace=workspaceField?.folder.value ?? "";
  }
  const notice=doc.createElement("p");
  notice.setAttribute("role","status");
  notice.id="rsi-task-save-status";
  notice.tabIndex=-1;
  const actions=doc.createElement("footer");
  actions.className="rsi-schedule-detail-footer";
  const discard=button("discard-reminder",t(entry?"schedule.discard":"common.cancel"));
  const save=button("save-reminder",t("schedule.save"));
  save.type="submit";
  save.classList.add("rsi-btn-primary");
  save.setAttribute("form",form.id);
  save.setAttribute("aria-describedby",notice.id);
  actions.append(notice,discard,save);
  form.append(fields);
  let draft=source.draft;
  let availability:"ready"|"blocked"|"deleting"|"removed"="ready";
  let check:HTMLButtonElement|undefined;

  let newer:TaskEntry|undefined;
  function review() {
    if (!newer) return;
    const latest=defaults(controller,newer);
    const patch=changes(original,edited);
    const delivery=patch?.new_session_interval_secs===undefined ? latest : edited;
    const values={
      ...(patch?.rule ? edited : latest),
      title:patch?.title===undefined ? latest.title : edited.title,
      task:patch?.prompt ?? latest.task,
      target:delivery.target,gap:delivery.gap,session:latest.session,
      workspace:edited.workspace===original.workspace ? latest.workspace : edited.workspace,
    };
    source.replaceDraft(stage(values,latest,newer));
  }
  function observe(current?:TaskEntry) {
    const before=!!newer;
    newer=entry && current && draft && !draft.saving && !draft.retry && !sameTaskVersion(entry,current)
      ? current : undefined;
    if (before!==!!newer) {
      save.dataset.action=newer?"review-reminder-changes":"save-reminder";
      save.type=newer?"button":"submit";
      save.onclick=newer?review:null;
    }
    refresh();
  }
  function refresh(current=edited) {
    if (availability==="removed") {
      workspaceField?.close();
      rows.querySelector<HTMLElement>(":popover-open")?.hidePopover();
      fields.disabled=false;
      title.readOnly=prompt.readOnly=rows.disabled=true;
      save.hidden=save.disabled=true;
      discard.disabled=false;
      notice.textContent=t("schedule.removedWhileEditing");
      return;
    }
    const available=availability==="ready";
    const busy=!!draft?.saving;
    const retry=draft?.retry;
    const unavailable=draft && !busy && current.target!=="linked" && workspaceField?.folder.selectedOptions[0]?.disabled;
    const needsDestination=unavailable && (!workspace || current.workspace!==original.workspace ||
      changes(original,{...current,title:original.title}));
    const failure=draft?.failure;
    const message=newer ? t(newer.rule.consumed ? "schedule.endedWhileEditing" : "schedule.taskChanged")
      : typeof failure==="string" ? t(failure) : failure?.message ?? (current.workspace && needsDestination
      ? t("schedule.chooseAvailableWorkspace") : "");
    if (notice.textContent!==message) notice.textContent=message;
    if (failure==="schedule.createUncertain") {
      if (!check) {
        check=button("check-created-reminder",t("schedule.checkTasks"));
        check.classList.add("rsi-btn-primary");
        check.setAttribute("aria-describedby",notice.id);
        check.onclick=source.checkTasks;
        actions.append(check);
        save.classList.remove("rsi-btn-primary");
      }
      check.disabled = !available;
      if (available && doc.activeElement === notice) check.focus();
    } else if (check) {
      check.remove();
      check=undefined;
      save.classList.add("rsi-btn-primary");
    }
    const missing=title.required && !current.title.trim() || !current.task.trim() ||
      (current.target==="linked" ? !current.session : !linked && !current.workspace || !!needsDestination);
    fields.toggleAttribute("disabled",busy || !!retry || availability==="deleting");
    const label=t(newer?"schedule.reviewChanges":retry?"tasks.retry":entry?"schedule.saveChanges":"schedule.save");
    if (save.textContent!==label) save.textContent=label;
    const locked=busy || !!entry && !draft;
    discard.toggleAttribute("disabled",locked);
    save.toggleAttribute("disabled",locked || !available || (newer ? newer.rule.consumed : !retry && missing));
  }
  function changed(event?:Event) {
    if (event?.target===frequency) {
      if (frequency.value==="weekdays") edited.mask=31;
      mountTiming();
    } else if (event?.target===delivery) showDestination();
    readFields();
    draft=stage(edited,original,entry);
    if (!draft && newer) {source.replaceDraft();return;}
    source.retain(draft);
    refresh();
  }
  discard.onclick=()=>source.replaceDraft();
  form.oninput=changed;
  form.onkeydown=event=>{if(event.key==="Enter" && event.isComposing) event.preventDefault();};
  form.onsubmit=async event=>{
    event.preventDefault();
    if(!draft || newer || save.disabled) return;
    const submitted=draft;
    const current=submitted.values;
    if(current.frequency==="weekly" && !current.mask) {
      submitted.failure="schedule.noWeekdays";
      refresh(current);
      return;
    }
    submitted.saving="request";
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
      submitted.saving=undefined;
      const unknown=uncertainCommandOutcome(error);
      if(!unknown) submitted.retry=undefined;
      submitted.failure=unknown && !entry && current.target!=="linked"
        ? "schedule.createUncertain"
        : taskRejection(error)==="api" ? "schedule.saveRejected"
        : {message:error instanceof Error?error.message:String(error)};
    }
    source.settled(submitted,id);
  };
  function adopt(next:EditorSource,current:TaskEntry,base:Fields) {
    // Only the selected task or its just-confirmed creation reaches this path.
    // Submitted drafts must match in full. A clean form can follow remote text edits in place.
    const before=draft ? edited : original;
    let key:keyof Fields;
    for (key in base) {
      if (before[key]!==base[key] && (draft || key!=="title" && key!=="task")) return false;
    }
    if (destination) {
      destination.parentElement!.remove();
      destination=undefined;
      delivery.querySelector('option[value="linked"]')!.remove();
      discard.textContent=t("schedule.discard");
    }
    source=next;
    entry=current;
    workspace=current.workspace;
    if (original.title!==base.title || original.task!==base.task) fillText(base,before);
    original=base;
    if (draft) {
      draft=undefined;
      refresh();
    }
    return true;
  }
  showDestination();
  mountTiming();
  readFields();
  observe(source.entry);
  return {form,actions,observe,adopt,
    contains(node:Element|null){return form.contains(node) || actions.contains(node);},
    focus(){
      if (availability==="removed") return title.focus();
      if (check) return (check.disabled ? notice : check).focus();
      (draft?.retry ? save : draft?.failure ? notice : title).focus();
    },
    refreshWorkspaces(){if (workspaceField && availability!=="removed") {workspaceField.refresh();refresh();}},
    refreshConversations(){
      if (!destination || destination.disabled) return;
      loadConversations(destination);
      if (edited.session===destination.value) return;
      edited.session=destination.value;
      if (draft) draft.values.session=edited.session;
      refresh();
    },
    setAvailability(next:typeof availability){if (next!==availability) {availability=next;refresh();}},
    dispose(){workspaceField?.dispose();form.remove();actions.remove();}};
}
