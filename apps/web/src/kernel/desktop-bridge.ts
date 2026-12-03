/**
 * Native Desktop bridge client (`rsi.desktop.bridge` v6).
 */
export const DESKTOP_BRIDGE_PROTOCOL = {
  name: "rsi.desktop.bridge",
  version: 6,
} as const;

const EXPORT_TOKEN_RE = /^[0-9a-fA-F]{64}$/;

interface TauriInternals {
  invoke?: (cmd: string, args: Record<string, unknown>) => Promise<unknown>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
    __RSI_DESKTOP__?: boolean;
    __RSI_DESKTOP_INVOKE__?: (payload: string) => Promise<unknown>;
  }
}

function isTopDesktopWindow(): boolean {
  if (typeof window === "undefined") return false;
  if (window.top !== undefined && window !== window.top) return false;
  return Boolean(
    window.__RSI_DESKTOP__ ||
      typeof window.__RSI_DESKTOP_INVOKE__ === "function" ||
      typeof window.__TAURI_INTERNALS__?.invoke === "function",
  );
}

export class DesktopBridgeClient {
  readonly isDesktop: boolean;
  readonly #beforeCloseHooks = new Set<() => Promise<void>>();

  constructor() {
    this.isDesktop = isTopDesktopWindow();
  }

  onBeforeClose(hook: () => Promise<void>): () => void {
    this.#beforeCloseHooks.add(hook);
    return () => {
      this.#beforeCloseHooks.delete(hook);
    };
  }

  async invoke(operation: Record<string, unknown>): Promise<unknown> {
    if (!this.isDesktop || typeof window === "undefined") return null;
    const payload = JSON.stringify({
      protocol: DESKTOP_BRIDGE_PROTOCOL,
      operation,
    });
    if (typeof window.__RSI_DESKTOP_INVOKE__ === "function") {
      return window.__RSI_DESKTOP_INVOKE__(payload);
    }
    const invokeFn = window.__TAURI_INTERNALS__?.invoke;
    if (typeof invokeFn !== "function") return null;
    return invokeFn("rsi_bridge", { payload });
  }

  async exportOpen(event: Record<string, unknown>): Promise<{ token: string }> {
    const res = (await this.invoke({ kind: "export_open", event })) as { token?: unknown } | null;
    const token = typeof res?.token === "string" ? res.token : "";
    if (!EXPORT_TOKEN_RE.test(token)) {
      throw new Error("Invalid native export reservation token");
    }
    return { token };
  }

  async exportWrite(token: string, event: Record<string, unknown>): Promise<void> {
    if (!EXPORT_TOKEN_RE.test(token)) {
      throw new Error("Invalid native export token");
    }
    await this.invoke({ kind: "export_write", token, event });
  }

  async exportFinish(token: string): Promise<{ filename: string; bytes: number }> {
    if (!EXPORT_TOKEN_RE.test(token)) {
      throw new Error("Invalid native export token");
    }
    const res = (await this.invoke({ kind: "export_finish", token })) as {
      filename?: unknown;
      bytes?: unknown;
    } | null;
    const filename = typeof res?.filename === "string" ? res.filename : "";
    const bytes = Number(res?.bytes ?? NaN);
    if (!filename || !Number.isFinite(bytes) || bytes < 0) {
      throw new Error("Invalid native export completion receipt");
    }
    return { filename, bytes };
  }

  async exportCancel(token: string): Promise<void> {
    if (!EXPORT_TOKEN_RE.test(token)) return;
    await this.invoke({ kind: "export_cancel", token }).catch(() => {});
  }

  bindLifecycle(): () => void {
    if (
      !this.isDesktop ||
      typeof window === "undefined" ||
      (typeof window.__RSI_DESKTOP_INVOKE__ !== "function" &&
        typeof window.__TAURI_INTERNALS__?.invoke !== "function")
    ) {
      return () => {};
    }
    const onNativeClose = (ev: Event) => {
      const detail = (ev as CustomEvent<unknown>).detail;
      if (typeof detail !== "number") return;
      void (async () => {
        try {
          for (const hook of this.#beforeCloseHooks) {
            await hook();
          }
        } finally {
          await this.invoke({ kind: "close", attempt: detail, ready: true }).catch(() => {});
        }
      })();
    };
    window.addEventListener("rsi-native-close", onNativeClose);
    void this.invoke({ kind: "hello" }).catch(() => {});
    return () => {
      window.removeEventListener("rsi-native-close", onNativeClose);
    };
  }

  async copyText(text: string): Promise<void> {
    if (
      this.isDesktop &&
      typeof window !== "undefined" &&
      (typeof window.__RSI_DESKTOP_INVOKE__ === "function" ||
        typeof window.__TAURI_INTERNALS__?.invoke === "function")
    ) {
      await this.invoke({ kind: "clipboard", text });
      return;
    }
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      await navigator.clipboard.writeText(text);
    }
  }
}
