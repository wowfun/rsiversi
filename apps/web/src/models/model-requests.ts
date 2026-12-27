import { readTokenCounts, type TokenCounts } from "./usage.ts";
import type { ModelEventPurpose, ModelLiveRecord } from "./model-live.ts";

export type RequestSection = "configuration" | "system" | "tools";
type Unavailable = "not_captured" | "budget";
type Comparison =
  | {kind:"first"}
  | {kind:"unavailable"; intent_seq:number; reason:Unavailable}
  | {kind:"compared"; intent_seq:number; added:string[]; removed:string[]; changed:string[];
     hosted_changed:boolean; choice_changed:boolean};

export type RequestEvidencePage =
  | {availability:"available"; text:string; start:number; total_bytes:number; next_offset?:number; sha256:string}
  | {availability:"unavailable"; reason:Unavailable}
  | {availability:"tool_summary"; names:string[]; hosted:unknown[]; choice:unknown; comparison:Comparison};

type Compaction = {trigger:{kind:string}; original_bytes:number; through_seq:number};
type Failure = {kind:string; safe_summary:string; status?:number | null};

/** The observed stages of one attempt. An idle compaction has no Turn. */
export interface ModelRequest {
  seq:number;
  timestamp_ms:number;
  turn_id?:string;
  effect_id:string;
  intent_seq?:number;
  started_seq?:number;
  settled_seq?:number;
  purpose?:ModelEventPurpose;
  model?:string;
  deployment_id?:string;
  unavailable?:Unavailable;
  compaction?:Compaction;
  first_output_ms?:number;
  elapsed_ms?:number;
  tokens?:TokenCounts;
  retry?:{effect_id:string; number:number; delay_ms:number};
  finish_reason?:string;
  failure?:Failure;
}

interface Stage {
  stage?:string;
  plan?:Compaction;
  snapshot?:Pick<ModelRequest,"model" | "deployment_id">;
  evidence?:{availability:string;reason?:Unavailable};
  attempt?:{records?:ModelLiveRecord[];scheduled_retry?:ModelRequest["retry"]};
}

/** Match the conversation-page projection without retaining request bodies or model deltas. */
export function requestStage(
  body:Record<string,unknown>, seq:number, timestamp_ms:number, usage?:TokenCounts,
):ModelRequest | undefined {
  if (typeof body.effect_id !== "string") return;
  const manual = body.type === "manual_compaction";
  const event = (manual ? body.event : body) as Stage;
  const stage = manual ? event.stage : body.type;
  const row:ModelRequest = {seq, timestamp_ms, effect_id:body.effect_id};
  if (typeof body.turn_id === "string") row.turn_id = body.turn_id;
  if (stage === "model_started" || stage === "started") {
    row.started_seq = seq;
  } else if (stage === "model_intent" || stage === "prepared") {
    const purpose = body.purpose as {kind:ModelEventPurpose; plan?:Compaction} | undefined;
    row.intent_seq = seq;
    row.purpose = manual ? "context_compaction" : purpose?.kind;
    row.model = event.snapshot?.model;
    row.deployment_id = event.snapshot?.deployment_id;
    if (event.evidence?.availability === "unavailable") row.unavailable = event.evidence.reason;
    const plan = manual ? event.plan : purpose?.plan;
    if (plan) {
      const {trigger, original_bytes, through_seq} = plan;
      row.compaction = {trigger, original_bytes, through_seq};
    }
  } else if (stage === "model_attempt_settled" || stage === "settled") {
    row.settled_seq = seq;
    row.purpose = manual ? "context_compaction" : body.purpose as ModelEventPurpose;
    const attempt = event.attempt;
    const records = attempt?.records;
    if (attempt?.scheduled_retry) row.retry = attempt.scheduled_retry;
    if (manual && records) {
      const report = records.findLast(record => record.k === "event" && record.e.type === "usage");
      if (report?.k === "event") usage = readTokenCounts(report.e.usage);
    }
    if (usage) row.tokens = usage;
    const first = records?.find(record => record.k === "text" || record.k === "reasoning" || record.k === "tool_args");
    if (first) row.first_output_ms = first.t0;
    const terminal = records?.at(-1);
    if (terminal?.k === "event") {
      row.elapsed_ms = terminal.t;
      if (terminal.e.type === "finished") row.finish_reason = terminal.e.reason as string;
      if (terminal.e.type === "failed" && terminal.e.error) {
        const {kind,safe_summary,status} = terminal.e.error as Failure;
        row.failure = {kind,safe_summary,status};
      }
    }
  } else return;
  return row;
}

/** Language dispatch is serial. Only the boundary attempt can straddle two adjacent windows. */
export function joinRequests(before:readonly ModelRequest[], after:readonly ModelRequest[]):readonly ModelRequest[] {
  if (!before.length) return after;
  if (!after.length) return before;
  const last = before.at(-1)!, first = after[0]!;
  if (last.effect_id !== first.effect_id || last.turn_id !== first.turn_id) return before.concat(after);
  const joined = {...last, ...first, seq:last.seq, timestamp_ms:last.timestamp_ms};
  return after.length === 1 ? before.with(-1, joined) : before.slice(0,-1).concat(joined,after.slice(1));
}
