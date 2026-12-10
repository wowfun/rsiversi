import { randomHex } from "./mux-client.ts";
import type { SandboxCapabilityWire } from "../models/session-store.ts";

export const MAX_ACTIVE_SANDBOX_FRAMES = 4;
export const DEFAULT_SANDBOX_INIT_TIMEOUT_MS = 15_000;
export const MAX_SANDBOX_PORT_FRAME_BYTES = 64 * 1024;
export const MAX_SANDBOX_MESSAGES_PER_SEC = 32;
export const MAX_SANDBOX_DROPS_IN_WINDOW = 3;
const RATE_WINDOW_MS = 1_000;
const DROP_WINDOW_MS = 5_000;

export function exceedsUtf8ByteLimit(str: string, maxBytes: number): boolean {
  const len = str.length;
  if (len > maxBytes) return true;
  if (len * 3 <= maxBytes) return false;
  let bytes = 0;
  for (let i = 0; i < len; i += 1) {
    const code = str.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < len) {
      const next = str.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
    if (bytes > maxBytes) return true;
  }
  return false;
}

const KNOWN_CAPABILITIES = new Set<string>([
  "prefill_prompt",
  "open_diff",
  "copy_text",
  "workspace_read_text",
]);

export class SandboxFramePool {
  readonly #maxFrames: number;
  #active = 0;

  constructor(maxFrames = MAX_ACTIVE_SANDBOX_FRAMES) {
    this.#maxFrames = maxFrames;
  }

  get activeCount(): number {
    return this.#active;
  }

  tryAcquire(): (() => void) | null {
    if (this.#active >= this.#maxFrames) {
      return null;
    }
    this.#active += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.#active = Math.max(0, this.#active - 1);
    };
  }
}

export interface SandboxMountSpec {
  revision: number;
  title: string;
  moduleJs: string;
  styleCss?: string;
  props?: unknown;
  capabilities: readonly SandboxCapabilityWire[];
  theme: "light" | "dark";
}

export interface SandboxHostCallbacks {
  isActionValid: () => boolean;
  prefillPrompt: (text: string) => Promise<void> | void;
  openDiff: (path?: string) => Promise<void>;
  copyText: (text: string) => Promise<void>;
  readWorkspaceText: (path: string) => Promise<{ path: string; text: string; truncated: boolean }>;
  onCloseRequest: () => void;
}

export interface SandboxHostLabels {
  capacityReached: string;
  initTimeout: string;
  navigationBlocked: string;
  retryMount: string;
  closeSurface: string;
  confirmReadPrompt: (path: string) => string;
  allowRead: string;
  denyRead: string;
}

export interface MountedSandboxSurface {
  update(next: {
    revision: number;
    props?: unknown;
    styleCss?: string;
    theme: "light" | "dark";
  }): boolean;
  dispose(): void;
}

