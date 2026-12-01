/**
 * Exact TypeScript implementation of RSIversi's `ModelLiveDecoder`, `ModelPrefixDecoder`,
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
  data: string;
  status: ModelLiveStatus;
}

export type NormalizedLanguageEvent =
  | {
      type: "content_started";
      index: number;
      content:
        | { type: "text" }
        | { type: "reasoning" }
        | { type: "tool_call"; id: string; name: string; kind?: string };
    }
  | {
      type: "content_delta";
      index: number;
      delta:
        | { type: "text"; text: string }
        | { type: "reasoning"; text: string }
        | { type: "tool_arguments"; arguments: string };
    }
  | { type: "content_finished"; index: number }
  | { type: "finished"; reason: string; replay?: unknown }
  | { type: "failed"; code?: string; message?: string }
  | Record<string, unknown>;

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

export function decodeBase64Strict(b64: string): Uint8Array {
  if (b64.length === 0) return new Uint8Array(0);
  if (b64.length % 4 !== 0 || /[^A-Za-z0-9+/=]/.test(b64)) {
    throw new Error("Invalid canonical base64 string");
  }
  const padMatch = /=+$/.exec(b64);
  if (padMatch && padMatch[0].length > 2) {
    throw new Error("Invalid base64 padding");
  }
  if (b64.indexOf("=") !== -1 && b64.indexOf("=") < b64.length - (padMatch?.[0].length ?? 0)) {
    throw new Error("Mid-stream base64 padding is forbidden");
  }
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  if (encodeBase64Canonical(out) !== b64) {
    throw new Error("Noncanonical base64 trailing bits");
  }
  return out;
}

export function encodeBase64Canonical(bytes: Uint8Array): string {
  if (bytes.byteLength === 0) return "";
  let binary = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.byteLength; i += step) {
    binary += String.fromCharCode(...bytes.subarray(i, i + step));
  }
  return btoa(binary);
}

function readVarint(bytes: Uint8Array, pos: number): { value: number; nextPos: number } {
  let result = 0n;
  let shift = 0n;
  let cursor = pos;
  for (let step = 0; step < 10; step++) {
    const byte = bytes[cursor];
    if (byte === undefined) {
      throw new Error("Truncated varint in model attempt prefix");
    }
    cursor += 1;
    if (shift === 63n && byte > 1) {
      throw new Error("Varint u64 overflow");
    }
    result |= BigInt(byte & 0x7f) << shift;
    if ((byte & 0x80) === 0) {
      if (shift !== 0n && byte === 0) {
        throw new Error("Noncanonical varint trailing zero byte");
      }
      if (result > BigInt(Number.MAX_SAFE_INTEGER)) {
        throw new Error("Varint exceeds JS safe integer bound");
      }
      return { value: Number(result), nextPos: cursor };
    }
    shift += 7n;
  }
  throw new Error("Unterminated varint");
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

function applyEventToBlocks(blocks: Map<number, DecodedLiveBlock>, rawEvent: NormalizedLanguageEvent): void {
  const ev = rawEvent as Record<string, unknown>;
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
    const idx = Number(ev.index ?? 0);
    const delta = ev.delta as Record<string, unknown>;
    let block = blocks.get(idx);
    if (!block) {
      const kind =
        delta.type === "reasoning"
          ? "reasoning"
          : delta.type === "tool_arguments"
            ? "tool_call"
            : "text";
      block = { index: idx, kind, text: "", finished: false };
      blocks.set(idx, block);
    }
    if (delta.type === "text" && typeof delta.text === "string") {
      if (block.kind !== "text") throw new Error("ContentDelta block type mismatch");
      block.text += delta.text;
    } else if (delta.type === "reasoning" && typeof delta.text === "string") {
      if (block.kind !== "reasoning") throw new Error("ContentDelta block type mismatch");
      block.text += delta.text;
    } else if (delta.type === "tool_arguments" && typeof delta.arguments === "string") {
      if (block.kind !== "tool_call") throw new Error("ContentDelta block type mismatch");
      block.text += delta.arguments;
    }
    return;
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

  appendPage(b64Page: string): void {
    if (b64Page.length === 0) return;
    if (b64Page.length > 192 * 1024) {
      throw new Error("ModelLivePage data exceeds 192 KiB");
    }
    const chunk = decodeBase64Strict(b64Page);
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

      let event: NormalizedLanguageEvent;
      if (tag === 0) {
        const jsonStr = utf8Decoder.decode(slice);
        event = JSON.parse(jsonStr) as NormalizedLanguageEvent;
      } else {
        const text = utf8Decoder.decode(slice);
        if (tag === 1) {
          event = { type: "content_delta", index: blockIndex, delta: { type: "text", text } };
        } else if (tag === 2) {
          event = { type: "content_delta", index: blockIndex, delta: { type: "reasoning", text } };
        } else if (tag === 3) {
          event = {
            type: "content_delta",
            index: blockIndex,
            delta: { type: "tool_arguments", arguments: text },
          };
        } else {
          throw new Error(`Unknown compact model event tag: ${tag}`);
        }
      }
      applyEventToBlocks(this.#blocks, event);
      this.#eventCount += 1;
    }
    return [...this.#blocks.values()]
      .sort((a, b) => a.index - b.index)
      .map(b => ({ ...b }));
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
      blocks,
      encodedBytes: computeEncodedLengthFromRaw(this.#totalRawBytes),
    };
  }
}

export class ModelPrefixDecoder {
  readonly #acc = new PrefixAccumulator();

  appendChunk(b64Chunk: string): void {
    this.#acc.appendPage(b64Chunk);
  }

  blocks(): DecodedLiveBlock[] {
    return this.#acc.decodeAvailableBlocks();
  }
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
  #bytes = 0;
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
    this.#bytes = 0;
    this.#prefix = new PrefixAccumulator();
    this.#last = null;
  }

  push(inputPage: ModelLivePage): ModelLiveSnapshot | null {
    const page: ModelLivePage = { ...inputPage, status: { ...inputPage.status } };
    if (
      page.revision <= 0 ||
      page.count <= 0 ||
      page.count > 256 ||
      page.index !== this.#pages ||
      page.data.length > 192 * 1024 ||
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

    this.#bytes += page.data.length;
    if (this.#bytes > page.encoded_bytes) {
      throw new Error("Accumulated page data exceeds declared encoded_bytes");
    }

    const pageData = page.data;
    const normalizedHeader: ModelLivePage = { ...page, index: 0, data: "" };
    if (
      this.#header !== null &&
      (this.#header.session_id !== normalizedHeader.session_id ||
        this.#header.turn_id !== normalizedHeader.turn_id ||
        this.#header.effect_id !== normalizedHeader.effect_id ||
        this.#header.purpose !== normalizedHeader.purpose ||
        this.#header.revision !== normalizedHeader.revision ||
        this.#header.offset !== normalizedHeader.offset ||
        this.#header.count !== normalizedHeader.count ||
        this.#header.events !== normalizedHeader.events ||
        this.#header.encoded_bytes !== normalizedHeader.encoded_bytes ||
        JSON.stringify(this.#header.status) !== JSON.stringify(normalizedHeader.status))
    ) {
      throw new Error("Inconsistent multi-page ModelLivePage header");
    }
    if (this.#header === null) {
      this.#header = normalizedHeader;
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
    this.#bytes = 0;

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

/**
 * Coordinates live `ModelLiveSnapshot` streaming with durable `History` / `Observe` watermarks
 * without duplicating settled transcript text: `Streaming -> Committed { fact_seq } -> Durable`
 * produces ZERO text drop and ZERO duplicate ghosting, and `Abandoned` immediately discards
 * uncommitted live output.
 */
