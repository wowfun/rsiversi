/**
 * TypeScript implementation of RSIversi's version-2 packed JSON live and settled
 * model prefix decoders and `LiveTurnReconciler`
 * (`crates/rsi-agent/turn-protocol/src/model_live.rs` and
 * `crates/rsi-agent/session-protocol/src/model_attempt.rs`).
 *
 * Pure UTF-8 JSON records — zero `TextDecoder`, zero Base64, zero `JSON.stringify`
 * on live or settled model paths.
 */

import { readTokenCounts, type TokenCounts } from "./usage.ts";

export const MAXIMUM_MODEL_ATTEMPT_BYTES = 32 * 1024 * 1024;
export const MAXIMUM_LIVE_PAGES = 512;

export type ModelEventPurpose = "conversation" | "context_compaction";

export type ModelLiveStatus =
  | { state: "streaming" }
  | { state: "committed"; fact_seq: number }
  | { state: "abandoned" };

export type ModelLiveRecord =
  | { k: "text"; i: number; t0: number; dt?: number[]; s: string[] }
  | { k: "reasoning"; i: number; t0: number; dt?: number[]; s: string[] }
  | { k: "tool_args"; i: number; t0: number; dt?: number[]; s: string[] }
  | { k: "text_part"; i: number; t: number; s: string; more: boolean }
  | { k: "reasoning_part"; i: number; t: number; s: string; more: boolean }
  | { k: "tool_args_part"; i: number; t: number; s: string; more: boolean }
  | { k: "event_part"; t: number; s: string; more: boolean }
  | { k: "event"; t: number; e: Record<string, unknown> };

export interface ModelLivePage {
  session_id: string;
  turn_id: string;
  effect_id: string;
  purpose: ModelEventPurpose;
  revision: number;
  index: number;
  offset: number;
  count: number;
  events: number;
  encoded_bytes: number;
  status: ModelLiveStatus;
  records?: ModelLiveRecord[];
}

export interface DecodedLiveBlock {
  readonly index: number;
  readonly kind: "text" | "reasoning" | "tool_call";
  readonly text: string;
  readonly finished: boolean;
}

export interface ModelLiveSnapshot {
  session_id: string;
  turn_id: string;
  effect_id: string;
  purpose: ModelEventPurpose;
  revision: number;
  eventCount: number;
  blocks: readonly DecodedLiveBlock[];
  encodedBytes: number;
  status: ModelLiveStatus;
}

function deltaBlockKind(k: string): "text" | "reasoning" | "tool_call" | null {
  if (k === "text" || k === "text_part") return "text";
  if (k === "reasoning" || k === "reasoning_part") return "reasoning";
  if (k === "tool_args" || k === "tool_args_part") return "tool_call";
  return null;
}

function isValidU32(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
}

