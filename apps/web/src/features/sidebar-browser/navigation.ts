/** Application-known iframe navigation state machine and restart checkpoints. */
import type { BrowserDockTab, BrowserTarget } from "../../kernel/dockkit.ts";
import { MAX_BROWSER_URL_LENGTH, parseBrowserAddress } from "./url.ts";

export const MAX_BROWSER_HISTORY = 100;
export const MAX_BROWSER_CHECKPOINTS = 24;
// ASCII addresses can double under JSON escaping. Include quotes, commas and brackets.
const MAX_CHECKPOINT_CHARS = MAX_BROWSER_CHECKPOINTS * (2 * MAX_BROWSER_URL_LENGTH + 3) + 1;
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
    // An old load has no request ID. A fragment change can skip load entirely.
    const replaceFrame = this.#status === "loading" || target.url.includes("#");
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
    if (!raw || raw.length > MAX_CHECKPOINT_CHARS) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const valid: BrowserTarget[] = [];
    for (let i = Math.max(0, parsed.length - MAX_BROWSER_CHECKPOINTS); i < parsed.length; i++) {
      const address = parsed[i];
      if (typeof address !== "string") continue;
      const checked = parseBrowserAddress(address, applicationOrigin);
      if (checked.ok) valid.push(checked.target);
    }
    return valid;
  } catch {
    return [];
  }
}

function savedAddresses(tabs: readonly BrowserDockTab[]): string[] {
  const urls: string[] = [];
  for (let i = tabs.length - 1; i >= 0 && urls.length < MAX_BROWSER_CHECKPOINTS; i--) {
    const target = tabs[i]!.target;
    if (target) urls.push(target.url);
  }
  return urls;
}

export function saveBrowserCheckpoints(
  previous: readonly BrowserDockTab[],
  tabs: readonly BrowserDockTab[],
  storage?: Pick<Storage, "setItem" | "removeItem"> | null,
): void {
  const saved = savedAddresses(tabs);
  if (previous.length !== tabs.length || tabs.length > MAX_BROWSER_CHECKPOINTS) {
    const before = savedAddresses(previous);
    if (before.length === saved.length && before.every((url, i) => url === saved[i])) return;
  }
  try {
    if (storage === undefined) storage = globalThis.localStorage;
    if (!storage) return;
    if (saved.length) storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, JSON.stringify(saved.reverse()));
    else storage.removeItem(BROWSER_CHECKPOINT_STORAGE_KEY);
  } catch {
    // Storage may be unavailable or full. Open tabs stay usable.
  }
}
