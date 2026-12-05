/**
 * Binary `/api/v2/mux` WebSocket client & HTTP fallback matching `crates/rsi-api/protocol/src/mux.rs`.
 * Header: `[1B kind][4B mux_id BE][4B json_len BE][4B bin_len BE]` (13 bytes).
 */

export const MUX_HEADER_BYTES = 13;
export const MUX_STREAM_INITIAL_CREDITS = 8;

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
} as const;

export type MuxFrameKindByte = (typeof MuxFrameKind)[keyof typeof MuxFrameKind];

export interface DecodedMuxFrame {
  kind: MuxFrameKindByte;
  muxId: number;
  jsonBytes: Uint8Array;
  binaryBytes: Uint8Array;
}

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });
const emptyPayload = new Uint8Array(0);
const creditBatch = Math.floor(MUX_STREAM_INITIAL_CREDITS / 2);
const creditHeader = encodeJsonPayload({ credits: creditBatch });

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

export class StreamingSha256 {
  #h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  #block = new Uint8Array(64);
  #blockLen = 0;
  #totalBytes = 0n;
  #w = new Uint32Array(64);

  update(bytes: Uint8Array): void {
    this.#totalBytes += BigInt(bytes.byteLength);
    let offset = 0;
    if (this.#blockLen > 0) {
      const take = Math.min(64 - this.#blockLen, bytes.byteLength);
      this.#block.set(bytes.subarray(0, take), this.#blockLen);
      this.#blockLen += take;
      offset += take;
      if (this.#blockLen === 64) {
        this.#compress(this.#block, 0);
        this.#blockLen = 0;
      }
    }
    while (offset + 64 <= bytes.byteLength) {
      this.#compress(bytes, offset);
      offset += 64;
    }
    if (offset < bytes.byteLength) {
      const rem = bytes.byteLength - offset;
      this.#block.set(bytes.subarray(offset), 0);
      this.#blockLen = rem;
    }
  }

  digestHex(): string {
    const bitLen = this.#totalBytes * 8n;
    this.#block[this.#blockLen++] = 0x80;
    if (this.#blockLen > 56) {
      this.#block.fill(0, this.#blockLen, 64);
      this.#compress(this.#block, 0);
      this.#blockLen = 0;
    }
    this.#block.fill(0, this.#blockLen, 56);
    const dv = new DataView(this.#block.buffer, this.#block.byteOffset, 64);
    dv.setBigUint64(56, bitLen, false);
    this.#compress(this.#block, 0);
    let hex = "";
    for (let i = 0; i < 8; i += 1) {
      hex += (this.#h[i]! >>> 0).toString(16).padStart(8, "0");
    }
    return hex;
  }

  #compress(buf: Uint8Array, offset: number): void {
    const w = this.#w;
    const dv = new DataView(buf.buffer, buf.byteOffset + offset, 64);
    for (let i = 0; i < 16; i += 1) {
      w[i] = dv.getUint32(i * 4, false);
    }
    for (let i = 16; i < 64; i += 1) {
      const w15 = w[i - 15]!;
      const w2 = w[i - 2]!;
      const s0 = (((w15 >>> 7) | (w15 << 25)) ^ ((w15 >>> 18) | (w15 << 14)) ^ (w15 >>> 3)) >>> 0;
      const s1 = (((w2 >>> 17) | (w2 << 15)) ^ ((w2 >>> 19) | (w2 << 13)) ^ (w2 >>> 10)) >>> 0;
      w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) >>> 0;
    }
    let a = this.#h[0]!;
    let b = this.#h[1]!;
    let c = this.#h[2]!;
    let d = this.#h[3]!;
    let e = this.#h[4]!;
    let f = this.#h[5]!;
    let g = this.#h[6]!;
    let h = this.#h[7]!;
    for (let i = 0; i < 64; i += 1) {
      const S1 = (((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7))) >>> 0;
      const ch = ((e & f) ^ (~e & g)) >>> 0;
      const temp1 = (h + S1 + ch + SHA256_K[i]! + w[i]!) >>> 0;
      const S0 = (((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10))) >>> 0;
      const maj = ((a & b) ^ (a & c) ^ (b & c)) >>> 0;
      const temp2 = (S0 + maj) >>> 0;
      h = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }
    this.#h[0] = (this.#h[0]! + a) >>> 0;
    this.#h[1] = (this.#h[1]! + b) >>> 0;
    this.#h[2] = (this.#h[2]! + c) >>> 0;
    this.#h[3] = (this.#h[3]! + d) >>> 0;
    this.#h[4] = (this.#h[4]! + e) >>> 0;
    this.#h[5] = (this.#h[5]! + f) >>> 0;
    this.#h[6] = (this.#h[6]! + g) >>> 0;
    this.#h[7] = (this.#h[7]! + h) >>> 0;
  }
}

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
  resolve: (res: { jsonBytes: Uint8Array; binaryBytes: Uint8Array }) => void;
  reject: (err: MuxCallError) => void;
}

interface ActiveStream {
  deliveredSinceReplenish: number;
  pendingAsync: number;
  chain: Promise<void>;
  closed: boolean;
  handlers: MuxSubscriptionHandlers<unknown>;
}

export class MuxClient {
  #ws: WebSocket | null = null;
  #connecting: Promise<void> | null = null;
  #closedExplicitly = false;
  #reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  #reconnectAttempt = 0;
  #nextId = 1;
  #deviceId: string | null = null;
  #hostEpoch: string | null = null;
  readonly #pending = new Map<number, PendingCall>();
  readonly #streams = new Map<number, ActiveStream>();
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

