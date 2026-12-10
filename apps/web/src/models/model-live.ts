/**
 * TypeScript implementation of RSIversi's version-2 packed JSON live and settled
 * model prefix decoders and `LiveTurnReconciler`
 * (`crates/rsi-agent/turn-protocol/src/model_live.rs` and
 * `crates/rsi-agent/session-protocol/src/model_attempt.rs`).
 *
 * Pure UTF-8 JSON records — zero `TextDecoder`, zero Base64, zero `JSON.stringify`
 * on live or settled model paths.
 */

export const MAXIMUM_MODEL_ATTEMPT_BYTES = 32 * 1024 * 1024;
export const STREAM_BYTES = MAXIMUM_MODEL_ATTEMPT_BYTES - 4096;
export const MAXIMUM_LIVE_PAGES = 512;

export type ModelEventPurpose = "conversation" | "compaction" | "title" | string;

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
  index: number;
  kind: "text" | "reasoning" | "tool_call";
  text: string;
  toolId?: string;
  toolName?: string;
  finished: boolean;
}

export interface ModelLiveSnapshot {
  session_id: string;
  turn_id: string;
  effect_id: string;
  purpose: ModelEventPurpose;
  revision: number;
  eventCount: number;
  blocks: DecodedLiveBlock[];
  encodedBytes: number;
  status: ModelLiveStatus;
}