export class LiveTurnReconciler {
  #durableWatermarkSeq = 0;
  readonly #settledEffects = new Set<string>();
  readonly #liveByEffect = new Map<string, ModelLiveSnapshot>();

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
    this.#liveByEffect.set(snapshot.effect_id, snapshot);
  }

  markDurableSettled(effectId: string, durableWatermarkSeq: number): void {
    if (durableWatermarkSeq > this.#durableWatermarkSeq) {
      this.#durableWatermarkSeq = durableWatermarkSeq;
    }
    this.#settledEffects.add(effectId);
    this.#liveByEffect.delete(effectId);
    for (const [id, live] of this.#liveByEffect) {
      if (live.status.state === "committed" && live.status.fact_seq <= this.#durableWatermarkSeq) {
        this.#liveByEffect.delete(id);
      }
    }
  }

  visibleLiveMessages(): Array<{
    effectId: string;
    turnId: string;
    text: string;
    reasoning: string;
  }> {
    const out: Array<{
      effectId: string;
      turnId: string;
      text: string;
      reasoning: string;
    }> = [];

    for (const live of this.#liveByEffect.values()) {
      if (this.#settledEffects.has(live.effect_id)) continue;
      const text = live.blocks
        .filter(b => b.kind === "text")
        .map(b => b.text)
        .join("");
      const reasoning = live.blocks
        .filter(b => b.kind === "reasoning")
        .map(b => b.text)
        .join("");
      out.push({
        effectId: live.effect_id,
        turnId: live.turn_id,
        text,
        reasoning,
      });
    }

    return out;
  }
}
