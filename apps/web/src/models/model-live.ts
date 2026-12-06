/**
 * TypeScript implementation of RSIversi's live and settled model prefix decoders,
 * compact binary `LanguageEvent` decoder, and `LiveTurnReconciler`
 * (`crates/rsi-agent/turn-protocol/src/model_live.rs` and `crates/rsi-agent/session-protocol/src/model_attempt.rs`).
 */

export const MAXIMUM_MODEL_ATTEMPT_BYTES = 32 * 1024 * 1024;
export const STREAM_BYTES = MAXIMUM_MODEL_ATTEMPT_BYTES - 4096;
export const RAW_CHUNK_BYTES = Math.floor((192 * 1024 - 4) / 4) * 3; // 147453 bytes

export type ModelEventPurpose = "conversation" | "compaction" | "title" | string;

export type ModelLiveStatus =
  | { state: "streaming" }
  | { state: "committed"; fact_seq: number }
  | { state: "abandoned" };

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
  rawLength: number;
  encodedBytes: number;
  status: ModelLiveStatus;
}

const utf8Decoder = new TextDecoder("utf-8", { fatal: true });
const DELTA_BLOCK_KINDS = ["text", "reasoning", "tool_call"] as const;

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

function readVarint(bytes: Uint8Array, pos: number): { value: number; nextPos: number } {
  let value = 0;
  // Eight base-128 digits cover every exact JavaScript integer.
  for (let scale = 1; scale <= 2 ** 49; scale *= 128) {
    const byte = bytes[pos++];
    if (byte === undefined) {
      throw new Error("Truncated varint in model attempt prefix");
    }
    value += (byte & 0x7f) * scale;
    if ((byte & 0x80) === 0) {
      if (scale !== 1 && byte === 0) {
        throw new Error("Noncanonical varint trailing zero byte");
      }
      if (!Number.isSafeInteger(value)) {
        throw new Error("Varint exceeds JS safe integer bound");
      }
      return { value, nextPos: pos };
    }
  }
  throw new Error("Varint exceeds JS safe integer bound");
}

export function computeEncodedLengthFromRaw(rawBytes: number): number {
  if (rawBytes === 0) return 64 + 4096;
  const fullChunks = Math.floor(rawBytes / RAW_CHUNK_BYTES);
  const rem = rawBytes % RAW_CHUNK_BYTES;
  let sum = fullChunks * (Math.ceil(RAW_CHUNK_BYTES / 3) * 4 + 3);
  if (rem > 0) {
    sum += Math.ceil(rem / 3) * 4 + 3;
  }
  return sum + 64 + 4096;
}

function applyJsonEvent(blocks: Map<number, DecodedLiveBlock>, ev: Record<string, unknown>): void {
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
    throw new Error("Content deltas require a compact binary tag");
  }
  if (type === "content_finished" || "ContentFinished" in ev) {
    const inner = ("ContentFinished" in ev ? ev.ContentFinished : ev) as Record<string, unknown>;
    const idx = Number(inner.index ?? 0);
    const existing = blocks.get(idx);
    if (existing) existing.finished = true;
  }
}

/**
 * Incremental compact-prefix accumulator: avoids O(n^2) raw buffer reallocation across revisions
 * and retains only active block text + decoded event count rather than historical raw/event copies.
 */
class PrefixAccumulator {
  #totalRawBytes = 0;
  readonly #pendingChunks: Uint8Array[] = [];
  #eventCount = 0;
  readonly #blocks = new Map<number, DecodedLiveBlock>();

  get rawLength(): number {
    return this.#totalRawBytes;
  }

  appendPage(chunk: Uint8Array): void {
    if (chunk.byteLength === 0) return;
    if (chunk.byteLength > RAW_CHUNK_BYTES) {
      throw new Error("Noncanonical prefix page exceeds RAW_CHUNK_BYTES");
    }
    const nextTotal = this.#totalRawBytes + chunk.byteLength;
    if (computeEncodedLengthFromRaw(nextTotal) - 4096 > STREAM_BYTES) {
      throw new Error("Model attempt prefix capacity exceeded");
    }
    this.#pendingChunks.push(chunk);
    this.#totalRawBytes = nextTotal;
  }

