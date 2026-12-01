/**
 * Native Desktop bridge client (`rsi.desktop.bridge` v6).
 */
export const DESKTOP_BRIDGE_PROTOCOL = {
  name: "rsi.desktop.bridge",
  version: 6,
} as const;

interface TauriInternals {
  invoke?: (cmd: string, args: Record<string, unknown>) => Promise<unknown>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
    __RSI_DESKTOP__?: boolean;
  }
}

export class DesktopBridgeClient {
  readonly isDesktop: boolean;
  #beforeCloseHook: (() => Promise<void>) | null = null;

  constructor() {
    this.isDesktop = Boolean(
      typeof window !== "undefined" &&
        (window.__RSI_DESKTOP__ || typeof window.__TAURI_INTERNALS__?.invoke === "function"),
    );
  }

  onBeforeClose(hook: () => Promise<void>): void {
    this.#beforeCloseHook = hook;
  }

  async invoke(operation: Record<string, unknown>): Promise<unknown> {
    const invokeFn = typeof window !== "undefined" ? window.__TAURI_INTERNALS__?.invoke : undefined;
    if (typeof invokeFn !== "function") return null;
    return invokeFn("rsi_bridge", {
      payload: JSON.stringify({
        protocol: DESKTOP_BRIDGE_PROTOCOL,
        operation,
      }),
    });
  }

  bindLifecycle(): () => void {
    if (typeof window === "undefined" || typeof window.__TAURI_INTERNALS__?.invoke !== "function") {
      return () => {};
    }
    const onNativeClose = (ev: Event) => {
      const detail = (ev as CustomEvent<unknown>).detail;
      if (typeof detail !== "number") return;
      void (async () => {
        try {
          if (this.#beforeCloseHook) {
            await this.#beforeCloseHook();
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
    if (this.isDesktop && typeof window.__TAURI_INTERNALS__?.invoke === "function") {
      await this.invoke({ kind: "clipboard", text });
      return;
    }
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      await navigator.clipboard.writeText(text);
    }
  }
}
