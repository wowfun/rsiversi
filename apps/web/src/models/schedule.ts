import type { WorkbenchController } from "./session-store.ts";

export type ScheduleMark = {id:string; title?:string; due_ms:number; workspace:boolean};
export type ScheduleLink = {id:string; session?:string};

export type ReminderDelivery = {
  message_id: string;
  occurrence_ms: number;
  delivered_ms: number;
  available_ms: number;
  lifetime_round?: number;
  target_session_id?: string;
};

type Calendar = {time: string; time_zone: string};
type Recurrence = {kind: "once"} | {kind: "every"; interval_ms: number} |
  ({kind:"weekly"; weekdays_mask:number} & Calendar) | ({kind:"monthly"; day:number} & Calendar) |
  {kind:"rrule"; rrule:string} | {kind:"cron"; expression:string; time_zone:string};
export type Timing = Exclude<Recurrence,{kind:"once"}> | ({kind:"at_local";date:string} & Calendar) | ({kind:"daily"} & Calendar);

export type Reminder = {
  id:string;
  title?:string;
  prompt:string;
  active:boolean;
  consumed:boolean;
  last_delivery?:ReminderDelivery | null;
  new_session_interval_secs?:number;
  due_ms:number;
  recurrence:Recurrence;
};

export type ScheduleGroup = {position:{session_id:string}; archived:boolean; exhausted:boolean;
  reminders:{rule:Reminder; executing:boolean}[]};
export type WorkspaceTask = {
  revision:number;
  target:"new_once" | "new";
  reused_session_id?:string;
  workspace_id:string;
  reminder:Reminder;
  last_delivery?:ReminderDelivery | null;
  pending:boolean;
  running:boolean;
  suspended?:string | null;
};
export type TaskEntry = {
  rule: Reminder;
  group?: ScheduleGroup;
  workspace?: WorkspaceTask;
  executing:boolean;
};


function sameMark(a?:ScheduleMark,b?:ScheduleMark) {
  return a===b || a?.id===b?.id && a?.due_ms===b?.due_ms && a?.title===b?.title && a?.workspace===b?.workspace;
}

function mark(rule: Reminder,workspace=false, previous=rule.last_delivery):ScheduleMark {
  return {id:rule.id,title:rule.title,due_ms:Math.max(rule.due_ms,previous?.available_ms ?? 0),workspace};
}

export function reflectLinkedSchedule(controller:WorkbenchController, session:string, reminders:readonly Reminder[]) {
  const state=controller.store.getSnapshot();
  if(!state.canArchive) return;
  const index=state.sessions.findIndex(row=>row.sessionId===session);
  const row=state.sessions[index];
  if(!row || row.archived) return;
  let next=row.schedule?.workspace ? row.schedule : undefined;
  for(const rule of reminders) {
    if(!rule.active) continue;
    const candidate=mark(rule);
    if(!next || candidate.due_ms<next.due_ms) next=candidate;
  }
  if(!sameMark(row.schedule,next)) controller.store.setState(s=>({...s,
    sessions:s.sessions.with(index,{...row,schedule:next})}));
}

export function reflectCatalog(controller:WorkbenchController, groups:ScheduleGroup[][], workspace:WorkspaceTask[]) {
  const state=controller.store.getSnapshot();
  if(!state.canArchive) return;
  const next=new Map<string,ScheduleMark>();
  function add(session:string,candidate:ScheduleMark) {
    const previous=next.get(session);
    if(!previous || candidate.due_ms<previous.due_ms) next.set(session,candidate);
  }
  for(const page of groups) for(const group of page) {
    if(group.exhausted || group.archived) continue;
    for(const {rule,executing} of group.reminders) if(rule.active && !executing) add(group.position.session_id,mark(rule));
  }
  for(const task of workspace) {
    if(task.reused_session_id && task.reminder.active && !task.pending && !task.suspended) {
      add(task.reused_session_id,mark(task.reminder,true,task.last_delivery));
    }
  }
  let changed:typeof state.sessions|undefined;
  for(let i=0;i<state.sessions.length;i++) {
    const row=state.sessions[i]!;
    const schedule=next.get(row.sessionId);
    if(!sameMark(schedule,row.schedule)) (changed??=state.sessions.slice())[i]={...row,schedule};
  }
  if(changed) controller.store.setState(s=>({...s,sessions:changed}));
}