export function decodeBase64Strict(b64: string): Uint8Array {
  if (/\s/.test(b64)) throw new Error("Whitespace in canonical base64 string");
  if (typeof Uint8Array.fromBase64 === "function") {
    return Uint8Array.fromBase64(b64, { lastChunkHandling: "strict" });
  }
  if (b64.length % 4 !== 0) {
    throw new Error("Invalid canonical base64 string");
  }
  const pad = b64.endsWith("==") ? 2 : b64.endsWith("=") ? 1 : 0;
  if (pad) {
    const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const last = alphabet.indexOf(b64[b64.length - pad - 1]!);
    if ((last & (pad === 2 ? 15 : 3)) !== 0) {
      throw new Error("Noncanonical base64 trailing bits");
    }
  }
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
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

function isValidElapsed(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function applyStructuralEvent(blocks: Map<number, DecodedLiveBlock>, ev: Record<string, unknown>): void {
  const type = String(ev.type ?? "");
  if (type === "content_started" || "ContentStarted" in ev) {
    const inner = ("ContentStarted" in ev ? ev.ContentStarted : ev) as Record<string, unknown>;
    const idx = Number(inner.index ?? 0);
    const content = inner.content as Record<string, unknown> | string;
    if (content === "text" || (typeof content === "object" && content?.type === "text")) {
      blocks.set(idx, { index: idx, kind: "text", text: "", finished: false });
    } else if (
      content === "reasoning" ||
      (typeof content === "object" && content?.type === "reasoning")
    ) {
      blocks.set(idx, { index: idx, kind: "reasoning", text: "", finished: false });
    } else if (typeof content === "object" && content !== null) {
      const tc = ("tool_call" in content ? content.tool_call : content) as Record<string, unknown>;
      blocks.set(idx, {
        index: idx,
        kind: "tool_call",
        text: "",
        toolId: String(tc.id ?? ""),
        toolName: String(tc.name ?? ""),
        finished: false,
      });
    }
    return;
  }
  if (type === "content_delta") {
    throw new Error("Content deltas must use packed delta records");
  }
  if (type === "content_finished" || "ContentFinished" in ev) {
    const inner = ("ContentFinished" in ev ? ev.ContentFinished : ev) as Record<string, unknown>;
    const idx = Number(inner.index ?? 0);
    const existing = blocks.get(idx);
    if (existing) existing.finished = true;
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
    block.text += text;
  } else {
    blocks.set(index, { index, kind, text, finished: false });
  }
}

interface ActivePart {
  kind: "text" | "reasoning" | "tool_call";
  index: number;
  t: number;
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

  get eventCount(): number {
    return this.#eventCount;
  }

  appendRecords(records: readonly ModelLiveRecord[], byteLimit = MAXIMUM_MODEL_ATTEMPT_BYTES + 4096): void {
    for (const record of records) {
      if (!record || typeof record !== "object") {
        throw new Error("Invalid ModelLiveRecord entry");
      }
      const kind = record.k;
      if (kind === "text_part" || kind === "reasoning_part" || kind === "tool_args_part") {
        const blockKind = deltaBlockKind(kind)!;
        if (
          !isValidU32(record.i) ||
          !isValidElapsed(record.t) ||
          typeof record.s !== "string" ||
          record.s.length === 0 ||
          typeof record.more !== "boolean"
        ) {
          throw new Error("Malformed live delta part record");
        }
        if (this.#activePart !== null) {
          if (
            this.#activePart.kind !== blockKind ||
            this.#activePart.index !== record.i ||
            this.#activePart.t !== record.t
          ) {
            throw new Error("Mismatched delta part continuation");
          }
        } else {
          if (record.t < this.#lastElapsed) {
            throw new Error("Model stream clock moved backwards");
          }
          this.#activePart = { kind: blockKind, index: record.i, t: record.t };
        }
        this.#decodedChars += record.s.length;
        if (this.#decodedChars > byteLimit) {
          throw new Error("Model attempt prefix capacity exceeded");
        }
        appendBlockDelta(this.#blocks, record.i, blockKind, record.s);
        if (!record.more) {
          this.#lastElapsed = record.t;
          this.#activePart = null;
          this.#eventCount += 1;
        }
        continue;
      }

      if (this.#activePart !== null) {
        throw new Error("Unterminated delta part before next record");
      }

      if (kind === "text" || kind === "reasoning" || kind === "tool_args") {
        const blockKind = deltaBlockKind(kind)!;
        const fragments = record.s;
        const gaps = record.dt ?? [];
        if (
          !isValidU32(record.i) ||
          !isValidElapsed(record.t0) ||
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
        let combined = "";
        for (let idx = 0; idx < fragments.length; idx++) {
          const frag = fragments[idx];
          if (typeof frag !== "string") {
            throw new Error("Delta fragment must be a string");
          }
          if (idx > 0) {
            const gap = gaps[idx - 1];
            if (!isValidElapsed(gap)) {
              throw new Error("Invalid delta timing gap");
            }
            elapsed += gap;
          }
          combined += frag;
        }
        this.#decodedChars += combined.length;
        if (this.#decodedChars > byteLimit) {
          throw new Error("Model attempt prefix capacity exceeded");
        }
        appendBlockDelta(this.#blocks, record.i, blockKind, combined);
        this.#lastElapsed = elapsed;
        this.#eventCount += fragments.length;
        continue;
      }

      if (kind === "event") {
        if (!isValidElapsed(record.t) || !record.e || typeof record.e !== "object") {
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
      throw new Error("Unterminated delta part at snapshot boundary");
    }
    if (this.#eventCount !== expectedEvents) {
      throw new Error(
        `Model prefix event count mismatch: decoded ${this.#eventCount}, expected ${expectedEvents}`,
      );
    }
    return Array.from(this.#blocks.values(), block => ({ ...block })).sort(byBlockIndex);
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

export function decodeSettledAttempt(attempt: unknown): { text: string; reasoning: string } {
  const message = { text: "", reasoning: "" };
  const data = attempt as { v?: unknown; records?: unknown } | null;
  if (!data || data.v !== 2 || !Array.isArray(data.records) || data.records.length === 0) {
    return message;
  }
  const blocks = new Map<number, DecodedLiveBlock>();
  try {
    for (const record of data.records as ModelLiveRecord[]) {
      if (!record || typeof record !== "object") return { text: "", reasoning: "" };
      if (record.k === "text" || record.k === "reasoning" || record.k === "tool_args") {
        const blockKind = deltaBlockKind(record.k)!;
        if (!isValidU32(record.i) || !Array.isArray(record.s) || record.s.length === 0) {
          return { text: "", reasoning: "" };
        }
        let combined = "";
        for (const frag of record.s) {
          if (typeof frag !== "string") return { text: "", reasoning: "" };
          combined += frag;
        }
        appendBlockDelta(blocks, record.i, blockKind, combined);
      } else if (record.k === "event") {
        if (!record.e || typeof record.e !== "object") return { text: "", reasoning: "" };
        applyStructuralEvent(blocks, record.e);
      } else {
        return { text: "", reasoning: "" };
      }
    }
    appendTranscriptText(message, Array.from(blocks.values()).sort(byBlockIndex));
  } catch {
    return { text: "", reasoning: "" };
  }
  return message;
}

function sameIdentity(
  a: Pick<ModelLivePage, "session_id" | "turn_id" | "effect_id" | "purpose">,
  b: Pick<ModelLivePage, "session_id" | "turn_id" | "effect_id" | "purpose">,
): boolean {
  return (
    a.session_id === b.session_id &&
    a.turn_id === b.turn_id &&
    a.effect_id === b.effect_id &&
    a.purpose === b.purpose
  );
}

/**
 * Stateful `ModelLivePage` decoder enforcing exact page sequencing, revision monotonicity,
 * event-count continuity, and EOF completeness over pure-JSON pages.
 */
export class ModelLiveDecoder {
  #header: Omit<ModelLivePage, "records"> | null = null;
  #pages = 0;
  #prefix = new PrefixAccumulator();
  #last: {
    session_id: string;
    turn_id: string;
    effect_id: string;
    purpose: ModelEventPurpose;
    revision: number;
    encoded_bytes: number;
    status: ModelLiveStatus;
  } | null = null;

  resetForReconnect(): void {
    this.#header = null;
    this.#pages = 0;
    this.#prefix = new PrefixAccumulator();
    this.#last = null;
  }

  push(page: ModelLivePage): ModelLiveSnapshot | null {
    const records = page.records ?? [];
    if (
      !Array.isArray(records) ||
      page.revision <= 0 ||
      page.count <= 0 ||
      page.count > MAXIMUM_LIVE_PAGES ||
      page.index !== this.#pages ||
      typeof page.encoded_bytes !== "number" ||
      page.encoded_bytes <= 0 ||
      page.encoded_bytes > MAXIMUM_MODEL_ATTEMPT_BYTES + 4096 ||
      typeof page.events !== "number" ||
      page.events < 0 ||
      (page.status.state === "committed" && page.status.fact_seq <= 0)
    ) {
      throw new Error("Invalid ModelLivePage bounds or sequence");
    }

    if (page.index === 0) {
      const same = this.#last !== null && sameIdentity(this.#last, page);
      if (same && this.#last !== null) {
        if (this.#last.revision >= page.revision || this.#last.status.state !== "streaming") {
          throw new Error("Non-monotonic revision or post-terminal update in ModelLiveDecoder");
        }
      }
      const reset = !same || (page.events === 0 && page.status.state !== "streaming");
      if (reset) {
        if (page.offset !== 0) {
          throw new Error("Fresh ModelLivePage snapshot must start at offset 0");
        }
        this.#prefix = new PrefixAccumulator();
      } else {
        if (page.offset !== this.#prefix.eventCount) {
          throw new Error(
            `ModelLivePage offset continuity mismatch: got ${page.offset}, expected ${this.#prefix.eventCount}`,
          );
        }
        if (this.#last !== null && page.encoded_bytes < this.#last.encoded_bytes) {
          throw new Error("ModelLivePage encoded_bytes shrank within an active attempt");
        }
      }
    }

    if (
      this.#header !== null &&
      (!sameIdentity(this.#header, page) ||
        this.#header.revision !== page.revision ||
        this.#header.offset !== page.offset ||
        this.#header.count !== page.count ||
        this.#header.events !== page.events ||
        this.#header.encoded_bytes !== page.encoded_bytes ||
        this.#header.status.state !== page.status.state ||
        (this.#header.status.state === "committed" &&
          page.status.state === "committed" &&
          this.#header.status.fact_seq !== page.status.fact_seq))
    ) {
      throw new Error("Inconsistent multi-page ModelLivePage header");
    }
    if (this.#header === null) {
      this.#header = {
        session_id: page.session_id,
        turn_id: page.turn_id,
        effect_id: page.effect_id,
        purpose: page.purpose,
        revision: page.revision,
        index: 0,
        offset: page.offset,
        count: page.count,
        events: page.events,
        encoded_bytes: page.encoded_bytes,
        status: page.status,
      };
    }
    if (records.length === 0 && this.#header.count !== 1) {
      throw new Error("Empty records page is only permitted on single-page snapshots");
    }

    this.#prefix.appendRecords(records, this.#header.encoded_bytes);
    this.#pages += 1;
    if (this.#pages !== this.#header.count) {
      return null;
    }

    const completedHeader = this.#header;
    this.#header = null;
    this.#pages = 0;

    const snapshot: ModelLiveSnapshot = {
      session_id: completedHeader.session_id,
      turn_id: completedHeader.turn_id,
      effect_id: completedHeader.effect_id,
      purpose: completedHeader.purpose,
      revision: completedHeader.revision,
      eventCount: completedHeader.events,
      blocks: this.#prefix.snapshotBlocks(completedHeader.events),
      encodedBytes: completedHeader.encoded_bytes,
      status: completedHeader.status,
    };

    this.#last = {
      session_id: snapshot.session_id,
      turn_id: snapshot.turn_id,
      effect_id: snapshot.effect_id,
      purpose: snapshot.purpose,
      revision: snapshot.revision,
      encoded_bytes: snapshot.encodedBytes,
      status: snapshot.status,
    };
    return snapshot;
  }

  finish(): void {
    if (this.#header !== null) {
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
      id: `live-${effect_id}`,
      role: "assistant",
      streaming: true,
      effectId: effect_id,
      turnId: snapshot.turn_id,
      text: "",
      reasoning: "",
    };
    appendTranscriptText(message, snapshot.blocks);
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