function isCounter(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function applyStructuralEvent(blocks: Map<number, DecodedLiveBlock>, event: Record<string, unknown>): void {
  if (!event || typeof event !== "object") throw new Error("Malformed structural model record");
  switch (event.type) {
    case "content_started": {
      const kind = (event.content as {type?: unknown} | undefined)?.type;
      if (!isValidU32(event.index) || (kind !== "text" && kind !== "reasoning" && kind !== "tool_call")) {
        throw new Error("Malformed content start");
      }
      blocks.set(event.index, { index: event.index, kind, text: "", finished: false });
      return;
    }
    case "content_finished": {
      if (!isValidU32(event.index)) throw new Error("Malformed content finish");
      const existing = blocks.get(event.index);
      if (existing) blocks.set(event.index, {...existing, finished:true});
      return;
    }
    case "content_delta":
      throw new Error("Content deltas must use packed delta records");
    case "source":
    case "warning":
    case "usage":
    case "failed":
    case "finished":
      return;
    default:
      throw new Error("Unknown structural model event");
  }
}

function appendBlockDelta(
  blocks: Map<number, DecodedLiveBlock>,
  index: number,
  kind: "text" | "reasoning" | "tool_call",
  text: string,
): void {
  const block = blocks.get(index);
  if (block) {
    if (block.kind !== kind) throw new Error("ContentDelta block type mismatch");
    if (block.finished) throw new Error("ContentDelta after block end");
    if (!text) return;
    text = block.text + text;
  }
  blocks.set(index, { index, kind, text, finished:false });
}

interface ActivePart {
  kind: string;
  index: number | undefined;
  t: number;
  json: string;
}

/**
 * Incremental pure-JSON prefix accumulator: retains only active block text,
 * decoded event count, and bounded text-length accounting with zero UTF-8/Base64 decoding.
 */
class PrefixAccumulator {
  #eventCount = 0;
  #decodedChars = 0;
  #lastElapsed = 0;
  #activePart: ActivePart | null = null;
  readonly #blocks = new Map<number, DecodedLiveBlock>();

  #charge(length: number, limit: number) {
    this.#decodedChars += length;
    if (this.#decodedChars > limit) throw new Error("Model attempt prefix capacity exceeded");
  }

  appendRecords(records: readonly ModelLiveRecord[], byteLimit: number): void {
    for (const record of records) {
      if (!record || typeof record !== "object") {
        throw new Error("Invalid ModelLiveRecord entry");
      }
      const kind = record.k;
      if (kind === "event_part" || kind === "text_part" || kind === "reasoning_part" || kind === "tool_args_part") {
        const index = kind === "event_part" ? undefined : record.i;
        if ((kind !== "event_part" && !isValidU32(index)) || !isCounter(record.t) ||
            typeof record.s !== "string" || !record.s.length || typeof record.more !== "boolean") {
          throw new Error("Malformed live part record");
        }
        if (record.t < this.#lastElapsed) throw new Error("Model stream clock moved backwards");
        const part = this.#activePart ??= {kind, index, t:record.t, json:""};
        if (part.kind !== kind || part.index !== index || part.t !== record.t) {
          throw new Error("Mismatched part continuation");
        }
        this.#charge(record.s.length, byteLimit);
        if (kind === "event_part") {
          part.json += record.s;
          if (!record.more) applyStructuralEvent(this.#blocks, JSON.parse(part.json));
        } else {
          const block = deltaBlockKind(kind)!;
          appendBlockDelta(this.#blocks, record.i, block, block === "tool_call" ? "" : record.s);
        }
        if (!record.more) {
          this.#lastElapsed = record.t;
          this.#activePart = null;
          this.#eventCount += 1;
        }
        continue;
      }

      if (this.#activePart !== null) throw new Error("Unterminated part before next record");

      if (kind === "text" || kind === "reasoning" || kind === "tool_args") {
        const blockKind = deltaBlockKind(kind)!;
        const fragments = record.s;
        const gaps = record.dt ?? [];
        if (
          !isValidU32(record.i) ||
          !isCounter(record.t0) ||
          !Array.isArray(fragments) ||
          fragments.length === 0 ||
          !Array.isArray(gaps) ||
          gaps.length !== fragments.length - 1
        ) {
          throw new Error("Malformed packed delta run");
        }
        if (record.t0 < this.#lastElapsed) {
          throw new Error("Model stream clock moved backwards");
        }
        let elapsed = record.t0;
        let length = 0;
        for (let idx = 0; idx < fragments.length; idx++) {
          const frag = fragments[idx];
          if (typeof frag !== "string" || !frag.length) {
            throw new Error("Delta fragment must be a nonempty string");
          }
          if (idx > 0) {
            const gap = gaps[idx - 1];
            if (!isCounter(gap)) {
              throw new Error("Invalid delta timing gap");
            }
            elapsed += gap;
          }
          length += frag.length;
        }
        if (!Number.isSafeInteger(elapsed)) throw new Error("Invalid delta timing gap");
        this.#charge(length, byteLimit);
        appendBlockDelta(this.#blocks, record.i, blockKind, blockKind === "tool_call" ? "" : fragments.join(""));
        this.#lastElapsed = elapsed;
        this.#eventCount += fragments.length;
        continue;
      }

      if (kind === "event") {
        if (!isCounter(record.t)) {
          throw new Error("Malformed structural model record");
        }
        if (record.t < this.#lastElapsed) {
          throw new Error("Model stream clock moved backwards");
        }
        applyStructuralEvent(this.#blocks, record.e);
        this.#lastElapsed = record.t;
        this.#eventCount += 1;
        continue;
      }

      throw new Error(`Unknown model record kind: ${String(kind)}`);
    }
  }

  snapshotBlocks(expectedEvents: number): DecodedLiveBlock[] {
    if (this.#activePart !== null) {
      throw new Error("Unterminated part at snapshot boundary");
    }
    if (this.#eventCount !== expectedEvents) {
      throw new Error(
        `Model prefix event count mismatch: decoded ${this.#eventCount}, expected ${expectedEvents}`,
      );
    }
    return Array.from(this.#blocks.values()).sort(byBlockIndex);
  }
}

function byBlockIndex(a: DecodedLiveBlock, b: DecodedLiveBlock) {
  return a.index - b.index;
}

function appendTranscriptText(
  message: { text: string; reasoning: string },
  blocks: readonly DecodedLiveBlock[],
) {
  for (const block of blocks) {
    if (block.kind === "text") message.text += block.text;
    else if (block.kind === "reasoning") message.reasoning += block.text;
  }
}

export function decodeSettledAttempt(attempt: unknown, visible = true) {
  const message: {text:string; reasoning:string; usage?:TokenCounts; failed?:boolean} = { text: "", reasoning: "" };
  const data = attempt as { v?: unknown; records?: unknown } | null;
  if (data?.v !== 2 || !Array.isArray(data.records)) return message;
  const records = data.records as ModelLiveRecord[];
  if (!visible) {
    const usage = records.findLast(r => r?.k === "event" && r.e?.type === "usage");
    if (usage?.k === "event") message.usage = readTokenCounts(usage.e.usage);
    return message;
  }
  const blocks = new Map<number, DecodedLiveBlock>();
  let usage: unknown;
  try {
    for (const record of records) {
      if (record.k === "event") {
        if (record.e.type === "usage") usage = record.e.usage;
        else if (record.e.type === "failed") message.failed = true;
        else applyStructuralEvent(blocks, record.e);
      } else if (record.k === "text" || record.k === "reasoning" || record.k === "tool_args") {
        if (!isValidU32(record.i) || !Array.isArray(record.s) || !record.s.length) return message;
        if (record.k === "tool_args") continue;
        if (!record.s.every(s => typeof s === "string" && s.length)) return message;
        appendBlockDelta(blocks, record.i, record.k, record.s.join(""));
      } else return message;
    }
    appendTranscriptText(message, Array.from(blocks.values()).sort(byBlockIndex));
    if (usage !== undefined) message.usage = readTokenCounts(usage);
  } catch {
    return { text: "", reasoning: "" };
  }
  return message;
}

type LiveRevision = Omit<ModelLivePage, "records"> & { prefix: PrefixAccumulator };

function validStatus(status: ModelLiveStatus) {
  return status.state === "streaming" || status.state === "abandoned" ||
    (status.state === "committed" && isCounter(status.fact_seq) && status.fact_seq > 0);
}

function beginRevision(page: ModelLivePage, last?: LiveRevision): LiveRevision {
  const {session_id, turn_id, effect_id, purpose, revision, count, events, offset, encoded_bytes, status} = page;
  if (
    typeof session_id !== "string" || !session_id ||
    typeof turn_id !== "string" || !turn_id ||
    typeof effect_id !== "string" || !effect_id ||
    (purpose !== "conversation" && purpose !== "context_compaction") ||
    !isCounter(revision) || !revision || !isCounter(events) ||
    !isCounter(count) || !count || count > MAXIMUM_LIVE_PAGES ||
    !isCounter(encoded_bytes) || !encoded_bytes || encoded_bytes > MAXIMUM_MODEL_ATTEMPT_BYTES + 4096 ||
    !status || !validStatus(status)
  ) {
    throw new Error("Invalid ModelLivePage header");
  }
  const sameEffect = last && last.session_id === session_id && last.effect_id === effect_id;
  if (sameEffect && revision <= last.revision) throw new Error("Non-monotonic model revision");
  const sameAttempt = sameEffect && last.turn_id === turn_id && last.purpose === purpose;
  if (sameAttempt && last.status.state !== "streaming") throw new Error("Post-terminal model revision");

  let prefix: PrefixAccumulator;
  if (!sameAttempt || (events === 0 && status.state !== "streaming")) {
    if (offset !== 0) throw new Error("Fresh ModelLivePage snapshot must start at offset 0");
    prefix = new PrefixAccumulator();
  } else {
    if (offset !== last.events) throw new Error("ModelLivePage offset continuity mismatch");
    if (encoded_bytes < last.encoded_bytes) throw new Error("ModelLivePage encoded_bytes shrank within an active attempt");
    prefix = last.prefix;
  }
  return {session_id, turn_id, effect_id, purpose, revision, index:0, offset, count, events, encoded_bytes, status, prefix};
}

/** The next page index reaches count only at a complete revision. */
export class ModelLiveDecoder {
  #current?: LiveRevision;

  resetForReconnect(): void {
    this.#current = undefined;
  }

  push(page: ModelLivePage): ModelLiveSnapshot | null {
    const {records = []} = page;
    const last = this.#current;
    const pending = last && last.index < last.count ? last : undefined;
    if (!Array.isArray(records) || page.index !== (pending?.index ?? 0)) {
      throw new Error("Invalid ModelLivePage bounds or sequence");
    }
    const current = pending ?? beginRevision(page, last);
    if (pending && (
      current.session_id !== page.session_id || current.effect_id !== page.effect_id ||
      current.turn_id !== page.turn_id || current.purpose !== page.purpose ||
      current.revision !== page.revision || current.offset !== page.offset ||
      current.count !== page.count || current.events !== page.events ||
      current.encoded_bytes !== page.encoded_bytes || current.status.state !== page.status.state ||
      (current.status.state === "committed" && page.status.state === "committed" &&
        current.status.fact_seq !== page.status.fact_seq)
    )) {
      throw new Error("Inconsistent multi-page ModelLivePage header");
    }
    if (!records.length && current.count !== 1) {
      throw new Error("Empty records page is only permitted on single-page snapshots");
    }
    current.prefix.appendRecords(records, current.encoded_bytes);
    this.#current = current;
    if (++current.index < current.count) return null;
    return {
      session_id: current.session_id,
      turn_id: current.turn_id,
      effect_id: current.effect_id,
      purpose: current.purpose,
      revision: current.revision,
      eventCount: current.events,
      blocks: current.prefix.snapshotBlocks(current.events),
      encodedBytes: current.encoded_bytes,
      status: current.status,
    };
  }

  finish(): void {
    if (this.#current && this.#current.index < this.#current.count) {
      throw new Error("Incomplete multi-page ModelLiveSnapshot at stream EOF");
    }
  }
}

interface LiveMessage {
  id: string;
  role: "assistant";
  streaming: true;
  effectId: string;
  turnId: string;
  text: string;
  reasoning: string;
}

/**
 * Coordinates live `ModelLiveSnapshot` streaming with durable `History` / `Observe` watermarks
 * without duplicating settled transcript text: `Streaming -> Committed { fact_seq } -> Durable`
 * produces ZERO text drop and ZERO duplicate ghosting, and `Abandoned` immediately discards
 * uncommitted live output.
 */
export class LiveTurnReconciler {
  readonly #settledEffects = new Set<string>();
  readonly #liveByEffect = new Map<string, LiveMessage>();

  /** Apply a conversation snapshot. Only a visible change needs publication. */
  applyLiveSnapshot(snapshot: ModelLiveSnapshot, observedFactSeq: number): boolean {
    const { effect_id, status } = snapshot;
    if (
      status.state === "abandoned" ||
      this.#settledEffects.has(effect_id) ||
      (status.state === "committed" && status.fact_seq <= observedFactSeq)
    ) {
      return this.#liveByEffect.delete(effect_id);
    }
    if (status.state === "committed" && snapshot.eventCount === 0) return false;
    const message: LiveMessage = {
      id: `assistant-${effect_id}`,
      role: "assistant",
      streaming: true,
      effectId: effect_id,
      turnId: snapshot.turn_id,
      text: "",
      reasoning: "",
    };
    appendTranscriptText(message, snapshot.blocks);
    const previous = this.#liveByEffect.get(effect_id);
    if (previous && previous.turnId === message.turnId &&
        previous.text === message.text && previous.reasoning === message.reasoning) return false;
    this.#liveByEffect.set(effect_id, message);
    return true;
  }

  markDurableSettled(effectId: string): boolean {
    this.#settledEffects.add(effectId);
    return this.#liveByEffect.delete(effectId);
  }

  visibleLiveMessages(): LiveMessage[] {
    return Array.from(this.#liveByEffect.values());
  }
}
