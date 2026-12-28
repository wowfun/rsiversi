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
  anchor_ms:number;
  due_ms:number;
  recurrence:Recurrence;
};

export type ScheduleGroup = {position:{session_id:string}; archived:boolean; exhausted:boolean;
  reminders:{rule:Reminder; executing:boolean}[]};
export type WorkspaceTask = {
  revision:number;
  target:"new_once" | "new";
  reused_session_id?:string;
  archived:boolean;
  workspace_id:string;
  reminder:Reminder;
  last_delivery?:ReminderDelivery | null;
  pending:boolean;
  running:boolean;
  suspended?:string | null;
};
export type TaskEntry = {
  rule: Reminder;
  delivery?: ReminderDelivery | null;
  nextRun: number;
  group?: ScheduleGroup;
  workspace?: WorkspaceTask;
  archived:boolean;
  executing:boolean;
};

// Linked edits use the rule itself as their expected version. A new page
// gives even unchanged rules new object identities.
export function sameReminder(a: Reminder, b: Reminder) {
  if (a === b) return true;
  if (a.id !== b.id || a.title !== b.title || a.prompt !== b.prompt || a.active !== b.active ||
      a.consumed !== b.consumed || a.anchor_ms !== b.anchor_ms || a.due_ms !== b.due_ms ||
      a.new_session_interval_secs !== b.new_session_interval_secs ||
      a.last_delivery?.message_id !== b.last_delivery?.message_id) return false;
  // Each recurrence kind has a fixed set of required scalar fields.
  const before: Record<string,string | number> = a.recurrence;
  const after: Record<string,string | number> = b.recurrence;
  for (const key in before) if (before[key] !== after[key]) return false;
  return true;
}

export function sameTaskVersion(a:TaskEntry,b:TaskEntry) {
  return b.workspace ? a.workspace?.revision===b.workspace.revision && a.rule.id===b.rule.id
    : sameReminder(a.rule,b.rule);
}

function nextRun(rule: Reminder, delivery?: ReminderDelivery | null) {
  return Math.max(rule.due_ms, delivery?.available_ms ?? 0);
}

export function orderedTasks(pages: ScheduleGroup[][], workspaces: WorkspaceTask[]): TaskEntry[] {
  const tasks: TaskEntry[] = [];
  for (const page of pages) for (const group of page) for (const {rule, executing} of group.reminders) {
    const delivery = rule.last_delivery;
    tasks.push({group, rule, delivery, executing, archived:group.archived, nextRun:nextRun(rule, delivery)});
  }
  for (const workspace of workspaces) {
    const {reminder:rule, last_delivery:delivery} = workspace;
    const executing = workspace.running || workspace.pending && !workspace.suspended;
    tasks.push({workspace, rule, delivery, executing, archived:workspace.archived, nextRun:nextRun(rule, delivery)});
  }
  return tasks.sort((a, b) => a.nextRun - b.nextRun);
}

function sameMark(a?:ScheduleMark,b?:ScheduleMark) {
  return a===b || a?.id===b?.id && a?.due_ms===b?.due_ms && a?.title===b?.title && a?.workspace===b?.workspace;
}

function mark(rule:Reminder, due_ms:number, workspace:boolean):ScheduleMark {
  return {id:rule.id,title:rule.title,due_ms,workspace};
}

export function reflectLinkedSchedule(controller:WorkbenchController, session:string, next:ScheduleMark|undefined) {
  const state=controller.store.getSnapshot();
  if(!state.canArchive) return;
  const index=state.sessions.findIndex(row=>row.sessionId===session);
  const row=state.sessions[index];
  if(!row || row.archived) return;
  if (row.schedule?.workspace && (!next || row.schedule.due_ms < next.due_ms)) return;
  if(!sameMark(row.schedule,next)) controller.store.setState(s=>({...s,
    sessions:s.sessions.with(index,{...row,schedule:next})}));
}

export function reflectCatalog(
  controller:WorkbenchController,
  tasks:readonly TaskEntry[],
  previousWorkspace?:readonly WorkspaceTask[],
) {
  const state=controller.store.getSnapshot();
  if(!state.canArchive || !state.sessions.length) return;
  const next=new Map<string,TaskEntry|undefined>();
  if (previousWorkspace) {
    // Both ends of a reassignment need a refresh, including a deleted last rule.
    for (const {reused_session_id:id} of previousWorkspace) if (id) next.set(id,undefined);
    for (const {workspace} of tasks) if (workspace?.reused_session_id) next.set(workspace.reused_session_id,undefined);
    if (!next.size) return;
  }
  for (const task of tasks) {
    const {rule, nextRun, group, executing, workspace} = task;
    if (!rule.active || task.archived ||
        (group ? group.exhausted || executing : workspace?.pending || workspace?.suspended)) continue;
    const session = group?.position.session_id ?? workspace?.reused_session_id;
    if (!session || previousWorkspace && !next.has(session)) continue;
    const first=next.get(session);
    // The list keeps catalog order on ties. The clock follows the Host's
    // automatic selection within one Session, including delivery spacing.
    if (!first || group && first.group && nextRun===first.nextRun &&
        (rule.due_ms<first.rule.due_ms || rule.due_ms===first.rule.due_ms && rule.id<first.rule.id)) {
      next.set(session, task);
    }
  }
  let changed:typeof state.sessions|undefined;
  for(let i=0;i<state.sessions.length;i++) {
    const row=state.sessions[i]!;
    if(previousWorkspace && !next.has(row.sessionId)) continue;
    const task=next.get(row.sessionId);
    const schedule=task && mark(task.rule, task.nextRun, !!task.workspace);
    // A live Session projection can be newer than the last completed catalog.
    if (previousWorkspace && !row.schedule?.workspace) {
      if (!schedule?.workspace) continue;
      if (row.schedule && row.schedule.due_ms <= schedule.due_ms) continue;
    }
    if(!sameMark(schedule,row.schedule)) (changed??=state.sessions.slice())[i]={...row,schedule};
  }
  if(changed) controller.store.setState(s=>({...s,sessions:changed}));
}
