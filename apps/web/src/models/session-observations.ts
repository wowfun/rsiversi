import { reflectLinkedSchedule, type ScheduleMark } from "./schedule.ts";
import type { DirectoryListing } from "./directory-listing.ts";
import type { PermissionPolicy } from "./setup-store.ts";
import { t } from "../kernel/i18n.ts";
import { createStore } from "../kernel/store.ts";
import { SESSION_API, sameCommandRevision, type CommandRevisionWire, type SessionPreset, type PermissionRule, type WorkbenchController } from "./session-store.ts";

export interface Subagent {
  sessionId: string;
  parentId: string;
  continuable: boolean;
  taskName: string;
  status: "running" | "waiting" | "idle";
}

export interface SubagentCatalog {
  byParent: Map<string, Subagent[]>;
  activeCount: number;
}

export interface AgentLocation {
  agent: Subagent;
  root: string;
  tree: SubagentCatalog["byParent"];
}

export interface SessionPanelDetails {
  runningTurns?: number;
  subagents?: SubagentCatalog;
}

export type McpSummary = {
  total: number;
  ready: number;
  tools: number;
};

export interface Job {
  id: string;
  description?: string;
  origin: string | null;
  name: string;
  status: "running" | "stopping" | "completed" | "failed" | "outcome_unknown" | "cancelled";
  started_ms: number;
  finished_ms: number | null;
  output_retained: boolean;
}

export function isActiveJob(status: Job["status"]) {
  return status === "running" || status === "stopping";
}

type Roster = {active: Job[]; finished: Job[]; error?: string};
type Scope = "draft" | "published" | null;
export interface SessionGoal {
  id: string;
  objective: string;
  phase: "active" | "paused" | "blocked" | "completed";
  reason: string | null;
  allocated_rounds: number;
  max_rounds: number;
  reservation: {settlement: {type:string} | null} | null;
}
export interface ProjectedGoal { value: SessionGoal; revision: CommandRevisionWire }

export interface Todo {
  content:string;
  status:"pending" | "in_progress" | "completed";
}

export interface TeamTask {
  id: number;
  revision: number;
  subject: string;
  status: "pending" | "in_progress" | "completed";
  owner?: string;
  blocked?: boolean;
}
export interface TeamSummary {
  enabled: boolean;
  total: number;
  completed: number;
  tasks: TeamTask[];
}
export interface ProjectedTeam {value: TeamSummary; revision: CommandRevisionWire}

function sameBoard(a: TeamSummary, b: TeamSummary) {
  return a.enabled === b.enabled && a.total === b.total && a.completed === b.completed &&
    a.tasks.length === b.tasks.length && a.tasks.every((task, index) => {
      const next = b.tasks[index]!;
      return task.id === next.id && task.revision === next.revision && task.blocked === next.blocked;
    });
}

type SessionPermission = PermissionPolicy & {rules?: PermissionRule[]};
export interface ProjectedPermission {value: SessionPermission; revision: CommandRevisionWire}

type Projection<Producer, Value> = {producer: Producer; content:{kind:string; value?:Value | null}};
type ProjectionFrame = {
  selected_preset: string | null;
  has_imported_exchange:boolean;
  preset_selectable?: boolean;
  cursor: {kind:"draft"; revision:number} | {kind:"durable"; control_seq:number; fact_seq:number};
  entries: (
    | Projection<"rsi.permission.view", SessionPermission>
    | Projection<"rsi.team.view", TeamSummary>
    | Projection<"rsi.todo.view", Todo[]>
    | Projection<"rsi.schedule.next", ScheduleMark>
    | Projection<"rsi.goal.view", {goal?:SessionGoal | null}>
    | Projection<"rsi.plan-policy.view", {enabled:boolean}>
  )[];
};
type Frame = {source:"projections";body:ProjectionFrame;stopped?:false}
  | {source:"background_jobs";body:Job[];stopped?:false}
  | {source:"agent_terminals";body:{key:string;id:string;shell:string;title:string}[];stopped?:false}
  | {source:"projections" | "background_jobs" | "agent_terminals";stopped:true};