export function mountSandboxEsmSurface(options: {
  doc: Document;
  win?: Window & typeof globalThis;
  container: HTMLElement;
  pool: SandboxFramePool;
  requireReadConfirmation: boolean;
  initTimeoutMs?: number;
  spec: SandboxMountSpec;
  callbacks: SandboxHostCallbacks;
  labels: SandboxHostLabels;
}): MountedSandboxSurface {
  const {
    doc,
    container,
    pool,
    requireReadConfirmation,
    spec,
    callbacks,
    labels,
  } = options;
  const win = options.win ?? (typeof window !== "undefined" ? window : undefined);
  const initTimeoutMs = options.initTimeoutMs ?? DEFAULT_SANDBOX_INIT_TIMEOUT_MS;
  const declaredCaps = new Set<string>(spec.capabilities);

  let currentRevision = spec.revision;
  let currentProps = spec.props ?? null;
  let currentStyleCss = spec.styleCss;
  let currentTheme = spec.theme;

  let disposed = false;
  let terminated = false;
  let releaseSlot: (() => void) | null = null;
  let activeIframe: HTMLIFrameElement | null = null;
  let activePort: MessagePort | null = null;
  let removeWindowHello: (() => void) | null = null;
  let initTimer: ReturnType<typeof setTimeout> | null = null;
  let isReady = false;
  let readConfirmed = !requireReadConfirmation;
  let pendingReadConfirmWaiters: Array<(allowed: boolean) => void> = [];

  const confirmBanner = doc.createElement("div");
  confirmBanner.className = "rsi-sandbox-confirm";
  confirmBanner.hidden = true;

  const stageArea = doc.createElement("div");
  stageArea.className = "rsi-sandbox-stage";
  container.replaceChildren(confirmBanner, stageArea);

  const cleanupRuntime = () => {
    if (initTimer !== null) {
      clearTimeout(initTimer);
      initTimer = null;
    }
    if (removeWindowHello) {
      removeWindowHello();
      removeWindowHello = null;
    }
    if (activePort) {
      activePort.onmessage = null;
      try {
        activePort.close();
      } catch {
        // Ignore already-closed MessagePort.
      }
      activePort = null;
    }
    if (activeIframe) {
      activeIframe.remove();
      activeIframe = null;
    }
    if (releaseSlot) {
      releaseSlot();
      releaseSlot = null;
    }
    if (pendingReadConfirmWaiters.length > 0) {
      const waiters = pendingReadConfirmWaiters;
      pendingReadConfirmWaiters = [];
      for (const resolve of waiters) resolve(false);
    }
    confirmBanner.hidden = true;
    confirmBanner.replaceChildren();
    isReady = false;
  };

  const renderDiagnostic = (stateCode: string, message: string, allowRetry: boolean) => {
    stageArea.replaceChildren();
    const box = doc.createElement("div");
    box.className = "rsi-sandbox-diagnostic";
    box.dataset.sandboxState = stateCode;
    box.setAttribute("role", "status");

    const msgEl = doc.createElement("p");
    msgEl.className = "rsi-muted-note";
    msgEl.textContent = message;
    box.appendChild(msgEl);

    const actions = doc.createElement("div");
    actions.className = "rsi-surface-actions";
    if (allowRetry) {
      const retryBtn = doc.createElement("button");
      retryBtn.type = "button";
      retryBtn.className = "rsi-btn rsi-btn-primary";
      retryBtn.dataset.action = "retry-sandbox";
      retryBtn.textContent = labels.retryMount;
      retryBtn.addEventListener("click", () => {
        if (disposed) return;
        startMountAttempt();
      });
      actions.appendChild(retryBtn);
    }

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn";
    closeBtn.dataset.action = "close-sandbox-diagnostic";
    closeBtn.textContent = labels.closeSurface;
    closeBtn.addEventListener("click", () => {
      callbacks.onCloseRequest();
    });
    actions.appendChild(closeBtn);
    box.appendChild(actions);
    stageArea.appendChild(box);
  };

  const terminate = (stateCode: string, message: string, allowRetry: boolean) => {
    if (disposed) return;
    terminated = true;
    cleanupRuntime();
    renderDiagnostic(stateCode, message, allowRetry);
  };

  const requestReadConfirmation = (requestedPath: string): Promise<boolean> => {
    if (readConfirmed) return Promise.resolve(true);
    return new Promise<boolean>(resolve => {
      pendingReadConfirmWaiters.push(resolve);
      if (pendingReadConfirmWaiters.length > 1) return;

      confirmBanner.replaceChildren();
      confirmBanner.hidden = false;
      const textEl = doc.createElement("span");
      textEl.textContent = labels.confirmReadPrompt(requestedPath);

      const bar = doc.createElement("div");
      bar.className = "rsi-composer-group";

      const allowBtn = doc.createElement("button");
      allowBtn.type = "button";
      allowBtn.className = "rsi-btn rsi-btn-primary";
      allowBtn.dataset.action = "confirm-sandbox-read";
      allowBtn.textContent = labels.allowRead;
      allowBtn.addEventListener("click", () => {
        readConfirmed = true;
        confirmBanner.hidden = true;
        confirmBanner.replaceChildren();
        const waiters = pendingReadConfirmWaiters;
        pendingReadConfirmWaiters = [];
        for (const w of waiters) w(true);
      });

      const denyBtn = doc.createElement("button");
      denyBtn.type = "button";
      denyBtn.className = "rsi-btn rsi-btn-danger";
      denyBtn.dataset.action = "deny-sandbox-read";
      denyBtn.textContent = labels.denyRead;
      denyBtn.addEventListener("click", () => {
        confirmBanner.hidden = true;
        confirmBanner.replaceChildren();
        const waiters = pendingReadConfirmWaiters;
        pendingReadConfirmWaiters = [];
        for (const w of waiters) w(false);
      });

      bar.append(allowBtn, denyBtn);
      confirmBanner.append(textEl, bar);
    });
  };

  const sendReply = (port: MessagePort, id: number, ok: boolean, payload: unknown) => {
    if (activePort !== port || disposed || terminated) return;
    const msg = ok
      ? { type: "rpc_result", id, ok: true, result: payload }
      : { type: "rpc_result", id, ok: false, error: payload };
    const encoded = JSON.stringify(msg);
    port.postMessage(encoded);
  };

  const handleRpc = async (
    port: MessagePort,
    id: number,
    method: string,
    params: Record<string, unknown>,
  ) => {
    if (!callbacks.isActionValid()) {
      sendReply(port, id, false, {
        code: "no_active_session",
        message: "Surface context is no longer active.",
      });
      return;
    }
    if (!KNOWN_CAPABILITIES.has(method) || !declaredCaps.has(method)) {
      terminate(
        "undeclared_capability",
        `Surface terminated: undeclared capability "${method}" blocked.`,
        false,
      );
      return;
    }

    try {
      if (method === "prefill_prompt") {
        const text = String(params.text ?? "");
        if (exceedsUtf8ByteLimit(text, MAX_SANDBOX_PORT_FRAME_BYTES)) {
          throw new Error("prefill_prompt exceeds 64 KiB");
        }
        await callbacks.prefillPrompt(text);
        sendReply(port, id, true, { ok: true });
      } else if (method === "open_diff") {
        const path = typeof params.path === "string" && params.path ? params.path : undefined;
        await callbacks.openDiff(path);
        sendReply(port, id, true, { ok: true });
      } else if (method === "copy_text") {
        const text = String(params.text ?? "");
        if (exceedsUtf8ByteLimit(text, MAX_SANDBOX_PORT_FRAME_BYTES)) {
          throw new Error("copy_text exceeds 64 KiB");
        }
        await callbacks.copyText(text);
        sendReply(port, id, true, { ok: true });
      } else if (method === "workspace_read_text") {
        const path = String(params.path ?? "");
        if (!path || path.length > 1024 || path.startsWith("/") || path.includes("\0")) {
          sendReply(port, id, false, {
            code: "invalid_path",
            message: "workspace_read_text requires a bounded relative path",
          });
          return;
        }
        const allowed = await requestReadConfirmation(path);
        if (!allowed) {
          sendReply(port, id, false, {
            code: "permission_denied",
            message: "Operator declined workspace_read_text",
          });
          return;
        }
        const reply = await callbacks.readWorkspaceText(path);
        sendReply(port, id, true, reply);
      }
    } catch (err) {
      const code =
        err && typeof err === "object" && "code" in err && typeof (err as { code?: unknown }).code === "string"
          ? String((err as { code: string }).code)
          : err instanceof Error && err.message === "no_active_session"
            ? "no_active_session"
            : "rpc_error";
      const message = String(err instanceof Error ? err.message : err);
      sendReply(port, id, false, { code, message });
    }
  };

  const startMountAttempt = () => {
    cleanupRuntime();
    terminated = false;

    if (!win) {
      terminated = true;
      renderDiagnostic("unavailable", labels.initTimeout, false);
      return;
    }

    const acquired = pool.tryAcquire();
    if (!acquired) {
      terminated = true;
      renderDiagnostic("capacity_exceeded", labels.capacityReached, true);
      return;
    }
    releaseSlot = acquired;

    const instanceId = `sbx_${randomHex(8)}`;
    const nonce = randomHex(16);
    const iframe = doc.createElement("iframe") as HTMLIFrameElement;
    iframe.className = "rsi-sandbox-frame";
    iframe.setAttribute("sandbox", "allow-scripts");
    iframe.setAttribute("referrerpolicy", "no-referrer");
    iframe.setAttribute("title", spec.title);
    iframe.dataset.sandboxInstance = instanceId;
    iframe.src = `/plugin-sandbox.html#instance=${encodeURIComponent(instanceId)}&nonce=${encodeURIComponent(nonce)}`;

    let loadCount = 0;
    iframe.addEventListener("load", () => {
      loadCount += 1;
      if (loadCount > 1) {
        terminate("navigation_blocked", labels.navigationBlocked, true);
      }
    });

    let helloConsumed = false;
    const msgTimestamps: number[] = [];
    const dropTimestamps: number[] = [];

    const onWindowMessage = (ev: MessageEvent) => {
      if (disposed || terminated || helloConsumed) return;
      if (ev.source !== iframe.contentWindow || ev.origin !== "null") return;
      const data = ev.data as Record<string, unknown> | null;
      if (
        !data ||
        typeof data !== "object" ||
        data.type !== "rsi.sandbox.hello" ||
        data.version !== 1 ||
        data.instanceId !== instanceId ||
        data.nonce !== nonce
      ) {
        return;
      }
      helloConsumed = true;
      if (removeWindowHello) {
        removeWindowHello();
        removeWindowHello = null;
      }

      const channel = new MessageChannel();
      const port1 = channel.port1;
      activePort = port1;

      port1.onmessage = (portEv: MessageEvent) => {
        if (disposed || terminated || activePort !== port1) return;
        if (typeof portEv.data !== "string") {
          terminate(
            "invalid_frame",
            "Surface terminated: sandbox message must be a UTF-8 JSON string.",
            false,
          );
          return;
        }
        if (exceedsUtf8ByteLimit(portEv.data, MAX_SANDBOX_PORT_FRAME_BYTES)) {
          terminate(
            "oversized_frame",
            "Surface terminated: sandbox message exceeded 64 KiB bound.",
            false,
          );
          return;
        }

        const now = Date.now();
        while (msgTimestamps.length > 0 && now - msgTimestamps[0]! >= RATE_WINDOW_MS) {
          msgTimestamps.shift();
        }
        if (msgTimestamps.length >= MAX_SANDBOX_MESSAGES_PER_SEC) {
          while (dropTimestamps.length > 0 && now - dropTimestamps[0]! >= DROP_WINDOW_MS) {
            dropTimestamps.shift();
          }
          dropTimestamps.push(now);
          if (dropTimestamps.length > MAX_SANDBOX_DROPS_IN_WINDOW) {
            terminate(
              "rate_limited",
              "Surface terminated: sandbox RPC rate limit exceeded.",
              true,
            );
          }
          return;
        }
        msgTimestamps.push(now);

        let parsed: Record<string, unknown>;
        try {
          parsed = JSON.parse(portEv.data) as Record<string, unknown>;
        } catch {
          terminate("malformed_json", "Surface terminated: malformed JSON message.", false);
          return;
        }
        if (!parsed || typeof parsed !== "object") {
          terminate("malformed_json", "Surface terminated: invalid JSON frame.", false);
          return;
        }

        if (parsed.type === "ready") {
          isReady = true;
          iframe.dataset.sandboxReady = "true";
          if (initTimer !== null) {
            clearTimeout(initTimer);
            initTimer = null;
          }
          return;
        }
        if (parsed.type === "error") {
          const errMsg = String(parsed.message ?? "Runtime error").slice(0, 512);
          terminate("runtime_error", `Surface error: ${errMsg}`, true);
          return;
        }
        if (parsed.type === "rpc" && typeof parsed.id === "number" && typeof parsed.method === "string") {
          const params =
            parsed.params && typeof parsed.params === "object"
              ? (parsed.params as Record<string, unknown>)
              : {};
          void handleRpc(port1, parsed.id, parsed.method, params);
        }
      };

      const targetWin = iframe.contentWindow;
      if (!targetWin) {
        terminate("unavailable", labels.initTimeout, true);
        return;
      }
      targetWin.postMessage(
        {
          type: "rsi.sandbox.init",
          version: 1,
          instanceId,
          nonce,
        },
        "*",
        [channel.port2],
      );
      port1.postMessage(
        JSON.stringify({
          type: "mount",
          revision: currentRevision,
          theme: currentTheme,
          module_js: spec.moduleJs,
          style_css: currentStyleCss ?? "",
          props: currentProps,
          capabilities: [...declaredCaps],
        }),
      );
    };

    win.addEventListener("message", onWindowMessage);
    removeWindowHello = () => {
      win.removeEventListener("message", onWindowMessage);
    };

    initTimer = setTimeout(() => {
      if (!isReady) {
        terminate("init_timeout", labels.initTimeout, true);
      }
    }, initTimeoutMs);

    activeIframe = iframe;
    stageArea.replaceChildren(iframe);
  };

  startMountAttempt();

  return {
    update(next) {
      if (disposed || terminated || !activePort || !isReady) {
        return false;
      }
      currentRevision = next.revision;
      currentProps = next.props ?? null;
      currentStyleCss = next.styleCss;
      currentTheme = next.theme;
      activePort.postMessage(
        JSON.stringify({
          type: "update",
          revision: currentRevision,
          theme: currentTheme,
          style_css: currentStyleCss,
          props: currentProps,
        }),
      );
      return true;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      cleanupRuntime();
      container.replaceChildren();
    },
  };
}
