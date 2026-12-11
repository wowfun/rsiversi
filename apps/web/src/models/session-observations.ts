import type { MuxClient } from "../kernel/mux-client.ts";
import { t } from "../kernel/i18n.ts";
import { createStore } from "../kernel/store.ts";
import { SESSION_API, type CommandRevisionWire } from "./session-store.ts";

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
type ProjectionFrame = {
  cursor: {kind:"draft"; revision:number} | {kind:"durable"; control_seq:number; fact_seq:number};
  entries: {producer: string; content: {kind: string; value?: {enabled?: boolean}}}[];
};
type Frame = {source:"projections";body:ProjectionFrame;stopped?:false}
  | {source:"background_jobs";body:Job[];stopped?:false}
  | {source:"projections" | "background_jobs";stopped:true};

export function observeSession(mux: MuxClient, target: string) {
  const jobs = createStore<Roster | null>(null);
  const plan = createStore<CommandRevisionWire | null>(null);
  const owner = createStore<boolean | null>(null);
  let ownerRead: AbortController | undefined;
  let scope: Scope = null;
  let unsubscribe: (() => void) | undefined;
  const failJobs = (error: string) => jobs.setState({active:[], finished:[], error});
  function disconnect() {
    unsubscribe?.();
    unsubscribe = undefined;
    jobs.setState(null);
    plan.setState(null);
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
      plan.setState(null);
      if (scope === "published") failJobs(error);
    }
    try {
      unsubscribe = mux.subscribe<Frame>(
        `/api/v2/${SESSION_API}/session/surface-observe/4/stream`,
        {target, input:{sources, cursor:{control_seq:0, fact_seq:0}}},
        {
          onItem: frame => {
            if (frame.source === "projections") {
              if (frame.stopped) return plan.setState(null);
              const entry = frame.body.entries.find(item => item.producer === "rsi.plan-policy.view");
              const cursor = frame.body.cursor;
              plan.setState(entry?.content.kind === "value" && entry.content.value?.enabled === true
                ? cursor.kind === "draft" ? cursor : {kind:"durable", control_seq:cursor.control_seq}
                : null);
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
  return {target, jobs, plan, owner, requestOwner, retry: connect, dispose: disconnect,
    setScope(next: Scope) {
      if (next === scope) return;
      scope = next;
      connect();
    },
  };
}

export type SessionObservations = ReturnType<typeof observeSession>;
