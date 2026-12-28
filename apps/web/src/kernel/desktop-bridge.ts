import type { WorkspaceLocation } from "../models/session-store.ts";
import { decodeBase64Strict } from "./base64.ts";

import descriptor from "../../../../crates/rsi/desktop-bridge/wire-contract.json" with { type: "json" };

export const DESKTOP_BRIDGE_PROTOCOL = Object.freeze(descriptor);

const NATIVE_TOKEN_RE = /^[0-9a-fA-F]{64}$/;

const INTERACTIVE_TITLEBAR_TAGS = new Set([
  "A",
  "BUTTON",
  "INPUT",
  "SELECT",
  "TEXTAREA",
  "LABEL",
  "SUMMARY",
  "DETAILS",
]);

const INTERACTIVE_TITLEBAR_ROLES = new Set([
  "button",
  "link",
  "menuitem",
  "tab",
  "checkbox",
  "radio",
  "switch",
  "option",
  "combobox",
  "searchbox",
  "slider",
  "spinbutton",
]);

export interface ClipboardImagePayload {
  bytes: Uint8Array<ArrayBuffer>;
  mediaType: string;
  width: number;
  height: number;
}

interface SessionFile {
  target: string;
  location: WorkspaceLocation;
  path: string;
  device: string | null;
}

type FileSaveResult = {status:"saved";path:string} | {status:"cancelled";path:null};

export interface NativeFileDropEntry {
  path: string;
  name: string;
  isDirectory: boolean;
}

export interface NativeFileDropDetail {
  phase: "enter" | "over" | "drop" | "leave";
  position: { x: number; y: number } | null;
  entries: NativeFileDropEntry[];
}

declare global {
  interface Window {
    __RSI_DESKTOP_INVOKE__?: (payload: string) => Promise<unknown>;
  }
}

function isTopDesktopWindow(): boolean {
  if (typeof window === "undefined") return false;
  if (window.top !== undefined && window !== window.top) return false;
  return typeof window.__RSI_DESKTOP_INVOKE__ === "function";
}

function isInteractiveTitlebarElement(el: Element): boolean {
  if (INTERACTIVE_TITLEBAR_TAGS.has(el.tagName)) return true;
  if (el.hasAttribute("data-rsi-no-drag")) return true;
  const editable = el.getAttribute("contenteditable");
  if (editable !== null && editable !== "false") return true;
  const tabIndex = el.getAttribute("tabindex");
  if (tabIndex !== null && tabIndex !== "-1") return true;
  const role = el.getAttribute("role");
  if (role !== null && INTERACTIVE_TITLEBAR_ROLES.has(role)) return true;
  return false;
}

/**
 * Determines whether a pointer press inside a custom titlebar should trigger
 * native window dragging rather than interacting with an embedded control.
 */
export function shouldInitiateTitlebarDrag(path: readonly EventTarget[]): boolean {
  const direct = path[0];
  for (const node of path) {
    if (!node || typeof (node as Element).getAttribute !== "function") continue;
    const el = node as Element;
    const attr = el.getAttribute("data-rsi-drag-region");
    if (isInteractiveTitlebarElement(el) && attr === null) return false;
    if (attr === null) continue;
    if (attr === "false") return false;
    if (attr === "deep") return true;
    if (attr === "" || attr === "true") return el === direct;
  }
  return false;
}

function parseNativeFileDrop(raw: unknown): NativeFileDropDetail | null {
  if (!raw || typeof raw !== "object") return null;
  const rec = raw as Record<string, unknown>;
  const phase = rec.phase;
  if (phase !== "enter" && phase !== "over" && phase !== "drop" && phase !== "leave") return null;
  const posRaw = rec.position;
  const position =
    posRaw && typeof posRaw === "object" &&
    typeof (posRaw as { x?: unknown }).x === "number" &&
    typeof (posRaw as { y?: unknown }).y === "number"
      ? { x: (posRaw as { x: number }).x, y: (posRaw as { y: number }).y }
      : null;
  const entriesRaw = Array.isArray(rec.entries) ? rec.entries : [];
  const entries: NativeFileDropEntry[] = [];
  for (const item of entriesRaw) {
    if (!item || typeof item !== "object") continue;
    const entry = item as Record<string, unknown>;
    if (typeof entry.path !== "string" || !entry.path) continue;
    entries.push({
      path: entry.path,
      name: typeof entry.name === "string" && entry.name ? entry.name : entry.path,
      isDirectory: entry.is_directory === true,
    });
  }
  return { phase, position, entries };
}

export interface DesktopRelease {
  version: string;
  package: { name: string; digest: string } | null;
}