export function observeSession(controller: WorkbenchController, target: string) {
  const {mux, hostOwner:owner} = controller;
  const jobs = createStore<Roster | null>(null);
  const preset = createStore<SessionPreset | null>(null);
  const plan = createStore<CommandRevisionWire | null>(null);
  const goal = createStore<ProjectedGoal | null>(null);
  const team = createStore<ProjectedTeam | null>(null);
  const todos = createStore<Todo[] | null>(null);
  const permission = createStore<ProjectedPermission | null>(null);
  let scope: Scope = null;
  let unsubscribe: (() => void) | undefined;
  const failJobs = (error: string) => jobs.setState({active:[], finished:[], error});
  function clearProjections() {
    preset.setState(null);
    plan.setState(null);
    todos.setState(null);
    goal.setState(null);
    team.setState(null);
    permission.setState(null);
  }
  let generation=0;
  function disconnect() {
    ++generation;
    unsubscribe?.();
    unsubscribe = undefined;
    jobs.setState(null);
    clearProjections();
  }
  function requestOwner() {
    if (scope) controller.requestHostOwner(target);
  }
  function connect() {
    disconnect();
    if (!scope) return;
    const observedGeneration=generation;
    // An initially empty view can retire a linked clock loaded by navigation.
    let mayHaveLinkedClock=true;
    // Projections (3), background jobs (5) and Agent terminal openings (6).
    const sources = (1 << 3) | (scope === "published" ? (1 << 5) | (1 << 6) : 0);
    function failed(error: string) {
      clearProjections();
      if (scope === "published") failJobs(error);
    }
    try {
      unsubscribe = mux.subscribe<Frame & {target:string}>(
        `/api/v2/${SESSION_API}/session/surface-observe/11/stream`,
        {target, input:{records:{sources, cursor:{control_seq:0, fact_seq:0}}}},
        {
          onItem: frame => {
            if(observedGeneration!==generation) return;
            if (frame.target !== target) throw Error("Observation target mismatch");
            if (frame.source === "agent_terminals") {
              if (!frame.stopped) void controller.observeAgentTerminals(target, frame.body);
            } else if (frame.source === "projections") {
              if (frame.stopped) {
                clearProjections();
                return;
              }
              const {cursor, entries, selected_preset} = frame.body;
              const revision: CommandRevisionWire = cursor.kind === "draft" ? cursor : {kind:"durable", control_seq:cursor.control_seq};
              controller.observeCommandRevision(target,revision,selected_preset,frame.body.has_imported_exchange);
              if (selected_preset && cursor.kind === "durable" && (cursor.fact_seq || frame.body.preset_selectable)) {
                const current = preset.getSnapshot();
                const editable = cursor.fact_seq === 0 ? revision : null;
                if (current?.preset_id !== selected_preset || !sameCommandRevision(current.revision, editable)) {
                  preset.setState({preset_id:selected_preset, revision:editable});
                }
              } else preset.setState(null);
              const schedule = entries.find(item=>item.producer==="rsi.schedule.next")?.content;
              if(schedule?.kind==="value" && (mayHaveLinkedClock || schedule.value)) {
                reflectLinkedSchedule(controller,target,schedule.value ?? undefined);
                mayHaveLinkedClock=!!schedule.value;
              }
              const access = entries.find(item => item.producer === "rsi.permission.view")?.content;
              if (access?.kind !== "value" || !access.value) permission.setState(null);
              else if (!sameCommandRevision(permission.getSnapshot()?.revision ?? null, revision)) {
                permission.setState({value:access.value, revision});
              }
              const planEntry = entries.find(item => item.producer === "rsi.plan-policy.view");
              const nextPlan = planEntry?.content.kind === "value" && planEntry.content.value?.enabled ? revision : null;
              if (!sameCommandRevision(plan.getSnapshot(), nextPlan)) plan.setState(nextPlan);
              const list = entries.find(item => item.producer === "rsi.todo.view")?.content;
              const tasks = list?.kind === "value" ? list.value : undefined;
              const previous = todos.getSnapshot();
              if (!tasks?.length) todos.setState(null);
              else if (tasks.length !== previous?.length || tasks.some((task, i) =>
                task.status !== previous[i]!.status || task.content !== previous[i]!.content)) todos.setState(tasks);
              const board = entries.find(item => item.producer === "rsi.team.view")?.content;
              const currentTeam = team.getSnapshot();
              if (board?.kind !== "value" || !board.value) team.setState(null);
              else if (!sameCommandRevision(currentTeam?.revision ?? null, revision)) {
                const value = currentTeam && sameBoard(currentTeam.value, board.value) ? currentTeam.value : board.value;
                team.setState({value, revision});
              }
              const goalEntry = entries.find(item => item.producer === "rsi.goal.view");
              const value = goalEntry?.content.kind === "value" ? goalEntry.content.value?.goal : null;
              if (!value || value.phase === "completed") goal.setState(null);
              else if (!sameCommandRevision(goal.getSnapshot()?.revision ?? null, revision)) goal.setState({value, revision});
            } else if (frame.stopped) {
              failJobs(t("tasks.jobsStopped"));
            } else {
              const active: Job[] = [], finished: Job[] = [];
              for (const job of frame.body) (isActiveJob(job.status) ? active : finished).push(job);
              active.sort((a, b) => b.started_ms - a.started_ms);
              finished.sort((a, b) => (b.finished_ms ?? b.started_ms) - (a.finished_ms ?? a.started_ms));
              jobs.setState({active, finished});
            }
          },
          onError: error => failed(error.message),
          onEnd: () => failed(jobs.getSnapshot()?.error ?? t("tasks.jobsStopped")),
        },
      );
    } catch (error) { failed(error instanceof Error ? error.message : String(error)); }
  }
  return {target, directories:new Map<string,DirectoryListing>(), jobs, preset, plan, goal, team, todos, permission, owner, requestOwner, retry: connect, dispose: disconnect,
    setScope(next: Scope) {
      if (next === scope) return;
      scope = next;
      connect();
    },
  };
}

export type SessionObservations = ReturnType<typeof observeSession>;
