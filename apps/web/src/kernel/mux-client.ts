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

function parseFrameJson<T = unknown>(frame: DecodedMuxFrame): T {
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

interface PendingCall {
  detachAbort?: () => void;
  isMutation: boolean;
  dispatched: boolean;
  resolve: (res: { jsonText?: string; jsonBytes: Uint8Array; binaryBytes: Uint8Array }) => void;
  reject: (err: MuxCallError) => void;
}

interface ActiveStream {
  deliveredSinceReplenish: number;
  pendingAsync: number;
  chain: Promise<void>;
  closed: boolean;
  handlers: MuxSubscriptionHandlers<unknown>;
}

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
  readonly #pending = new Map<number, PendingCall>();
  readonly #streams = new Map<number, ActiveStream>();
  readonly #inText = new Map<number, PendingTextAssembly>();
  readonly #inBin = new Map<number, PendingBinaryAssembly>();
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
    const descRes = await this.httpCall<{ host_epoch: string; endpoint_id: string }>(
      "/api/v2/rsi-api-protocol/6/connection/describe/1/read",
      { wire_version: 2 },
      signal,
      false,
    );
    const hostEpoch = String(descRes?.host_epoch ?? "");
    if (!hostEpoch) {
      throw new Error("Failed to resolve running host_epoch");
    }
    this.#hostEpoch = hostEpoch;
    return hostEpoch;
  }

  seedIdentity(identity: { deviceId: string; hostEpoch: string }): void {
    if (!identity.deviceId || !identity.hostEpoch) return;
    this.#deviceId = identity.deviceId;
    this.#hostEpoch = identity.hostEpoch;
    this.#seededIdentity = true;
  }

  async bootstrapIdentity(): Promise<{ deviceId: string; hostEpoch: string }> {
    if (this.#seededIdentity && this.#deviceId && this.#hostEpoch) {
      this.#seededIdentity = false;
      return { deviceId: this.#deviceId, hostEpoch: this.#hostEpoch };
    }
    this.#hostEpoch = null;
    const hostEpoch = await this.ensureHostEpoch();

    const callerRes = await this.httpCall<Record<string, unknown>>(
      "/api/v2/rsi-api-protocol/6/connection/caller/1/read",
      {},
      undefined,
      true,
    );
    const callerObj = (callerRes?.caller ?? callerRes ?? {}) as Record<string, unknown>;
    const principal = (callerObj.principal ?? {}) as Record<string, unknown>;
    const deviceId = String(
      (principal.kind === "device" ? principal.id : undefined) ??
        callerObj.id ??
        callerObj.device_id ??
        "",
    );
    if (!deviceId) {
      throw new Error("Failed to resolve authenticated browser device");
    }
    this.#deviceId = deviceId;
    return { deviceId, hostEpoch };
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
      if (typeof ev.data === "string") {
        this.#handleTextMessage(ev.data);
      } else if (ev.data instanceof ArrayBuffer) {
        this.#handleBinaryMessage(ev.data);
      }
    });
    ws.addEventListener("close", () => {
      const wasActive = this.#ws === ws;
      if (wasActive) {
        this.#ws = null;
      }
      this.#inText.clear();
      this.#inBin.clear();
      for (const [, call] of this.#pending) {
        call.detachAbort?.();
        if (call.isMutation && call.dispatched) {
          this.diagnostics?.record("outcome_unknown");
          call.reject(
            new MuxCallError(
              "outcome_unknown",
              "Connection closed after mutation dispatch; reconcile domain state before retrying.",
            ),
          );
        } else {
          call.reject(new MuxCallError("disconnected", "Mux connection closed"));
        }
      }
      this.#pending.clear();
      for (const [, stream] of this.#streams) {
        stream.closed = true;
        stream.handlers.onError?.(new MuxCallError("disconnected", "Mux stream disconnected"));
      }
      this.#streams.clear();
      if (wasActive) {
        this.#notifyStatus(false);
        this.#scheduleReconnect();
      }
    });
  }

  #handleTextMessage(raw: string): void {
    const nl = raw.indexOf("\n");
    if (nl < 4) return;
    const head = raw.slice(0, nl);
    const body = raw.slice(nl + 1);
    const sep = head.indexOf(":");
    if (sep !== 2) return;
    const kind = Number.parseInt(head.slice(0, 2), 16) as MuxFrameKindByte;
    const rest = head.slice(3);

    if (kind === MuxFrameKind.TextBegin) {
      const parts = rest.split(":");
      if (parts.length !== 3) return;
      const origKind = Number.parseInt(parts[0]!, 16) as MuxFrameKindByte;
      const muxId = Number(parts[1]);
      const binaryLen = Number(parts[2]);
      if (!Number.isInteger(muxId) || muxId <= 0 || !Number.isInteger(binaryLen) || binaryLen < 0) return;
      this.#inText.set(muxId, { kind: origKind, binaryLen, chunks: [body] });
      return;
    }
    if (kind === MuxFrameKind.TextMore) {
      const muxId = Number(rest);
      const pending = this.#inText.get(muxId);
      if (pending) pending.chunks.push(body);
      return;
    }
    if (kind === MuxFrameKind.TextEnd) {
      const muxId = Number(rest);
      const pending = this.#inText.get(muxId);
      if (!pending) return;
      this.#inText.delete(muxId);
      pending.chunks.push(body);
      this.#completeTextPhase(pending.kind, muxId, pending.binaryLen, pending.chunks.join(""));
      return;
    }

    const colon = rest.indexOf(":");
    const muxId = Number(colon === -1 ? rest : rest.slice(0, colon));
    const binaryLen = colon === -1 ? 0 : Number(rest.slice(colon + 1));
    if (!Number.isInteger(muxId) || muxId <= 0 || !Number.isInteger(binaryLen) || binaryLen < 0) return;
    this.#completeTextPhase(kind, muxId, binaryLen, body);
  }

  #completeTextPhase(
    kind: MuxFrameKindByte,
    muxId: number,
    binaryLen: number,
    jsonText: string,
  ): void {
    if (binaryLen === 0) {
      this.#handleFrame({
        kind,
        muxId,
        jsonText,
        jsonBytes: emptyPayload,
        binaryBytes: emptyPayload,
      });
      return;
    }
    this.#inBin.set(muxId, {
      kind,
      jsonText,
      expectedBytes: binaryLen,
      receivedBytes: 0,
      buffer: null,
    });
  }

  #handleBinaryMessage(raw: ArrayBuffer): void {
    const bytes = new Uint8Array(raw);
    if (bytes.byteLength >= MUX_BINARY_CHUNK_HEADER_BYTES && bytes[0] === MuxFrameKind.BinaryChunk) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const muxId = view.getUint32(1, false);
      const pending = this.#inBin.get(muxId);
      if (!pending) return;
      const slice = bytes.subarray(MUX_BINARY_CHUNK_HEADER_BYTES);
      const next = pending.receivedBytes + slice.byteLength;
      if (next > pending.expectedBytes) {
        this.#inBin.delete(muxId);
        return;
      }
      if (pending.receivedBytes === 0 && next === pending.expectedBytes) {
        this.#inBin.delete(muxId);
        let binaryBytes: Uint8Array;
        if (pending.kind === MuxFrameKind.StreamItem) {
          binaryBytes = slice;
        } else {
          const tight = new Uint8Array(slice.byteLength);
          tight.set(slice);
          binaryBytes = tight;
        }
        this.#handleFrame({
          kind: pending.kind,
          muxId,
          jsonText: pending.jsonText,
          jsonBytes: emptyPayload,
          binaryBytes,
        });
        return;
      }
      const buffer = (pending.buffer ??= new Uint8Array(pending.expectedBytes));
      buffer.set(slice, pending.receivedBytes);
      pending.receivedBytes = next;
      if (next === pending.expectedBytes) {
        this.#inBin.delete(muxId);
        this.#handleFrame({
          kind: pending.kind,
          muxId,
          jsonText: pending.jsonText,
          jsonBytes: emptyPayload,
          binaryBytes: buffer,
        });
      }
      return;
    }
    const frame = decodeMuxFrame(bytes);
    this.#handleFrame(frame);
  }

  #allocId(): number {
    const id = this.#nextId;
    this.#nextId = id >= 0x7fff_fffe ? 1 : id + 1;
    return id;
  }

  #replenishStreamCredit(muxId: number, stream: ActiveStream): void {
    if (stream.closed) return;
    stream.deliveredSinceReplenish += 1;
    if (stream.deliveredSinceReplenish >= MUX_CREDIT_REPLENISH_ITEMS) {
      const credits = stream.deliveredSinceReplenish;
      stream.deliveredSinceReplenish = 0;
      if (this.#streams.get(muxId) === stream) {
        this.#sendText(`06:${muxId}\n{"credits":${credits}}`);
      }
    }
  }

  #failStream(muxId: number, stream: ActiveStream, err: unknown): void {
    if (stream.closed) return;
    stream.closed = true;
    this.diagnostics?.record("stream");
    if (this.#streams.delete(muxId)) {
      this.#sendText(`07:${muxId}\n`);
    }
    stream.handlers.onError?.(
      err instanceof MuxCallError
        ? err
        : new MuxCallError("api", String(err instanceof Error ? err.message : err), err),
    );
  }

  #handleFrame(frame: DecodedMuxFrame): void {
    const pending = this.#pending.get(frame.muxId);
    if (pending) {
      this.#pending.delete(frame.muxId);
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

    const stream = this.#streams.get(frame.muxId);
    if (!stream || stream.closed) return;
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
        this.#streams.delete(muxId);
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
        this.#streams.delete(muxId);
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

  #sendRaw(bytes: Uint8Array<ArrayBuffer>): void {
    if (this.#ws?.readyState === WebSocket.OPEN) {
      this.#ws.send(bytes);
    }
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
    const muxId = this.#allocId();
    return new Promise((resolve, reject) => {
      const entry: PendingCall = {
        isMutation,
        dispatched: true,
        resolve,
        reject,
      };
      this.#pending.set(muxId, entry);
      if (signal) {
        const abort = () => {
          this.#pending.delete(muxId);
          this.#sendText(`05:${muxId}\n`);
          reject(new MuxCallError("api", "Call aborted"));
        };
        signal.addEventListener("abort", abort, { once: true });
        entry.detachAbort = () => signal.removeEventListener("abort", abort);
      }
      if (payload instanceof Uint8Array) {
        this.#sendRaw(encodeMuxFrame(MuxFrameKind.OpenCall, muxId, encodeJsonPayload({ path }), payload));
      } else {
        const bodyText = payload === undefined ? "{}" : JSON.stringify(payload);
        this.#sendText(`01:${muxId}:${path}\n${bodyText}`);
      }
    });
  }

  async call<T = unknown>(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<T> {
    const { jsonText, jsonBytes } = await this.callRaw(path, payload, signal);
    if (jsonText !== undefined) {
      return (jsonText.length ? JSON.parse(jsonText) : null) as T;
    }
    if (jsonBytes.byteLength === 0) return null as T;
    return decodeJsonPayload<T>(jsonBytes);
  }

  subscribe<T = unknown>(
    path: string,
    payload: unknown,
    handlers: MuxSubscriptionHandlers<T>,
  ): () => void {
    if (!this.connected) {
      throw new MuxCallError("disconnected", "Mux WebSocket must be connected before subscribing");
    }
    const muxId = this.#allocId();
    const entry: ActiveStream = {
      deliveredSinceReplenish: 0,
      pendingAsync: 0,
      chain: Promise.resolve(),
      closed: false,
      handlers: handlers as MuxSubscriptionHandlers<unknown>,
    };
    this.#streams.set(muxId, entry);
    if (payload instanceof Uint8Array) {
      this.#sendRaw(
        encodeMuxFrame(MuxFrameKind.OpenCall, muxId, encodeJsonPayload({ path }), payload),
      );
    } else {
      const bodyText = payload === undefined ? "{}" : JSON.stringify(payload);
      this.#sendText(`01:${muxId}:${path}\n${bodyText}`);
    }
    return () => {
      entry.closed = true;
      if (this.#streams.delete(muxId)) {
        this.#sendText(`07:${muxId}\n`);
      }
    };
  }

  async httpCallRaw(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
    includeEpoch = true,
    isMutation = path.endsWith("/mutation"),
  ): Promise<Uint8Array> {
    const body = payload instanceof Uint8Array ? new Uint8Array(payload) : JSON.stringify(payload);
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
    this.#ws?.close();
    this.#ws = null;
  }
}