export class DesktopBridgeClient {
  readonly isDesktop: boolean;
  release?: Promise<DesktopRelease | undefined>;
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
    if (typeof window.__RSI_DESKTOP_INVOKE__ !== "function") return null;
    const payload = JSON.stringify({
      protocol: DESKTOP_BRIDGE_PROTOCOL,
      operation,
    });
    return window.__RSI_DESKTOP_INVOKE__(payload);
  }

  async saveFile(name: string, mode: "download" | "save_as", source: SessionFile): Promise<FileSaveResult> {
    const result = await this.invoke({kind:"file_save", name, mode, source}) as FileSaveResult | null;
    if ((result?.status === "saved" && typeof result.path === "string") ||
        (result?.status === "cancelled" && result.path === null)) return result;
    throw new Error("Invalid native save result");
  }

  async dragFile(name: string, source: SessionFile): Promise<boolean> {
    return await this.invoke({kind:"file_drag_out", name, source}) === true;
  }

  async pickLocalFiles(): Promise<NativeFileDropEntry[]> {
    const entries = await this.invoke({kind:"pick_local_files"});
    return parseNativeFileDrop({phase:"drop", entries})?.entries ?? [];
  }

  #theme?: string;
  #trayLocale?: string | null;
  #trayChange = Promise.resolve();
  syncPresentation(theme: "system" | "light" | "dark", tray: boolean, locale: string, failed: (key:string)=>void) {
    if (!this.isDesktop) return;
    if (this.#theme !== theme) {
      this.#theme = theme;
      void this.invoke({kind:"set_theme", theme}).catch(() => failed("desktop.themeFailed"));
    }
    const next = tray ? locale : null;
    if (this.#trayLocale !== next) {
      this.#trayLocale = next;
      this.#trayChange = this.#trayChange.then(async () => {
        if (this.#trayLocale === next) await this.invoke({kind:"set_tray", enabled:tray, locale});
      }).catch(() => failed("desktop.trayUnavailable"));
    }
    return this.#trayChange;
  }

  async pickDirectory(): Promise<string | null> {
    if (!this.isDesktop) return null;
    const res = (await this.invoke({ kind: "pick_directory" })) as { path?: unknown } | null;
    return typeof res?.path === "string" && res.path.length > 0 ? res.path : null;
  }

  async readClipboardImage(): Promise<ClipboardImagePayload | null> {
    if (!this.isDesktop) return null;
    const res = (await this.invoke({ kind: "read_clipboard_image" })) as {
      media_type?: unknown;
      base64?: unknown;
      width?: unknown;
      height?: unknown;
    } | null;
    if (!res || typeof res.base64 !== "string" || !res.base64) return null;
    const mediaType = typeof res.media_type === "string" && res.media_type ? res.media_type : "image/png";
    const width = Number(res.width ?? 0);
    const height = Number(res.height ?? 0);
    if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
      return null;
    }
    return {
      bytes: decodeBase64Strict(res.base64),
      mediaType,
      width,
      height,
    };
  }

  async startWindowDrag(): Promise<boolean> {
    if (!this.isDesktop) return false;
    const res = (await this.invoke({ kind: "start_window_drag" })) as { ok?: unknown } | null;
    return res?.ok === true;
  }

  async toggleMaximize(): Promise<boolean> {
    if (!this.isDesktop) return false;
    const res = (await this.invoke({ kind: "toggle_maximize" })) as { ok?: unknown } | null;
    return res?.ok === true;
  }

  bindTitlebarDrag(container: HTMLElement): () => void {
    if (!this.isDesktop) return () => {};
    let x: number;
    let y: number;
    const cancel = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", cancel);
      window.removeEventListener("blur", cancel);
    };
    const move = (event: MouseEvent) => {
      if (!(event.buttons & 1)) return cancel();
      if (event.screenX === x && event.screenY === y) return;
      cancel();
      void this.startWindowDrag().catch(() => {});
    };
    const down = (event: MouseEvent) => {
      if (event.button !== 0 || !shouldInitiateTitlebarDrag(event.composedPath())) return;
      event.preventDefault();
      if (event.detail === 2) {
        void this.toggleMaximize().catch(() => {});
        return;
      }
      // GTK takes the next press away from the WebView once native drag starts.
      x = event.screenX;
      y = event.screenY;
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", cancel);
      window.addEventListener("blur", cancel);
    };
    container.addEventListener("mousedown", down);
    return () => {
      cancel();
      container.removeEventListener("mousedown", down);
    };
  }

  onNativeFileDrop(listener: (detail: NativeFileDropDetail) => void): () => void {
    if (!this.isDesktop || typeof window === "undefined") {
      return () => {};
    }
    const handler = (event: Event) => {
      const detail = parseNativeFileDrop((event as CustomEvent<unknown>).detail);
      if (detail) listener(detail);
    };
    window.addEventListener("rsi-native-file-drop", handler);
    return () => {
      window.removeEventListener("rsi-native-file-drop", handler);
    };
  }

  async exportOpen(event: Record<string, unknown>): Promise<{ token: string }> {
    const res = (await this.invoke({ kind: "export_open", event })) as { token?: unknown } | null;
    const token = typeof res?.token === "string" ? res.token : "";
    if (!NATIVE_TOKEN_RE.test(token)) {
      throw new Error("Invalid native export reservation token");
    }
    return { token };
  }

  async exportWrite(token: string, event: Record<string, unknown>): Promise<void> {
    await this.invoke({ kind: "export_write", token, event });
  }

  async exportFinish(token: string): Promise<{ filename: string; bytes: number }> {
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
    await this.invoke({ kind: "export_cancel", token }).catch(() => {});
  }

  bindLifecycle(hello?: Promise<unknown>): () => void {
    if (!this.isDesktop) {
      return () => {};
    }
    const onNativeClose = (ev: Event) => {
      const detail = (ev as CustomEvent<unknown>).detail;
      if (typeof detail !== "number") return;
      void (async () => {
        let ready = true;
        for (const hook of this.#beforeCloseHooks) {
          try {
            await hook();
          } catch {
            ready = false;
          }
        }
        await this.invoke({ kind: "close", attempt: detail, ready }).catch(() => {});
      })();
    };
    window.addEventListener("rsi-native-close", onNativeClose);
    this.release = (hello ?? this.invoke({ kind: "hello" })).then(
      greeting => (greeting as { desktop: DesktopRelease } | null)?.desktop, () => undefined,
    );
    return () => {
      window.removeEventListener("rsi-native-close", onNativeClose);
    };
  }

  async copyText(text: string): Promise<void> {
    if (this.isDesktop) {
      await this.invoke({ kind: "clipboard", text });
      return;
    }
    await navigator.clipboard.writeText(text);
  }
}
