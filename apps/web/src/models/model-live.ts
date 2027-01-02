/**
 * TypeScript implementation of RSIversi's version-2 packed JSON live and settled
 * model prefix decoders and `LiveTurnReconciler`
 * (`crates/rsi-agent/turn-protocol/src/model_live.rs` and
 * `crates/rsi-agent/session-protocol/src/model_attempt.rs`).
 *
 * Pure UTF-8 JSON records — zero `TextDecoder`, zero Base64, zero `JSON.stringify`
 * on live or settled model paths.
 */

import { ToolPreview, type PreparingTool } from "./tool-preview.ts";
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
  after_seq?: number;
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

interface Transcript {
  readonly text: string;
  readonly reasoning: string;
}

/** The decoder reuses this object for uninterrupted growth of one tail only. */
export interface AppendCursor {
  readonly blockId: number;
}

export interface LiveCursors {
  textCursor?: AppendCursor;
  reasoningCursor?: AppendCursor;
}

function tailCursor(cursor: AppendCursor | undefined, blockId: number, text: string) {
  if (!text) return;
  return cursor?.blockId === blockId ? cursor : {blockId};
}

interface ModelBlock {
  index: number;
  kind: "text" | "reasoning" | "tool_call";
  text: string;
  finished: boolean;
  tool?: ToolPreview;
}

export interface ModelLiveSnapshot extends LiveCursors {
  id: string;
  after_seq: number;
  session_id: string;
  turn_id: string;
  effect_id: string;
  purpose: ModelEventPurpose;
  revision: number;
  eventCount: number;
  content: Transcript;
  preparing?: readonly PreparingTool[];
  encodedBytes: number;
  status: ModelLiveStatus;
}

function deltaBlockKind(k: Exclude<ModelLiveRecord["k"], "event" | "event_part">): ModelBlock["kind"] {
  if (k === "text" || k === "text_part") return "text";
  if (k === "reasoning" || k === "reasoning_part") return "reasoning";
  return "tool_call";
}

function isValidU32(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
}

