/**
 * Multiplexed `/api/v2/mux` (`rsi-mux-v2`) WebSocket client & HTTP fallback matching `crates/rsi-api/protocol/src/mux.rs`.
 * JSON envelopes travel as native WebSocket Text frames (zero browser TextEncoder/TextDecoder);
 * raw binary attachments travel as bounded <= 64 KiB BinaryChunk (`0x8a`) frames.
 */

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
  jsonText?: string;
  jsonBytes: Uint8Array;
  binaryBytes: Uint8Array;
}

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });
const emptyPayload = new Uint8Array(0);

export async function sha256Hex(bytes: Uint8Array): Promise<string> {
  const input = bytes.buffer instanceof ArrayBuffer
    ? bytes as Uint8Array<ArrayBuffer>
    : new Uint8Array(bytes);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
  let hex = "";
  for (let i = 0; i < digest.length; i += 1) {
    hex += digest[i]!.toString(16).padStart(2, "0");
  }
  return hex;
}

export function randomHex(byteCount = 16): string {
  const bytes = new Uint8Array(byteCount);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < byteCount; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  let out = "";
  for (let i = 0; i < bytes.length; i += 1) {
    out += bytes[i]!.toString(16).padStart(2, "0");
  }
  return out;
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

export function decodeMuxFrame(raw: ArrayBuffer | Uint8Array): DecodedMuxFrame {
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

export function decodeJsonPayload<T = unknown>(bytes: Uint8Array): T {
  const text = utf8Decoder.decode(bytes);
  return JSON.parse(text) as T;
}

export function parseFrameJson<T = unknown>(frame: Pick<DecodedMuxFrame, "jsonText" | "jsonBytes">): T {
  if (frame.jsonText !== undefined) {
    return (frame.jsonText.length ? JSON.parse(frame.jsonText) : null) as T;
  }
  return (frame.jsonBytes.byteLength ? decodeJsonPayload<T>(frame.jsonBytes) : null) as T;
}

function hasFrameJson(frame: DecodedMuxFrame): boolean {
  return frame.jsonText !== undefined ? frame.jsonText.length > 0 : frame.jsonBytes.byteLength > 0;
}

export class MuxCallError extends Error {
  readonly kind: "api" | "domain" | "outcome_unknown" | "disconnected";
  readonly detail: unknown;

  constructor(
    kind: "api" | "domain" | "outcome_unknown" | "disconnected",
    message: string,
    detail?: unknown,
  ) {
    super(message);
    this.name = "MuxCallError";
    this.kind = kind;
    this.detail = detail;
  }
}

export interface MuxSubscriptionHandlers<T = unknown> {
  onReady?: () => void;
  onItem: (item: T, rawJsonBytes: Uint8Array, binaryBytes: Uint8Array) => void | Promise<void>;
  onError?: (err: MuxCallError) => void;
  onEnd?: () => void | Promise<void>;
}

interface PendingReply {
  partial?: PendingTextAssembly | PendingBinaryAssembly;
}

interface PendingCall extends PendingReply {
  detachAbort?: () => void;
  isMutation: boolean;
  resolve: (res: { jsonText?: string; jsonBytes: Uint8Array; binaryBytes: Uint8Array }) => void;
  reject: (err: MuxCallError) => void;
}

interface ActiveStream extends PendingReply {
  deliveredSinceReplenish: number;
  pendingAsync: number;
  chain: Promise<void>;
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

export class MuxClient {
  diagnostics?: LocalDiagnostics;
  #ws: WebSocket | null = null;
  #connecting: Promise<void> | null = null;
  #closedExplicitly = false;
  #reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  #reconnectAttempt = 0;
  #nextId = 1;
  #deviceId: string | null = null;
  #hostEpoch: string | null = null;
  #seededIdentity = false;
  readonly #operations = new Map<number, Operation>();
  readonly #statusListeners = new Set<(connected: boolean) => void>();

  get connected(): boolean {
    return this.#ws?.readyState === WebSocket.OPEN;
  }

  get hostEpoch(): string | null {
    return this.#hostEpoch;
  }

  get deviceId(): string | null {
    return this.#deviceId;
  }

  onStatusChange(listener: (connected: boolean) => void): () => void {
    this.#statusListeners.add(listener);
    return () => {
      this.#statusListeners.delete(listener);
    };
  }

  #notifyStatus(connected: boolean): void {
    this.diagnostics?.record(connected ? "connected" : "disconnected");
    for (const fn of this.#statusListeners) {
      fn(connected);
    }
  }

  async ensureHostEpoch(signal?: AbortSignal): Promise<string> {
    if (this.#hostEpoch) return this.#hostEpoch;
    const description = await this.httpCall<{ wire_version: number; host_epoch: string }>(
      "/api/v2/rsi-api-protocol/6/connection/describe/1/read",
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

  seedIdentity(identity: { deviceId: string; hostEpoch: string }): void {
    if (!connectionId(identity.deviceId) || !connectionId(identity.hostEpoch)) return;
    this.#deviceId = identity.deviceId;
    this.#hostEpoch = identity.hostEpoch;
    this.#seededIdentity = true;
  }

  async bootstrapIdentity(): Promise<{ deviceId: string; hostEpoch: string }> {
    if (this.#seededIdentity && this.#deviceId && this.#hostEpoch) {
      this.#seededIdentity = false;
      return { deviceId: this.#deviceId, hostEpoch: this.#hostEpoch };
    }
    const caller = await this.httpCall<{kind:string; device_id?:string}>(
      "/api/v2/rsi-api-protocol/6/connection/caller/1/read",
    );
    if (caller?.kind !== "device" || !connectionId(caller.device_id) || !this.#hostEpoch) {
      throw new Error("Failed to resolve authenticated browser device");
    }
    this.#deviceId = caller.device_id;
    return { deviceId:this.#deviceId, hostEpoch:this.#hostEpoch };
  }

  async connect(): Promise<void> {
    this.#closedExplicitly = false;
    if (this.connected) return;
    if (this.#connecting) return this.#connecting;
    const attempt = (async () => {
      const { deviceId, hostEpoch } = await this.bootstrapIdentity();
      if (typeof WebSocket === "undefined" || typeof location === "undefined") return;
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      const subprotocol = `rsi-mux-v2.${deviceId}.${hostEpoch}`;
      await new Promise<void>((resolve, reject) => {
        const ws = new WebSocket(`${proto}//${location.host}/api/v2/mux`, [subprotocol]);
        ws.binaryType = "arraybuffer";
        const onOpen = () => {
          cleanup();
          if (this.#closedExplicitly) {
            ws.close();
            resolve();
            return;
          }
          this.#reconnectAttempt = 0;
          if (this.#ws) this.#disconnect();
          this.#ws = ws;
          this.#bindSocket(ws);
          this.#notifyStatus(true);
          resolve();
        };
        const onError = () => {
          cleanup();
          reject(new Error("WebSocket /api/v2/mux handshake failed"));
        };
        const cleanup = () => {
          ws.removeEventListener("open", onOpen);
          ws.removeEventListener("error", onError);
        };
        ws.addEventListener("open", onOpen);
        ws.addEventListener("error", onError);
      });
    })();
    this.#connecting = attempt;
    try {
      await attempt;
    } catch (err) {
      this.#scheduleReconnect();
      throw err;
    } finally {
      if (this.#connecting === attempt) {
        this.#connecting = null;
      }
    }
  }

  #scheduleReconnect(): void {
    if (this.#closedExplicitly || this.#reconnectTimer !== null) return;
    const delayMs = Math.min(8_000, 500 * 2 ** Math.min(4, this.#reconnectAttempt));
    this.#reconnectAttempt += 1;
    this.#reconnectTimer = setTimeout(() => {
      this.#reconnectTimer = null;
      if (this.#closedExplicitly || this.connected) return;
      void this.connect().catch(() => {
        // `#scheduleReconnect` already queued the next bounded backoff attempt.
      });
    }, delayMs);
  }

  #bindSocket(ws: WebSocket): void {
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
      this.#notifyStatus(false);
      this.#scheduleReconnect();
    });
  }

  #disconnect(): void {
    this.#ws = null;
    for (const op of this.#operations.values()) {
      op.partial = undefined;
      if ("handlers" in op) {
        op.closed = true;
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
      this.#handleFrame(op, {kind, muxId, jsonText, jsonBytes: emptyPayload, binaryBytes: emptyPayload});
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
      jsonBytes: emptyPayload,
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
    if (this.#operations.delete(muxId)) this.#sendText(`07:${muxId}\n`);
    return true;
  }

  #failStream(muxId: number, stream: ActiveStream, err: unknown): void {
    if (!this.#stopStream(muxId, stream)) return;
    this.diagnostics?.record("stream");
    stream.handlers.onError?.(
      err instanceof MuxCallError
        ? err
        : new MuxCallError("api", String(err instanceof Error ? err.message : err), err),
    );
  }

  #handleFrame(op: Operation, frame: DecodedMuxFrame): void {
    if (!("handlers" in op)) {
      const pending = op;
      this.#operations.delete(frame.muxId);
      pending.detachAbort?.();
      if (frame.kind === MuxFrameKind.ReplyOk) {
        pending.resolve({
          jsonText: frame.jsonText,
          jsonBytes: frame.jsonBytes,
          binaryBytes: frame.binaryBytes,
        });
      } else if (frame.kind === MuxFrameKind.ReplyDomainError) {
        this.diagnostics?.record("domain");
        const detail = hasFrameJson(frame) ? parseFrameJson<Record<string, unknown>>(frame) : null;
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
        const detail = hasFrameJson(frame) ? parseFrameJson<{ code?: string }>(frame) : {};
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

    const stream = op;
    const muxId = frame.muxId;
    const rawJson = frame.jsonBytes;
    const rawBin = frame.binaryBytes;

    switch (frame.kind) {
      case MuxFrameKind.StreamReady:
        if (stream.pendingAsync === 0) {
          stream.handlers.onReady?.();
        } else {
          stream.chain = stream.chain.then(() => {
            if (!stream.closed) stream.handlers.onReady?.();
          });
        }
        break;
      case MuxFrameKind.StreamItem: {
        if (stream.pendingAsync === 0) {
          try {
            const decoded = parseFrameJson(frame);
            const maybePromise = stream.handlers.onItem(decoded, rawJson, rawBin);
            if (maybePromise && typeof (maybePromise as PromiseLike<void>).then === "function") {
              stream.pendingAsync += 1;
              stream.chain = stream.chain
                .then(() => maybePromise)
                .then(() => {
                  stream.pendingAsync -= 1;
                  this.#replenishStreamCredit(muxId, stream);
                })
                .catch(err => {
                  stream.pendingAsync = Math.max(0, stream.pendingAsync - 1);
                  this.#failStream(muxId, stream, err);
                });
            } else {
              this.#replenishStreamCredit(muxId, stream);
            }
          } catch (err) {
            this.#failStream(muxId, stream, err);
          }
        } else {
          stream.pendingAsync += 1;
          stream.chain = stream.chain
            .then(async () => {
              if (stream.closed) return;
              const decoded = parseFrameJson(frame);
              await stream.handlers.onItem(decoded, rawJson, rawBin);
              this.#replenishStreamCredit(muxId, stream);
            })
            .catch(err => {
              this.#failStream(muxId, stream, err);
            })
            .finally(() => {
              stream.pendingAsync = Math.max(0, stream.pendingAsync - 1);
            });
        }
        break;
      }
      case MuxFrameKind.ReplyDomainError:
      case MuxFrameKind.StreamDomainError:
      case MuxFrameKind.ReplyApiError:
      case MuxFrameKind.StreamApiError: {
        this.#operations.delete(muxId);
        this.diagnostics?.record("stream");
        const domain = frame.kind === MuxFrameKind.ReplyDomainError || frame.kind === MuxFrameKind.StreamDomainError;
        const detail = hasFrameJson(frame) ? parseFrameJson<{ code?: string }>(frame) : null;
        const err = domain ? new MuxCallError("domain", "Subscription domain error", detail)
          : new MuxCallError(detail?.code === "outcome_unknown" ? "outcome_unknown" : "api", "Subscription API error", detail);
        if (stream.pendingAsync === 0) {
          stream.closed = true;
          stream.handlers.onError?.(err);
        } else {
          stream.chain = stream.chain.then(() => {
            if (stream.closed) return;
            stream.closed = true;
            stream.handlers.onError?.(err);
          });
        }
        break;
      }
      case MuxFrameKind.StreamEnd: {
        this.#operations.delete(muxId);
        if (stream.pendingAsync === 0) {
          stream.closed = true;
          try {
            const maybeEnd = stream.handlers.onEnd?.();
            if (maybeEnd && typeof (maybeEnd as PromiseLike<void>).then === "function") {
              void Promise.resolve(maybeEnd).catch(err => {
                stream.handlers.onError?.(
                  err instanceof MuxCallError
                    ? err
                    : new MuxCallError("api", String(err instanceof Error ? err.message : err), err),
                );
              });
            }
          } catch (err) {
            stream.handlers.onError?.(
              err instanceof MuxCallError
                ? err
                : new MuxCallError("api", String(err instanceof Error ? err.message : err), err),
            );
          }
        } else {
          stream.chain = stream.chain
            .then(async () => {
              if (stream.closed) return;
              stream.closed = true;
              await stream.handlers.onEnd?.();
            })
            .catch(err => {
              stream.handlers.onError?.(
                err instanceof MuxCallError
                  ? err
                  : new MuxCallError("api", String(err instanceof Error ? err.message : err), err),
              );
            });
        }
        break;
      }
      default:
        break;
    }
  }

  #sendText(text: string): void {
    if (this.#ws?.readyState === WebSocket.OPEN) {
      this.#ws.send(text);
    }
  }

  #open(path: string, payload: unknown, op: Operation): number {
    const muxId = this.#nextId;
    this.#nextId = muxId >= 0x7fff_fffe ? 1 : muxId + 1;
    const frame = payload instanceof Uint8Array
      ? encodeMuxFrame(MuxFrameKind.OpenCall, muxId, encodeJsonPayload({ path }), payload)
      : `01:${muxId}:${path}\n${JSON.stringify(payload === undefined ? {} : payload)}`;
    this.#ws!.send(frame);
    this.#operations.set(muxId, op);
    return muxId;
  }

  async callRaw(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<{ jsonText?: string; jsonBytes: Uint8Array; binaryBytes: Uint8Array }> {
    if (signal?.aborted) throw new MuxCallError("api", "Call aborted");
    const isMutation = path.endsWith("/mutation");
    if (!this.connected) {
      const jsonBytes = await this.httpCallRaw(path, payload, signal, true, isMutation);
      return { jsonBytes, binaryBytes: emptyPayload };
    }
    return new Promise((resolve, reject) => {
      const entry: PendingCall = {isMutation, resolve, reject};
      const muxId = this.#open(path, payload, entry);
      if (signal) {
        const abort = () => {
          this.#operations.delete(muxId);
          this.#sendText(`05:${muxId}\n`);
          reject(new MuxCallError("api", "Call aborted"));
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
      pendingAsync: 0,
      chain: Promise.resolve(),
      closed: false,
      handlers: handlers as MuxSubscriptionHandlers<unknown>,
    };
    const muxId = this.#open(path, payload, entry);
    return () => { this.#stopStream(muxId, entry); };
  }

  async httpCallRaw(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
    includeEpoch = true,
    isMutation = path.endsWith("/mutation"),
  ): Promise<Uint8Array> {
    const body = payload instanceof Blob ? payload
      : payload instanceof Uint8Array ? new Uint8Array(payload) : JSON.stringify(payload);
    if (includeEpoch && !this.#hostEpoch) {
      await this.ensureHostEpoch(signal);
    }
    const sendOnce = async (): Promise<{ res: Response; rawBuf: Uint8Array; parsed: unknown }> => {
      const headers: Record<string, string> = {
        "content-type": "application/json",
        "x-rsi-csrf": "1",
        "x-rsi-wire-version": "2",
      };
      if (includeEpoch && this.#hostEpoch) {
        headers["x-rsi-host-epoch"] = this.#hostEpoch;
      }
      let res: Response;
      try {
        res = await fetch(path, {
          method: "POST",
          credentials: "same-origin",
          headers,
          body,
          signal,
        });
      } catch (err) {
        if (signal?.aborted) {
          throw new MuxCallError("api", "Call aborted", err);
        }
        throw new MuxCallError(
          isMutation ? "outcome_unknown" : "disconnected",
          isMutation
            ? "HTTP transport failed after mutation dispatch; reconcile domain state before retrying."
            : `HTTP transport failed on ${path}`,
          err,
        );
      }
      const rawBuf = new Uint8Array(await res.arrayBuffer());
      let parsed: unknown = null;
      if (!res.ok && rawBuf.byteLength > 0) {
        try {
          parsed = decodeJsonPayload(rawBuf);
        } catch {
          parsed = utf8Decoder.decode(rawBuf);
        }
      }
      return { res, rawBuf, parsed };
    };

    let attempt = await sendOnce();
    const firstCode = (attempt.parsed as { code?: unknown } | null)?.code;
    if (attempt.res.status === 409 && includeEpoch && firstCode === "epoch_stale") {
      this.#hostEpoch = null;
      await this.ensureHostEpoch(signal);
      attempt = await sendOnce();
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
        isUnknown ? "outcome_unknown" : "api",
        code ? `API failure: ${code}` : `HTTP ${attempt.res.status} on ${path}`,
        attempt.parsed,
      );
    }
    return attempt.rawBuf;
  }

  async httpCall<T = unknown>(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
    includeEpoch = true,
  ): Promise<T> {
    const rawBuf = await this.httpCallRaw(path, payload, signal, includeEpoch);
    return (rawBuf.byteLength ? decodeJsonPayload<T>(rawBuf) : null) as T;
  }

  close(): void {
    this.diagnostics = undefined;
    this.#closedExplicitly = true;
    if (this.#reconnectTimer !== null) {
      clearTimeout(this.#reconnectTimer);
      this.#reconnectTimer = null;
    }
    const socket = this.#ws;
    if (socket) this.#disconnect();
    socket?.close();
  }
}
