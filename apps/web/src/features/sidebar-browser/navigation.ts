/** Application-known iframe navigation state machine and restart checkpoints. */
import type { BrowserDockTab, BrowserTarget } from "../../kernel/dockkit.ts";
import { MAX_BROWSER_URL_LENGTH, parseBrowserAddress } from "./url.ts";

export const MAX_BROWSER_HISTORY = 100;
export const MAX_BROWSER_CHECKPOINTS = 24;
export const BROWSER_CHECKPOINT_STORAGE_KEY = "rsi.sidebarBrowser.tabs.v1";

export class BrowserNavigation {
  readonly #entries: BrowserTarget[] = [];
  #index = -1;
  #status: "empty" | "loading" | "known" | "unknown" = "empty";

  get current() { return this.#entries[this.#index]; }
  get status() { return this.#status; }
  get canGoBack() { return this.#status !== "unknown" && this.#index > 0; }
  get canGoForward() { return this.#status !== "unknown" && this.#index < this.#entries.length - 1; }

  navigate(target: BrowserTarget) {
    if (target.url !== this.current?.url) {
      this.#entries.length = this.#index + 1;
      if (this.#entries.length === MAX_BROWSER_HISTORY) this.#entries.shift();
      this.#index = this.#entries.push(target) - 1;
    }
    return this.#load(target);
  }

  back() {
    if (this.canGoBack) return this.#load(this.#entries[--this.#index]!);
  }

  forward() {
    if (this.canGoForward) return this.#load(this.#entries[++this.#index]!);
  }

  reload() {
    const target = this.current;
    if (target) return this.#load(target);
  }

  frameLoaded() {
    if (this.#status === "loading") this.#status = "known";
    else if (this.#status === "known") this.#status = "unknown";
  }

  #load(target: BrowserTarget) {
    // The iframe load event has no request identifier.
    const replaceFrame = this.#status === "loading";
    this.#status = "loading";
    return {target, replaceFrame};
  }
}

export function loadBrowserCheckpoints(
  applicationOrigin?: string,
  storage?: Pick<Storage, "getItem"> | null,
): BrowserTarget[] {
  try {
    if (storage === undefined) storage = globalThis.localStorage;
    const raw = storage?.getItem(BROWSER_CHECKPOINT_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const valid: BrowserTarget[] = [];
    for (const item of parsed.slice(-MAX_BROWSER_CHECKPOINTS)) {
      if (typeof item?.url !== "string") continue;
      const checked = parseBrowserAddress(item.url, applicationOrigin);
      if (!checked.ok) continue;
      const title = typeof item.title === "string" && item.title.length <= MAX_BROWSER_URL_LENGTH
        ? item.title.trim() : "";
      valid.push(title ? { ...checked.target, title } : checked.target);
    }
    return valid;
  } catch {
    return [];
  }
}

export function saveBrowserCheckpoints(
  tabs: readonly BrowserDockTab[],
  storage?: Pick<Storage, "setItem" | "removeItem"> | null,
): void {
  try {
    if (storage === undefined) storage = globalThis.localStorage;
    if (!storage) return;
    const saved = [];
    for (let i = tabs.length - 1; i >= 0 && saved.length < MAX_BROWSER_CHECKPOINTS; i--) {
      const target = tabs[i]!.target;
      if (target) saved.push({ title: target.title, url: target.url });
    }
    if (saved.length) storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, JSON.stringify(saved.reverse()));
    else storage.removeItem(BROWSER_CHECKPOINT_STORAGE_KEY);
  } catch {
    // Storage may be unavailable or full. Open tabs stay usable.
  }
}