function isCounter(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

class ModelContent {
  readonly #blocks = new Map<number, ModelBlock>();
  #ordered?: readonly ModelBlock[];
  #visible?: Transcript;
  #dirty = false;
  #toolsDirty = false;
  #preparing?: PreparingTool[];
  textCursor?: AppendCursor;
  reasoningCursor?: AppendCursor;

  #start(index: number, kind: ModelBlock["kind"]): ModelBlock {
    const block = {index, kind, text: "", finished: false};
    this.#blocks.set(index, block);
    this.#ordered = undefined;
    return block;
  }

  event(event: Record<string, unknown>): void {
    if (!event || typeof event !== "object") throw new Error("Malformed structural model record");
    switch (event.type) {
      case "content_started": {
        const kind = (event.content as {type?: unknown} | undefined)?.type;
        if (!isValidU32(event.index) || (kind !== "text" && kind !== "reasoning" && kind !== "tool_call")) {
          throw new Error("Malformed content start");
        }
        const replaced = this.#blocks.get(event.index);
        if (replaced?.text) {
          this.#dirty = true;
          if (replaced.kind === "text") this.textCursor = undefined;
          else this.reasoningCursor = undefined;
        }
        const block = this.#start(event.index, kind);
        const name = (event.content as {name?:unknown}).name;
        if (kind === "tool_call" && typeof name === "string" && name) block.tool = new ToolPreview(name);
        if (replaced?.tool || block.tool) {
          this.#toolsDirty = true;
          this.#preparing = undefined;
        }
        return;
      }
      case "content_finished": {
        if (!isValidU32(event.index)) throw new Error("Malformed content finish");
        const existing = this.#blocks.get(event.index);
        if (existing) existing.finished = true;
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

  preparing(id:string, turnId:string) {
    if (!this.#toolsDirty) return this.#preparing;
    let changed: PreparingTool[] | undefined;
    let position = 0;
    for (const {tool,index} of this.#blocks.values()) {
      if (!tool) continue;
      const meta = tool.publish();
      const row = this.#preparing?.[position];
      if (!row || row.toolMeta !== meta) {
        changed ??= this.#preparing?.slice() ?? [];
        changed[position] = {id:`preparing-${id}/${index}`, turnId, role:"tool", text:"", toolPhase:"preparing",
          streaming:true, toolName:tool.name, toolMeta:meta};
      }
      position++;
    }
    this.#toolsDirty = false;
    if (changed) this.#preparing = changed;
    return this.#preparing;
  }

  delta(index: number, kind: ModelBlock["kind"], fragments: string | string[]): void {
    const block = this.#blocks.get(index) ?? this.#start(index, kind);
    if (block.kind !== kind) throw new Error("ContentDelta block type mismatch");
    if (block.finished) throw new Error("ContentDelta after block end");
    if (kind === "tool_call") {
      if (block.tool?.append(fragments)) this.#toolsDirty = true;
      return;
    }
    const text = typeof fragments === "string" ? fragments : fragments.join("");
    if (text) {
      // A delta to an earlier block inserts text before the visible suffix.
      if (kind === "text" && this.textCursor && index < this.textCursor.blockId) this.textCursor = undefined;
      if (kind === "reasoning" && this.reasoningCursor && index < this.reasoningCursor.blockId) this.reasoningCursor = undefined;
      block.text += text;
      this.#dirty = true;
    }
  }

  transcript(live = false): Transcript {
    if (!this.#dirty && this.#visible) return this.#visible;
    const blocks = this.#blocks.size < 2
      ? this.#blocks.values()
      : (this.#ordered ??= Array.from(this.#blocks.values()).sort((a, b) => a.index - b.index));
    let text = "", reasoning = "";
    let textEnd = 0, reasoningEnd = 0;
    for (const block of blocks) {
      if (!block.text) continue;
      if (block.kind === "text") {
        text += block.text;
        textEnd = block.index;
      } else if (block.kind === "reasoning") {
        reasoning += block.text;
        reasoningEnd = block.index;
      }
    }
    if (live) {
      this.textCursor = tailCursor(this.textCursor, textEnd, text);
      this.reasoningCursor = tailCursor(this.reasoningCursor, reasoningEnd, reasoning);
    }
    this.#dirty = false;
    this.#visible = {text, reasoning};
    return this.#visible;
  }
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
  readonly content = new ModelContent();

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
          if (!record.more) this.content.event(JSON.parse(part.json));
        } else {
          const block = deltaBlockKind(kind);
          this.content.delta(record.i, block, record.s);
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
        const blockKind = deltaBlockKind(kind);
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
        this.content.delta(record.i, blockKind, fragments);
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
        this.content.event(record.e);
        this.#lastElapsed = record.t;
        this.#eventCount += 1;
        continue;
      }

      throw new Error(`Unknown model record kind: ${String(kind)}`);
    }
  }

  snapshot(expectedEvents: number): Transcript {
    if (this.#activePart !== null) {
      throw new Error("Unterminated part at snapshot boundary");
    }
    if (this.#eventCount !== expectedEvents) {
      throw new Error(
        `Model prefix event count mismatch: decoded ${this.#eventCount}, expected ${expectedEvents}`,
      );
    }
    return this.content.transcript(true);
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
  const content = new ModelContent();
  let usage: unknown;
  try {
    for (const record of records) {
      if (record.k === "event") {
        if (record.e.type === "usage") usage = record.e.usage;
        else if (record.e.type === "failed") message.failed = true;
        else content.event(record.e);
      } else if (record.k === "text" || record.k === "reasoning" || record.k === "tool_args") {
        if (!isValidU32(record.i) || !Array.isArray(record.s) || !record.s.length) return message;
        if (record.k === "tool_args") continue;
        if (!record.s.every(s => typeof s === "string" && s.length)) return message;
        content.delta(record.i, record.k, record.s.join(""));
      } else return message;
    }
    Object.assign(message, content.transcript());
    if (usage !== undefined) message.usage = readTokenCounts(usage);
  } catch {
    return { text: "", reasoning: "" };
  }
  return message;
}

export function assistantEntryId(turnId: string, effectId: string): string {
  return `assistant-${turnId}/${effectId}`;
}

type LiveRevision = Omit<ModelLivePage, "records" | "after_seq"> & {
  id: string;
  after_seq: number;
  prefix: PrefixAccumulator;
};

function validStatus(status: ModelLiveStatus) {
  return status.state === "streaming" || status.state === "abandoned" ||
    (status.state === "committed" && isCounter(status.fact_seq));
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
  const sameEffect = last && last.session_id === session_id && last.turn_id === turn_id && last.effect_id === effect_id;
  if (sameEffect && revision <= last.revision) throw new Error("Non-monotonic model revision");
  const sameAttempt = sameEffect && last.purpose === purpose;
  let after_seq: number;
  if (sameAttempt) {
    if (last.status.state !== "streaming") throw new Error("Post-terminal model revision");
    if (page.after_seq !== undefined) throw new Error("Repeated model Fact boundary");
    after_seq = last.after_seq;
  } else {
    if (!isCounter(page.after_seq)) throw new Error("Invalid model Fact boundary");
    after_seq = page.after_seq;
  }
  if (status.state === "committed" && status.fact_seq <= after_seq) throw new Error("Invalid model Fact boundary");
  const id = sameEffect ? last.id : assistantEntryId(turn_id, effect_id);
  let prefix: PrefixAccumulator;
  if (!sameAttempt || (events === 0 && status.state !== "streaming")) {
    if (offset !== 0) throw new Error("Fresh ModelLivePage snapshot must start at offset 0");
    prefix = new PrefixAccumulator();
  } else {
    if (offset !== last.events) throw new Error("ModelLivePage offset continuity mismatch");
    if (encoded_bytes < last.encoded_bytes) throw new Error("ModelLivePage encoded_bytes shrank within an active attempt");
    prefix = last.prefix;
  }
  return {id, after_seq, session_id, turn_id, effect_id, purpose, revision, index:0, offset, count, events, encoded_bytes, status, prefix};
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
      page.after_seq !== undefined || current.session_id !== page.session_id || current.effect_id !== page.effect_id ||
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
    const content = current.prefix.snapshot(current.events);
    return {
      id: current.id,
      after_seq: current.after_seq,
      session_id: current.session_id,
      turn_id: current.turn_id,
      effect_id: current.effect_id,
      purpose: current.purpose,
      revision: current.revision,
      eventCount: current.events,
      content,
      preparing:current.prefix.content.preparing(current.id, current.turn_id),
      textCursor: current.prefix.content.textCursor,
      reasoningCursor: current.prefix.content.reasoningCursor,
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

interface LiveMessage extends LiveCursors {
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
  readonly #live = new Map<string, {message:LiveMessage; preparing?:readonly PreparingTool[]; committedSeq?:number}>();
  #lastSettledSeq: number;

  constructor(lastSettledSeq = 0) {
    this.#lastSettledSeq = lastSettledSeq;
  }

  /** A row change is immediate. Only growth of an existing visible reply can wait. */
  applyLiveSnapshot(snapshot: ModelLiveSnapshot, observedFactSeq: number): "row" | "content" | false {
    const { id, effect_id, status } = snapshot;
    if (
      status.state === "abandoned" ||
      snapshot.after_seq < this.#lastSettledSeq ||
      (status.state === "committed" && status.fact_seq <= observedFactSeq)
    ) {
      return this.#live.delete(id) ? "row" : false;
    }
    const current = this.#live.get(id);
    const committedSeq = status.state === "committed" ? status.fact_seq : undefined;
    if (committedSeq !== undefined) {
      if (current) current.committedSeq = committedSeq;
      if (snapshot.eventCount === 0) return false;
    }
    const {text, reasoning} = snapshot.content;
    const previous = current?.message;
    // A reasoning delta can leave a long, rebuilt answer equal. Check growth before comparing its text.
    if (previous && current.preparing === snapshot.preparing &&
        previous.reasoning.length === reasoning.length &&
        previous.text === text && previous.reasoning === reasoning) return false;
    const message:LiveMessage = {
      id,
      role: "assistant",
      streaming: true,
      effectId: effect_id,
      turnId: snapshot.turn_id,
      textCursor: snapshot.textCursor,
      reasoningCursor: snapshot.reasoningCursor,
      text,
      reasoning,
    };
    this.#live.set(id, {message, preparing:snapshot.preparing, committedSeq});
    return previous && (previous.text || previous.reasoning) &&
      current.preparing === snapshot.preparing && status.state === "streaming" ? "content" : "row";
  }

  committedMessage(id:string, seq:number): LiveMessage {
    const current = this.#live.get(id);
    if (!current || current.committedSeq !== seq) throw Error("Missing committed reply");
    return current.message;
  }

  markDurableSettled(id: string, seq: number): boolean {
    this.#lastSettledSeq = seq;
    return this.#live.delete(id);
  }

  visibleLiveMessages(): (LiveMessage | PreparingTool)[] {
    const rows:(LiveMessage | PreparingTool)[] = [];
    for (const {message, preparing} of this.#live.values()) {
      if (!preparing || message.text || message.reasoning) rows.push(message);
      if (preparing) rows.push(...preparing);
    }
    return rows;
  }
}