  #drainBuffer(): Uint8Array {
    if (this.#pendingChunks.length === 0) return new Uint8Array(0);
    if (this.#pendingChunks.length === 1) {
      const single = this.#pendingChunks[0]!;
      this.#pendingChunks.length = 0;
      return single;
    }
    let len = 0;
    for (const c of this.#pendingChunks) {
      len += c.byteLength;
    }
    const out = new Uint8Array(len);
    let offset = 0;
    for (const c of this.#pendingChunks) {
      out.set(c, offset);
      offset += c.byteLength;
    }
    this.#pendingChunks.length = 0;
    return out;
  }

  decodeAvailableBlocks(): DecodedLiveBlock[] {
    const buf = this.#drainBuffer();
    let pos = 0;
    while (pos < buf.byteLength) {
      const d = readVarint(buf, pos);
      pos = d.nextPos;
      const tag = buf[pos];
      if (tag === undefined) {
        throw new Error("Truncated event tag in model prefix");
      }
      pos += 1;
      let blockIndex = 0;
      if (tag !== 0) {
        const idxVar = readVarint(buf, pos);
        blockIndex = idxVar.value;
        if (blockIndex > 0xffffffff) throw new Error("Model block index exceeds u32");
        pos = idxVar.nextPos;
      }
      const lenVar = readVarint(buf, pos);
      const bodyLen = lenVar.value;
      pos = lenVar.nextPos;
      if (bodyLen > STREAM_BYTES || pos + bodyLen > buf.byteLength) {
        throw new Error("Truncated or oversized record body in model prefix");
      }
      const slice = buf.subarray(pos, pos + bodyLen);
      pos += bodyLen;

      const text = utf8Decoder.decode(slice);
      if (tag === 0) {
        applyJsonEvent(this.#blocks, JSON.parse(text));
      } else {
        const kind = DELTA_BLOCK_KINDS[tag - 1];
        if (!kind) throw new Error(`Unknown compact model event tag: ${tag}`);
        const block = this.#blocks.get(blockIndex);
        if (block) {
          if (block.kind !== kind) throw new Error("ContentDelta block type mismatch");
          block.text += text;
        } else {
          this.#blocks.set(blockIndex, { index: blockIndex, kind, text, finished: false });
        }
      }
      this.#eventCount += 1;
    }
    return [...this.#blocks.values()].sort((a, b) => a.index - b.index);
  }

  decodeToExpectedEvents(expectedEvents: number): {
    eventCount: number;
    blocks: DecodedLiveBlock[];
    encodedBytes: number;
  } {
    const blocks = this.decodeAvailableBlocks();
    if (this.#eventCount !== expectedEvents) {
      throw new Error(
        `Model prefix event count mismatch: decoded ${this.#eventCount}, expected ${expectedEvents}`,
      );
    }
    return {
      eventCount: this.#eventCount,
      blocks: blocks.map(block => ({ ...block })),
      encodedBytes: computeEncodedLengthFromRaw(this.#totalRawBytes),
    };
  }
}

function appendTranscriptText(message: {text: string; reasoning: string}, blocks: readonly DecodedLiveBlock[]) {
  for (const block of blocks) {
    if (block.kind === "text") message.text += block.text;
    else if (block.kind === "reasoning") message.reasoning += block.text;
  }
}

export function decodeSettledAttempt(attempt: unknown): { text: string; reasoning: string } {
  const message = {text: "", reasoning: ""};
  const chunks = (attempt as { chunks?: unknown } | null)?.chunks;
  if (!Array.isArray(chunks) || !chunks.length) return message;
  const prefix = new PrefixAccumulator();
  try {
    for (const chunk of chunks) {
      if (typeof chunk !== "string") continue;
      if (chunk.length > 192 * 1024) return message;
      prefix.appendPage(decodeBase64Strict(chunk));
    }
    appendTranscriptText(message, prefix.decodeAvailableBlocks());
  } catch {
    // An unreadable durable prefix has no transcript text.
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
 * raw byte continuity, and EOF completeness.
 */
export class ModelLiveDecoder {
  #header: ModelLivePage | null = null;
  #pages = 0;
  #prefix = new PrefixAccumulator();
  #last: {
    session_id: string;
    turn_id: string;
    effect_id: string;
    purpose: ModelEventPurpose;
    revision: number;
    status: ModelLiveStatus;
  } | null = null;

  resetForReconnect(): void {
    this.#header = null;
    this.#pages = 0;
    this.#prefix = new PrefixAccumulator();
    this.#last = null;
  }

  push(page: ModelLivePage, pageData: Uint8Array): ModelLiveSnapshot | null {
    if (
      page.revision <= 0 ||
      page.count <= 0 ||
      page.count > 256 ||
      page.index !== this.#pages ||
      page.encoded_bytes > MAXIMUM_MODEL_ATTEMPT_BYTES + 4096 ||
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
      } else if (page.offset !== this.#prefix.rawLength) {
        throw new Error(
          `ModelLivePage offset continuity mismatch: got ${page.offset}, expected ${this.#prefix.rawLength}`,
        );
      }
    }

    if (this.#prefix.rawLength + pageData.byteLength > page.encoded_bytes) {
      throw new Error("Accumulated page data exceeds declared encoded_bytes");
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
        (this.#header.status.state === "committed" && page.status.state === "committed" &&
          this.#header.status.fact_seq !== page.status.fact_seq))
    ) {
      throw new Error("Inconsistent multi-page ModelLivePage header");
    }
    if (this.#header === null) {
      this.#header = page;
    }
    if (pageData.length === 0 && this.#header.count !== 1) {
      throw new Error("Empty data page is only permitted on single-page snapshots");
    }

    this.#prefix.appendPage(pageData);
    this.#pages += 1;
    if (this.#pages !== this.#header.count) {
      return null;
    }

    const completedHeader = this.#header;
    this.#header = null;
    this.#pages = 0;

    const decoded = this.#prefix.decodeToExpectedEvents(completedHeader.events);
    if (decoded.encodedBytes !== completedHeader.encoded_bytes) {
      throw new Error(
        `Encoded byte reservation mismatch: computed ${decoded.encodedBytes}, header ${completedHeader.encoded_bytes}`,
      );
    }

    const snapshot: ModelLiveSnapshot = {
      session_id: completedHeader.session_id,
      turn_id: completedHeader.turn_id,
      effect_id: completedHeader.effect_id,
      purpose: completedHeader.purpose,
      revision: completedHeader.revision,
      eventCount: decoded.eventCount,
      blocks: decoded.blocks,
      rawLength: this.#prefix.rawLength,
      encodedBytes: decoded.encodedBytes,
      status: completedHeader.status,
    };

    this.#last = {
      session_id: snapshot.session_id,
      turn_id: snapshot.turn_id,
      effect_id: snapshot.effect_id,
      purpose: snapshot.purpose,
      revision: snapshot.revision,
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
  #durableWatermarkSeq = 0;
  readonly #settledEffects = new Set<string>();
  readonly #liveByEffect = new Map<string, {message: LiveMessage; committedAt?: number}>();

  applyLiveSnapshot(snapshot: ModelLiveSnapshot): void {
    if (snapshot.purpose !== "conversation") return;
    if (snapshot.status.state === "abandoned") {
      this.#liveByEffect.delete(snapshot.effect_id);
      return;
    }
    if (
      this.#settledEffects.has(snapshot.effect_id) ||
      (snapshot.status.state === "committed" &&
        this.#durableWatermarkSeq >= snapshot.status.fact_seq)
    ) {
      this.#liveByEffect.delete(snapshot.effect_id);
      return;
    }
    const committedAt = snapshot.status.state === "committed" ? snapshot.status.fact_seq : undefined;
    if (committedAt !== undefined && snapshot.eventCount === 0) {
      const current = this.#liveByEffect.get(snapshot.effect_id);
      if (current) current.committedAt = committedAt;
      return;
    }
    const message = {effectId:snapshot.effect_id, turnId:snapshot.turn_id, text:"", reasoning:""};
    appendTranscriptText(message, snapshot.blocks);
    this.#liveByEffect.set(snapshot.effect_id, {message, committedAt});
  }

  markDurableSettled(effectId: string, durableWatermarkSeq: number): void {
    if (durableWatermarkSeq > this.#durableWatermarkSeq) {
      this.#durableWatermarkSeq = durableWatermarkSeq;
    }
    this.#settledEffects.add(effectId);
    this.#liveByEffect.delete(effectId);
    for (const [id, live] of this.#liveByEffect) {
      if (live.committedAt !== undefined && live.committedAt <= this.#durableWatermarkSeq) {
        this.#liveByEffect.delete(id);
      }
    }
  }

  visibleLiveMessages(): LiveMessage[] {
    return Array.from(this.#liveByEffect.values(), live => live.message);
  }
}