  async bootstrapIdentity(): Promise<{ deviceId: string; hostEpoch: string }> {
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
      const subprotocol = `rsi-mux-v1.${deviceId}.${hostEpoch}`;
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
      if (!(ev.data instanceof ArrayBuffer)) return;
      const frame = decodeMuxFrame(ev.data);
      this.#handleFrame(frame);
    });
    ws.addEventListener("close", () => {
      const wasActive = this.#ws === ws;
      if (wasActive) {
        this.#ws = null;
      }
      for (const [, call] of this.#pending) {
        call.detachAbort?.();
        if (call.isMutation && call.dispatched) {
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

  #allocId(): number {
    const id = this.#nextId;
    this.#nextId = id >= 0x7fff_fffe ? 1 : id + 1;
    return id;
  }

  #replenishStreamCredit(muxId: number, stream: ActiveStream): void {
    if (stream.closed) return;
    stream.deliveredSinceReplenish += 1;
    if (stream.deliveredSinceReplenish === creditBatch) {
      stream.deliveredSinceReplenish = 0;
      if (this.#streams.get(muxId) === stream) {
        this.#sendRaw(encodeMuxFrame(MuxFrameKind.GrantCredit, muxId, creditHeader));
      }
    }
  }

  #failStream(muxId: number, stream: ActiveStream, err: unknown): void {
    if (stream.closed) return;
    stream.closed = true;
    if (this.#streams.delete(muxId)) {
      this.#sendRaw(encodeMuxFrame(MuxFrameKind.CloseStream, muxId));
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
        pending.resolve({ jsonBytes: frame.jsonBytes, binaryBytes: frame.binaryBytes });
      } else if (frame.kind === MuxFrameKind.ReplyDomainError) {
        const detail = frame.jsonBytes.byteLength
          ? decodeJsonPayload<Record<string, unknown>>(frame.jsonBytes)
          : null;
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
        const detail = frame.jsonBytes.byteLength
          ? decodeJsonPayload<{ code?: string }>(frame.jsonBytes)
          : {};
        const code = detail?.code ?? "api_error";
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
            const decoded = decodeJsonPayload(rawJson);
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
              const decoded = decodeJsonPayload(rawJson);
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
      case MuxFrameKind.StreamDomainError: {
        this.#streams.delete(muxId);
        const err = new MuxCallError(
          "domain",
          "Subscription domain error",
          rawJson.byteLength ? decodeJsonPayload(rawJson) : null,
        );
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
      case MuxFrameKind.ReplyApiError:
      case MuxFrameKind.StreamApiError: {
        this.#streams.delete(muxId);
        const detail = rawJson.byteLength ? decodeJsonPayload<{ code?: string }>(rawJson) : null;
        const err = new MuxCallError(
          detail?.code === "outcome_unknown" ? "outcome_unknown" : "api",
          "Subscription API error",
          detail,
        );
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

  #sendRaw(bytes: Uint8Array<ArrayBuffer>): void {
    if (this.#ws?.readyState === WebSocket.OPEN) {
      this.#ws.send(bytes);
    }
  }

  async callRaw(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<{ jsonBytes: Uint8Array; binaryBytes: Uint8Array }> {
    if (signal?.aborted) throw new MuxCallError("api", "Call aborted");
    const isMutation = path.endsWith("/mutation");
    if (!this.connected) {
      const jsonBytes = await this.httpCallRaw(path, payload, signal, true, isMutation);
      return { jsonBytes, binaryBytes: new Uint8Array(0) };
    }
    const muxId = this.#allocId();
    const headerBytes = encodeJsonPayload({ path });
    const bodyBytes = encodeJsonPayload(payload);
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
          this.#sendRaw(encodeMuxFrame(MuxFrameKind.AbortPending, muxId));
          reject(new MuxCallError("api", "Call aborted"));
        };
        signal.addEventListener("abort", abort, { once: true });
        entry.detachAbort = () => signal.removeEventListener("abort", abort);
      }
      this.#sendRaw(encodeMuxFrame(MuxFrameKind.OpenCall, muxId, headerBytes, bodyBytes));
    });
  }

  async call<T = unknown>(
    path: string,
    payload: unknown = {},
    signal?: AbortSignal,
  ): Promise<T> {
    const { jsonBytes } = await this.callRaw(path, payload, signal);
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
    this.#sendRaw(
      encodeMuxFrame(
        MuxFrameKind.OpenCall,
        muxId,
        encodeJsonPayload({ path }),
        encodeJsonPayload(payload),
      ),
    );
    return () => {
      entry.closed = true;
      if (this.#streams.delete(muxId)) {
        this.#sendRaw(encodeMuxFrame(MuxFrameKind.CloseStream, muxId));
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
    if (includeEpoch && !this.#hostEpoch) {
      await this.ensureHostEpoch(signal);
    }
    const bodyBytes = encodeJsonPayload(payload);
    const sendOnce = async (): Promise<{ res: Response; rawBuf: Uint8Array; parsed: unknown }> => {
      const bodyInit = new Uint8Array(bodyBytes.byteLength);
      bodyInit.set(bodyBytes);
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
          body: bodyInit,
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
    this.#closedExplicitly = true;
    if (this.#reconnectTimer !== null) {
      clearTimeout(this.#reconnectTimer);
      this.#reconnectTimer = null;
    }
    this.#ws?.close();
    this.#ws = null;
  }
}
