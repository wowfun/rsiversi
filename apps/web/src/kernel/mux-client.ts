/**
 * Multiplexed `/api/v2/mux` (`rsi-mux-v2`) WebSocket client & HTTP fallback matching `crates/rsi-api/protocol/src/mux.rs`.
 * JSON envelopes travel as native WebSocket Text frames (zero browser TextEncoder/TextDecoder);
 * raw binary attachments travel as bounded <= 64 KiB BinaryChunk (`0x8a`) frames.
 */

import { API_PROTOCOL } from "./wire-contracts.ts";

const MAX_FRAME = 64 * 1024;
export const MUX_HEADER_BYTES = 13;
export const MUX_BINARY_CHUNK_HEADER_BYTES = 5;
export const MUX_STREAM_INITIAL_CREDITS = 64;
export const MUX_CREDIT_REPLENISH_ITEMS = 32;

export const MuxFrameKind = {
  OpenCall: 0x01,
  BeginCall: 0x02,
  CallData: 0x03,
  CallFinish: 0x04,
  AbortPending: 0x05,
  GrantCredit: 0x06,
  CloseStream: 0x07,

  ReplyOk: 0x81,
  ReplyDomainError: 0x82,
  ReplyApiError: 0x83,
  StreamReady: 0x84,
  StreamItem: 0x85,
  StreamDomainError: 0x86,
  StreamApiError: 0x87,
  StreamEnd: 0x88,
  PendingAborted: 0x89,
  BinaryChunk: 0x8a,

  TextBegin: 0x90,
  TextMore: 0x91,
  TextEnd: 0x92,
} as const;

export type MuxFrameKindByte = (typeof MuxFrameKind)[keyof typeof MuxFrameKind];

export interface DecodedMuxFrame {
  kind: MuxFrameKindByte;
  muxId: number;
  jsonBytes: Uint8Array;
  binaryBytes: Uint8Array<ArrayBuffer>;
}

interface MuxPayload {
  jsonText: string;
  binaryBytes: Uint8Array<ArrayBuffer>;
}

interface ReceivedFrame extends MuxPayload {
  kind: MuxFrameKindByte;
  muxId: number;
}

const utf8Encoder = new TextEncoder();
const emptyPayload = new Uint8Array(0);

export async function sha256Hex(bytes: Uint8Array): Promise<string> {
  const input = bytes.buffer instanceof ArrayBuffer
    ? bytes as Uint8Array<ArrayBuffer>
    : new Uint8Array(bytes);
  return new Uint8Array(await crypto.subtle.digest("SHA-256", input)).toHex();
}

export function randomHex(byteCount = 16): string {
  return crypto.getRandomValues(new Uint8Array(byteCount)).toHex();
}

export function encodeMuxFrame(
  kind: MuxFrameKindByte,
  muxId: number,
  jsonBytes: Uint8Array = emptyPayload,
  binaryBytes: Uint8Array = emptyPayload,
): Uint8Array<ArrayBuffer> {
  if (!Number.isInteger(muxId) || muxId <= 0 || muxId > 0xffff_ffff) {
    throw new RangeError(`Invalid muxId: ${muxId}`);
  }
  const out = new Uint8Array(MUX_HEADER_BYTES + jsonBytes.byteLength + binaryBytes.byteLength);
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);
  out[0] = kind;
  view.setUint32(1, muxId, false);
  view.setUint32(5, jsonBytes.byteLength, false);
  view.setUint32(9, binaryBytes.byteLength, false);
  out.set(jsonBytes, MUX_HEADER_BYTES);
  out.set(binaryBytes, MUX_HEADER_BYTES + jsonBytes.byteLength);
  return out;
}

