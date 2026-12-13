import type { PermissionPolicy } from "./setup-store.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { t } from "../kernel/i18n.ts";
import { createStore } from "../kernel/store.ts";
import { SESSION_API, sameCommandRevision, type CommandRevisionWire } from "./session-store.ts";

export interface Subagent {
  sessionId: string;
  taskName: string;
  status: "running" | "waiting" | "idle";
}

export interface SubagentCatalog {
  byParent: Map<string, Subagent[]>;
  activeCount: number;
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

export interface ProjectedPermission {value: PermissionPolicy; revision: CommandRevisionWire}

type Projection<Producer, Value> = {producer: Producer; content:{kind:string; value?:Value | null}};
type ProjectionFrame = {
  cursor: {kind:"draft"; revision:number} | {kind:"durable"; control_seq:number; fact_seq:number};
  entries: (
    | Projection<"rsi.permission.view", PermissionPolicy>
    | Projection<"rsi.team.view", TeamSummary>
    | Projection<"rsi.goal.view", {goal?:SessionGoal | null}>
    | Projection<"rsi.plan-policy.view", {enabled:boolean}>
  )[];
};
type Frame = {source:"projections";body:ProjectionFrame;stopped?:false}
  | {source:"background_jobs";body:Job[];stopped?:false}
  | {source:"projections" | "background_jobs";stopped:true};

export function observeSession(mux: MuxClient, target: string) {
  const jobs = createStore<Roster | null>(null);
  const plan = createStore<CommandRevisionWire | null>(null);
  const goal = createStore<ProjectedGoal | null>(null);
  const team = createStore<ProjectedTeam | null>(null);
  const permission = createStore<ProjectedPermission | null>(null);
  const owner = createStore<boolean | null>(null);
  let ownerRead: AbortController | undefined;
  let scope: Scope = null;
  let unsubscribe: (() => void) | undefined;
  const failJobs = (error: string) => jobs.setState({active:[], finished:[], error});
  function clearProjections() {
    plan.setState(null);
    goal.setState(null);
    team.setState(null);
    permission.setState(null);
  }
  function disconnect() {
    unsubscribe?.();
    unsubscribe = undefined;
    jobs.setState(null);
    clearProjections();
    ownerRead?.abort();
    ownerRead = undefined;
    owner.setState(null);
  }
  function requestOwner() {
    if (!scope || ownerRead || owner.getSnapshot() !== null) return;
    const read = new AbortController();
    ownerRead = read;
    void mux.call<{body:boolean}>(`/api/v2/${SESSION_API}/session/is-host-owner/1/read`,
      {target, input:null}, read.signal).then(reply => {
        if (!read.signal.aborted) owner.setState(reply.body);
      }).catch(() => {}).finally(() => { if (ownerRead === read) ownerRead = undefined; });
  }
  function connect() {
    disconnect();
    if (!scope) return;
    // SurfaceSource::Projections (3) and SurfaceSource::BackgroundJobs (5).
    const sources = (1 << 3) | (scope === "published" ? 1 << 5 : 0);
    function failed(error: string) {
      clearProjections();
      if (scope === "published") failJobs(error);
    }
    try {
      unsubscribe = mux.subscribe<Frame>(
        `/api/v2/${SESSION_API}/session/surface-observe/5/stream`,
        {target, input:{sources, cursor:{control_seq:0, fact_seq:0}}},
        {
          onItem: frame => {
            if (frame.source === "projections") {
              if (frame.stopped) {
                clearProjections();
                return;
              }
              const {cursor, entries} = frame.body;
              const revision: CommandRevisionWire = cursor.kind === "draft" ? cursor : {kind:"durable", control_seq:cursor.control_seq};
              const access = entries.find(item => item.producer === "rsi.permission.view")?.content;
              if (access?.kind !== "value" || !access.value) permission.setState(null);
              else if (!sameCommandRevision(permission.getSnapshot()?.revision ?? null, revision)) {
                permission.setState({value:access.value, revision});
              }
              const planEntry = entries.find(item => item.producer === "rsi.plan-policy.view");
              const nextPlan = planEntry?.content.kind === "value" && planEntry.content.value?.enabled ? revision : null;
              if (!sameCommandRevision(plan.getSnapshot(), nextPlan)) plan.setState(nextPlan);
              const board = entries.find(item => item.producer === "rsi.team.view")?.content;
              if (board?.kind !== "value" || !board.value) team.setState(null);
              else if (!sameCommandRevision(team.getSnapshot()?.revision ?? null, revision)) {
                team.setState({value:board.value, revision});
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
  return {target, jobs, plan, goal, team, permission, owner, requestOwner, retry: connect, dispose: disconnect,
    setScope(next: Scope) {
      if (next === scope) return;
      scope = next;
      connect();
    },
  };
}

export type SessionObservations = ReturnType<typeof observeSession>;