/** A chunked call has exactly one dispatch point, after the last data frame. */
export function sendMuxChunks(send: (frame: Uint8Array<ArrayBuffer>) => void, id: number, path: string, bytes: Uint8Array) {
  send(encodeMuxFrame(MuxFrameKind.BeginCall, id, encodeJsonPayload({path, content_length: bytes.length})));
  const size = MAX_FRAME - MUX_HEADER_BYTES;
  for (let i = 0; i < bytes.length; i += size) {
    send(encodeMuxFrame(MuxFrameKind.CallData, id, emptyPayload, bytes.subarray(i, i + size)));
  }
  send(encodeMuxFrame(MuxFrameKind.CallFinish, id));
}

export function decodeMuxFrame(raw: ArrayBuffer | Uint8Array<ArrayBuffer>): DecodedMuxFrame {
  const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
  if (bytes.byteLength < MUX_HEADER_BYTES) {
    throw new Error("Truncated /api/v2/mux frame header");
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const kind = bytes[0] as MuxFrameKindByte;
  const muxId = view.getUint32(1, false);
  const jsonLen = view.getUint32(5, false);
  const binLen = view.getUint32(9, false);
  if (muxId === 0 || MUX_HEADER_BYTES + jsonLen + binLen !== bytes.byteLength) {
    throw new Error("Malformed /api/v2/mux frame lengths");
  }
  return {
    kind,
    muxId,
    jsonBytes: bytes.subarray(MUX_HEADER_BYTES, MUX_HEADER_BYTES + jsonLen),
    binaryBytes: bytes.subarray(MUX_HEADER_BYTES + jsonLen),
  };
}

export function encodeJsonPayload(payload: unknown): Uint8Array {
  if (payload instanceof Uint8Array) {
    return payload;
  }
  return utf8Encoder.encode(JSON.stringify(payload === undefined ? {} : payload));
}

export function parseFrameJson<T = unknown>({jsonText}: Pick<MuxPayload, "jsonText">): T {
  return (jsonText ? JSON.parse(jsonText) : null) as T;
}

export class MuxCallError extends Error {
  readonly kind: "api" | "domain" | "outcome_unknown" | "disconnected" | "unauthorized";
  readonly detail: unknown;

  constructor(
    kind: MuxCallError["kind"],
    message: string,
    detail?: unknown,
  ) {
    super(message);
    this.name = "MuxCallError";
    this.kind = kind;
    this.detail = detail;
  }
}

function streamError(error: unknown): MuxCallError {
  return error instanceof MuxCallError ? error
    : new MuxCallError("api", error instanceof Error ? error.message : String(error), error);
}

export interface MuxSubscriptionHandlers<T = unknown> {
  onItem: (item: T, binaryBytes: Uint8Array) => void | Promise<void>;
  onError?: (err: MuxCallError) => void;
  onEnd?: () => void | Promise<void>;
}

interface PendingReply {
  partial?: PendingTextAssembly | PendingBinaryAssembly;
}

interface PendingCall extends PendingReply {
  detachAbort?: () => void;
  isMutation: boolean;
  resolve: (res: MuxPayload) => void;
  reject: (err: MuxCallError) => void;
}

interface ActiveStream extends PendingReply {
  deliveredSinceReplenish: number;
  queued?: ReceivedFrame[];
  closed: boolean;
  handlers: MuxSubscriptionHandlers<unknown>;
}

type Operation = PendingCall | ActiveStream;

interface PendingTextAssembly {
  kind: MuxFrameKindByte;
  binaryLen: number;
  chunks: string[];
}

interface PendingBinaryAssembly {
  kind: MuxFrameKindByte;
  jsonText: string;
  expectedBytes: number;
  receivedBytes: number;
  buffer: Uint8Array<ArrayBuffer> | null;
}

type DiagnosticKind = "connected" | "disconnected" | "domain" | "api" | "outcome_unknown" | "stream";
interface DiagnosticEvent { at: number; kind: DiagnosticKind }

export class LocalDiagnostics {
  readonly events: DiagnosticEvent[] = [];
  onEvent?: (event: DiagnosticEvent) => void;

  record(kind: DiagnosticKind) {
    if (this.events.length === 100) this.events.shift();
    const event = {at: Date.now(), kind};
    this.events.push(event);
    this.onEvent?.(event);
  }
}

function connectionId(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{32}$/.test(value);
}

type StatusListener = (connected: boolean, signInRequired: boolean) => void;

type MuxIdentity = { deviceId: string; hostEpoch: string };

function muxProtocol({deviceId, hostEpoch}: MuxIdentity): string {
  return `rsi-mux-v2.${deviceId}.${hostEpoch}`;
}

export interface MuxPreconnection {
  subprotocol: string;
  socket: WebSocket;
}

export class MuxClient {
  diagnostics?: LocalDiagnostics;
  #ws: WebSocket | null = null;
  #connectedSince?: number;
  #connecting?: {ready: Promise<void>; cancel: AbortController};
  #closedExplicitly = false;
  #reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  #reconnectAttempt = 0;
  #nextId = 1;
  #deviceId: string | null = null;
  #hostEpoch: string | null = null;
  readonly #operations = new Map<number, Operation>();
  readonly #statusListeners = new Set<StatusListener>();

  get connected(): boolean {
    return this.#ws !== null && this.#ws.readyState === WebSocket.OPEN;
  }

  get connectedSince(): number | undefined {
    return this.connected ? this.#connectedSince : undefined;
  }

  get hostEpoch(): string | null {
    return this.#hostEpoch;
  }

  get deviceId(): string | null {
    return this.#deviceId;
  }

  onStatusChange(listener: StatusListener): () => void {
    this.#statusListeners.add(listener);
    return () => {
      this.#statusListeners.delete(listener);
    };
  }

  #notifyStatus(status: "connected" | "disconnected" | "unauthorized"): void {
    const connected = status === "connected";
    this.diagnostics?.record(connected ? "connected" : "disconnected");
    for (const fn of this.#statusListeners) {
      fn(connected, status === "unauthorized");
    }
  }

  async ensureHostEpoch(signal?: AbortSignal): Promise<string> {
    if (this.#hostEpoch) return this.#hostEpoch;
    const description = await this.httpCall<{ wire_version: number; host_epoch: string }>(
      `/api/v2/${API_PROTOCOL}/connection/describe/1/read`,
      { wire_version: 2 },
      signal,
      false,
    );
    if (description?.wire_version !== 2 || !connectionId(description.host_epoch)) {
      throw new Error("Failed to resolve running host_epoch");
    }
    this.#hostEpoch = description.host_epoch;
    return this.#hostEpoch;
  }

  seedIdentity(identity: MuxIdentity): void {
    if (!connectionId(identity.deviceId) || !connectionId(identity.hostEpoch)) return;
    this.#deviceId = identity.deviceId;
    this.#hostEpoch = identity.hostEpoch;
  }

  peekBootstrapIdentity(): MuxIdentity | undefined {
    return this.#deviceId && this.#hostEpoch
      ? { deviceId: this.#deviceId, hostEpoch: this.#hostEpoch }
      : undefined;
  }

  async bootstrapIdentity(signal?: AbortSignal): Promise<MuxIdentity> {
    if (this.#deviceId) {
      return { deviceId: this.#deviceId, hostEpoch: this.#hostEpoch ?? await this.ensureHostEpoch(signal) };
    }
    const caller = await this.httpCall<{kind:string; device_id?:string}>(
      `/api/v2/${API_PROTOCOL}/connection/caller/1/read`, {}, signal,
    );
    if (caller?.kind !== "device" || !connectionId(caller.device_id) || !this.#hostEpoch) {
      throw new Error("Failed to resolve authenticated browser device");
    }
    this.#deviceId = caller.device_id;
    return { deviceId:this.#deviceId, hostEpoch:this.#hostEpoch };
  }

  async connect(preconnected?: MuxPreconnection): Promise<void> {
    this.#closedExplicitly = false;
    if (this.connected) return;
    if (this.#connecting) return this.#connecting.ready;
    this.#cancelRetry();
    const identity = this.peekBootstrapIdentity();
    if (preconnected && (!identity || preconnected.subprotocol !== muxProtocol(identity))) {
      preconnected.socket.close();
      preconnected = undefined;
    }
    if (preconnected && preconnected.socket.readyState === WebSocket.OPEN) {
      this.#adopt(preconnected.socket);
      return;
    }

    const cancel = new AbortController();
    const ready = this.#handshake(identity, preconnected?.socket, cancel.signal).catch(err => {
      if (cancel.signal.aborted) return;
      if (err instanceof MuxCallError && err.kind === "unauthorized") {
        this.#notifyStatus("unauthorized");
      } else {
        this.#scheduleReconnect();
      }
      throw err;
    }).finally(() => {
      if (this.#connecting?.cancel === cancel) this.#connecting = undefined;
    });
    this.#connecting = {ready, cancel};
    return ready;
  }

  async #handshake(identity: MuxIdentity | undefined, pending: WebSocket | undefined, signal: AbortSignal) {
    const target = identity ?? await this.bootstrapIdentity(signal);
    if (signal.aborted || typeof WebSocket === "undefined" || typeof location === "undefined") return;
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const ws = pending && pending.readyState === WebSocket.CONNECTING
      ? pending
      : new WebSocket(`${proto}//${location.host}/api/v2/mux`, [muxProtocol(target)]);
    return new Promise<void>((resolve, reject) => {
      const cancel = () => {
        cleanup();
        ws.close();
        resolve();
      };
      const onOpen = () => {
        cleanup();
        this.#adopt(ws);
        resolve();
      };
      const onError = () => {
        cleanup();
        if (this.#hostEpoch === target.hostEpoch) this.#hostEpoch = null;
        reject(new Error("WebSocket /api/v2/mux handshake failed"));
      };
      function cleanup() {
        signal.removeEventListener("abort", cancel);
        ws.removeEventListener("open", onOpen);
        ws.removeEventListener("error", onError);
      }
      signal.addEventListener("abort", cancel);
      ws.addEventListener("open", onOpen);
      ws.addEventListener("error", onError);
    });
  }

  #cancelRetry(): void {
    if (this.#reconnectTimer === null) return;
    clearTimeout(this.#reconnectTimer);
    this.#reconnectTimer = null;
    if (typeof window !== "undefined") window.removeEventListener("online", this.#retry);
  }

  #retry = (online?: Event): void => {
    this.#cancelRetry();
    if (this.#closedExplicitly || this.connected) return;
    if (online) this.#reconnectAttempt = 0;
    void this.connect().catch(() => {
      // connect handles failed attempts and sign-in notifications.
    });
  };

  #scheduleReconnect(): void {
    if (this.#closedExplicitly || this.#reconnectTimer !== null) return;
    const delayMs = 500 * 2 ** Math.min(4, this.#reconnectAttempt);
    this.#reconnectAttempt += 1;
    this.#reconnectTimer = setTimeout(this.#retry, delayMs);
    if (typeof window !== "undefined") window.addEventListener("online", this.#retry);
  }

  #adopt(ws: WebSocket): void {
    ws.binaryType = "arraybuffer";
    this.#reconnectAttempt = 0;
    if (this.#ws) this.#disconnect();
    this.#ws = ws;
    this.#connectedSince = Date.now();
    ws.addEventListener("message", ev => {
      if (ws !== this.#ws) return;
      if (typeof ev.data === "string") {
        this.#handleTextMessage(ev.data);
      } else if (ev.data instanceof ArrayBuffer) {
        this.#handleBinaryMessage(ev.data);
      }
    });
    ws.addEventListener("close", () => {
      if (ws !== this.#ws) return;
      this.#disconnect();
      this.#notifyStatus("disconnected");
      this.#scheduleReconnect();
    });
    this.#notifyStatus("connected");
  }

  #disconnect(): void {
    this.#ws = null;
    this.#connectedSince = undefined;
    for (const op of this.#operations.values()) {
      op.partial = undefined;
      if ("handlers" in op) {
        op.closed = true;
        op.queued = undefined;
        op.handlers.onError?.(new MuxCallError("disconnected", "Mux stream disconnected"));
      } else {
        op.detachAbort?.();
        if (op.isMutation) {
          this.diagnostics?.record("outcome_unknown");
          op.reject(new MuxCallError(
            "outcome_unknown",
            "Connection closed after mutation dispatch; reconcile domain state before retrying.",
          ));
        } else {
          op.reject(new MuxCallError("disconnected", "Mux connection closed"));
        }
      }
    }
    this.#operations.clear();
  }

  #handleTextMessage(raw: string): void {
    const nl = raw.indexOf("\n");
    if (nl < 4) return;
    if (raw[2] !== ":") return;
    const kind = Number.parseInt(raw.slice(0, 2), 16) as MuxFrameKindByte;
    if (kind === MuxFrameKind.StreamReady) return;
    const head = raw.slice(3, nl);
    if (kind === MuxFrameKind.TextBegin) {
      const parts = head.split(":");
      if (parts.length !== 3) return;
      const op = this.#operations.get(Number(parts[1]));
      if (!op) return;
      op.partial = {
        kind: Number.parseInt(parts[0]!, 16) as MuxFrameKindByte,
        binaryLen: Number(parts[2]),
        chunks: [raw.slice(nl + 1)],
      };
      return;
    }

    const colon = head.indexOf(":");
    const muxId = Number(colon === -1 ? head : head.slice(0, colon));
    const op = this.#operations.get(muxId);
    if (!op) return;
    const body = raw.slice(nl + 1);
    if (kind === MuxFrameKind.TextMore || kind === MuxFrameKind.TextEnd) {
      const text = op.partial;
      if (!text || !("chunks" in text)) return;
      text.chunks.push(body);
      if (kind === MuxFrameKind.TextEnd) {
        op.partial = undefined;
        this.#completeTextPhase(op, text.kind, muxId, text.binaryLen, text.chunks.join(""));
      }
      return;
    }
    const binaryLen = colon === -1 ? 0 : Number(head.slice(colon + 1));
    this.#completeTextPhase(op, kind, muxId, binaryLen, body);
  }

  #completeTextPhase(
    op: Operation,
    kind: MuxFrameKindByte,
    muxId: number,
    binaryLen: number,
    jsonText: string,
  ): void {
    if (binaryLen === 0) {
      this.#handleFrame(op, {kind, muxId, jsonText, binaryBytes: emptyPayload});
      return;
    }
    if (!Number.isInteger(binaryLen) || binaryLen < 0) return;
    op.partial = {kind, jsonText, expectedBytes: binaryLen, receivedBytes: 0, buffer: null};
  }

  #handleBinaryMessage(raw: ArrayBuffer): void {
    const view = new DataView(raw);
    if (view.byteLength < MUX_BINARY_CHUNK_HEADER_BYTES || view.getUint8(0) !== MuxFrameKind.BinaryChunk) return;
    const muxId = view.getUint32(1, false);
    const op = this.#operations.get(muxId);
    const pending = op?.partial;
    if (!pending || !("expectedBytes" in pending)) return;
    let binaryBytes = new Uint8Array(raw, MUX_BINARY_CHUNK_HEADER_BYTES);
    const next = pending.receivedBytes + binaryBytes.byteLength;
    if (next > pending.expectedBytes) {
      op.partial = undefined;
      return;
    }
    if (binaryBytes.byteLength !== pending.expectedBytes) {
      const buffer = (pending.buffer ??= new Uint8Array(pending.expectedBytes));
      buffer.set(binaryBytes, pending.receivedBytes);
      if (next < pending.expectedBytes) {
        pending.receivedBytes = next;
        return;
      }
      binaryBytes = buffer;
    }
    op.partial = undefined;
    this.#handleFrame(op, {
      kind: pending.kind,
      muxId,
      jsonText: pending.jsonText,
      binaryBytes,
    });
  }

  #replenishStreamCredit(muxId: number, stream: ActiveStream): void {
    if (stream.closed) return;
    stream.deliveredSinceReplenish += 1;
    if (stream.deliveredSinceReplenish >= MUX_CREDIT_REPLENISH_ITEMS) {
      const credits = stream.deliveredSinceReplenish;
      stream.deliveredSinceReplenish = 0;
      if (this.#operations.get(muxId) === stream) {
        this.#sendText(`06:${muxId}\n{"credits":${credits}}`);
      }
    }
  }

  #stopStream(muxId: number, stream: ActiveStream): boolean {
    if (stream.closed) return false;
    stream.closed = true;
    stream.partial = undefined;
    stream.queued = undefined;
    if (this.#operations.delete(muxId)) this.#sendText(`07:${muxId}\n`);
    return true;
  }

  #failStream(muxId: number, stream: ActiveStream, err: unknown): void {
    if (!this.#stopStream(muxId, stream)) return;
    this.diagnostics?.record("stream");
    stream.handlers.onError?.(streamError(err));
  }

  #handleFrame(op: Operation, frame: ReceivedFrame): void {
    if (!("handlers" in op)) {
      const pending = op;
      this.#operations.delete(frame.muxId);
      pending.detachAbort?.();
      if (frame.kind === MuxFrameKind.ReplyOk) {
        pending.resolve(frame);
      } else if (frame.kind === MuxFrameKind.ReplyDomainError) {
        this.diagnostics?.record("domain");
        const detail = parseFrameJson<Record<string, unknown> | null>(frame);
        const msg =
          typeof detail?.message === "string"
            ? detail.message
            : typeof detail?.reason === "string"
              ? detail.reason
              : typeof detail?.kind === "string"
                ? detail.kind
                : typeof detail?.code === "string"
                  ? detail.code
                  : null;
        pending.reject(
          new MuxCallError(
            "domain",
            msg ? `Domain operation failed: ${msg}` : "Domain operation failed",
            detail,
          ),
        );
      } else {
        const detail = parseFrameJson<{ code?: string } | null>(frame);
        const code = detail?.code ?? "api_error";
        this.diagnostics?.record(code === "outcome_unknown" ? "outcome_unknown" : "api");
        pending.reject(
          new MuxCallError(
            code === "outcome_unknown" ? "outcome_unknown" : "api",
            `API failure: ${code}`,
            detail,
          ),
        );
      }
      return;
    }

    if (frame.kind !== MuxFrameKind.StreamItem) this.#operations.delete(frame.muxId);
    if (op.queued) op.queued.push(frame);
    else this.#deliverStream(op, frame);
  }

  #deliverStream(stream: ActiveStream, frame?: ReceivedFrame): void {
    while (frame && !stream.closed) {
      const {muxId, kind} = frame;
      if (kind !== MuxFrameKind.StreamItem) {
        stream.queued = undefined;
        stream.closed = true;
        if (kind === MuxFrameKind.StreamEnd) {
          try {
            stream.handlers.onEnd?.()?.catch(error => stream.handlers.onError?.(streamError(error)));
          } catch (error) {
            stream.handlers.onError?.(streamError(error));
          }
        } else {
          this.diagnostics?.record("stream");
          const domain = kind === MuxFrameKind.ReplyDomainError || kind === MuxFrameKind.StreamDomainError;
          const detail = parseFrameJson<{code?: string} | null>(frame);
          stream.handlers.onError?.(domain ? new MuxCallError("domain", "Subscription domain error", detail)
            : new MuxCallError(detail?.code === "outcome_unknown" ? "outcome_unknown" : "api", "Subscription API error", detail));
        }
        return;
      }
      try {
        const pending = stream.handlers.onItem(parseFrameJson(frame), frame.binaryBytes);
        if (pending) {
          stream.queued ??= [];
          void pending.then(() => {
            this.#replenishStreamCredit(muxId, stream);
            this.#deliverStream(stream, stream.queued?.shift());
          }, error => this.#failStream(muxId, stream, error));
          return;
        }
        this.#replenishStreamCredit(muxId, stream);
      } catch (error) {
        this.#failStream(muxId, stream, error);
        return;
      }
      if (!stream.queued) return;
      frame = stream.queued.shift();
    }
    stream.queued = undefined;
  }

  #sendText(text: string): void {
    if (this.connected) this.#ws!.send(text);
  }

  #open(path: string, payload: unknown, op: Operation): number {
    const muxId = this.#nextId;
    this.#nextId = muxId >= 0x7fff_fffe ? 1 : muxId + 1;
    const socket = this.#ws!;
    const send = (frame: string | Uint8Array<ArrayBuffer>) => {
      if (socket.readyState !== WebSocket.OPEN) throw new MuxCallError("disconnected", "Connection closed before dispatch");
      socket.send(frame);
    };
    let bytes: Uint8Array | undefined;
    this.#operations.set(muxId, op);
    try {
      if (payload instanceof Uint8Array) {
        const header = encodeJsonPayload({path});
        if (MUX_HEADER_BYTES + header.length + payload.length <= MAX_FRAME) {
          send(encodeMuxFrame(MuxFrameKind.OpenCall, muxId, header, payload));
        } else bytes = payload;
      } else {
        const head = `01:${muxId}:${path}\n`;
        const body = JSON.stringify(payload === undefined ? {} : payload);
        if ((head.length + body.length) * 3 <= MAX_FRAME) send(head + body);
        else {
          const encoded = utf8Encoder.encode(body);
          if (encoded.length + head.length <= MAX_FRAME) send(head + body);
          else bytes = encoded;
        }
      }
      if (bytes) sendMuxChunks(send, muxId, path, bytes);
    } catch (error) {
      this.#operations.delete(muxId);
      if (bytes && socket.readyState === WebSocket.OPEN) socket.send(`05:${muxId}\n`);
      throw error;
    }
    return muxId;
  }

  async callRaw(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<MuxPayload> {
    if (signal?.aborted) throw new MuxCallError("api", "Call aborted");
    const isMutation = path.endsWith("/mutation");
    if (!this.connected) {
      const jsonText = await this.#httpText(path, payload, signal, true, isMutation);
      return { jsonText, binaryBytes: emptyPayload };
    }
    return new Promise((resolve, reject) => {
      const entry: PendingCall = {isMutation, resolve, reject};
      const muxId = this.#open(path, payload, entry);
      if (signal) {
        const abort = () => {
          this.#operations.delete(muxId);
          this.#sendText(`05:${muxId}\n`);
          reject(new MuxCallError(isMutation ? "outcome_unknown" : "api", "Call aborted"));
        };
        signal.addEventListener("abort", abort, { once: true });
        entry.detachAbort = () => signal.removeEventListener("abort", abort);
      }
    });
  }

  async call<T = unknown>(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<T> {
    return parseFrameJson<T>(await this.callRaw(path, payload, signal));
  }

  subscribe<T = unknown>(
    path: string,
    payload: unknown,
    handlers: MuxSubscriptionHandlers<T>,
  ): () => void {
    if (!this.connected) {
      throw new MuxCallError("disconnected", "Mux WebSocket must be connected before subscribing");
    }
    const entry: Operation = {
      deliveredSinceReplenish: 0,
      closed: false,
      handlers: handlers as MuxSubscriptionHandlers<unknown>,
    };
    const muxId = this.#open(path, payload, entry);
    return () => { this.#stopStream(muxId, entry); };
  }

  async #httpText(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
    includeEpoch = true,
    isMutation = path.endsWith("/mutation"),
  ): Promise<string> {
    const body = payload instanceof Blob ? payload
      : payload instanceof Uint8Array ? new Uint8Array(payload) : JSON.stringify(payload);
    if (includeEpoch && !this.#hostEpoch) {
      await this.ensureHostEpoch(signal);
    }
    const sendOnce = async () => {
      const headers: Record<string, string> = {
        "content-type": typeof body === "string" || (body instanceof Blob && body.type === "application/json")
          ? "application/json" : "application/octet-stream",
        "x-rsi-csrf": "1",
        "x-rsi-wire-version": "2",
      };
      if (this.#deviceId) headers["x-rsi-expected-device"] = this.#deviceId;
      if (includeEpoch && this.#hostEpoch) {
        headers["x-rsi-host-epoch"] = this.#hostEpoch;
      }
      let res: Response;
      let text: string;
      try {
        res = await fetch(path, {
          method: "POST",
          credentials: "same-origin",
          headers,
          body,
          signal,
        });
        text = await res.text();
      } catch (err) {
        if (signal?.aborted) {
          throw new MuxCallError(isMutation ? "outcome_unknown" : "api", "Call aborted", err);
        }
        throw new MuxCallError(
          isMutation ? "outcome_unknown" : "disconnected",
          isMutation
            ? "HTTP transport failed after mutation dispatch; reconcile domain state before retrying."
            : `HTTP transport failed on ${path}`,
          err,
        );
      }
      let parsed: unknown = null;
      if (!res.ok && text) {
        try { parsed = JSON.parse(text); }
        catch { parsed = text; }
      }
      return { res, text, parsed };
    };

    let attempt = await sendOnce();
    const firstCode = (attempt.parsed as { code?: unknown } | null)?.code;
    if (attempt.res.status === 409 && includeEpoch && firstCode === "epoch_stale") {
      this.#hostEpoch = null;
      if (!isMutation) {
        await this.ensureHostEpoch(signal);
        attempt = await sendOnce();
      }
    }
    if (!attempt.res.ok) {
      const detail = attempt.parsed as Record<string, unknown> | null;
      const code = typeof detail?.code === "string" ? detail.code : undefined;
      if (attempt.res.status === 422) {
        const msg =
          typeof detail?.message === "string"
            ? detail.message
            : typeof detail?.reason === "string"
              ? detail.reason
              : code ?? null;
        throw new MuxCallError(
          "domain",
          msg ? `Domain operation failed: ${msg}` : `HTTP 422 on ${path}`,
          attempt.parsed,
        );
      }
      const isUnknown =
        attempt.res.status === 502 ||
        attempt.res.status === 504 ||
        (attempt.res.status === 500 && code === "outcome_unknown") ||
        (isMutation && attempt.res.status === 503);
      throw new MuxCallError(
        attempt.res.status === 401 ? "unauthorized" : isUnknown ? "outcome_unknown" : "api",
        code ? `API failure: ${code}` : `HTTP ${attempt.res.status} on ${path}`,
        attempt.parsed,
      );
    }
    return attempt.text;
  }

  async httpCall<T = unknown>(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
    includeEpoch = true,
  ): Promise<T> {
    const text = await this.#httpText(path, payload, signal, includeEpoch);
    return (text ? JSON.parse(text) : null) as T;
  }

  close(): void {
    this.diagnostics = undefined;
    this.#closedExplicitly = true;
    this.#cancelRetry();
    this.#connecting?.cancel.abort();
    this.#connecting = undefined;
    const socket = this.#ws;
    if (socket) this.#disconnect();
    socket?.close();
  }
}
