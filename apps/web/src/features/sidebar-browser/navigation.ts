/** Application-known iframe navigation state machine and restart checkpoints. */
import type { BrowserDockTab, BrowserTarget } from "../../kernel/dockkit.ts";
import { MAX_BROWSER_URL_LENGTH, parseBrowserAddress } from "./url.ts";

export const MAX_BROWSER_HISTORY = 100;
export const MAX_BROWSER_CHECKPOINTS = 24;
export const BROWSER_CHECKPOINT_STORAGE_KEY = "rsi.sidebarBrowser.tabs.v1";

export type BrowserNavigationStatus =
  | { readonly status: "empty" }
  | { readonly status: "loading"; readonly revision: number }
  | { readonly status: "known"; readonly revision: number }
  | { readonly status: "unknown"; readonly revision: number };

export interface BrowserNavigationRequest {
  readonly revision: number;
  readonly target: BrowserTarget;
}

export interface BrowserNavigationState {
  readonly entries: readonly BrowserTarget[];
  readonly index: number;
  readonly request: BrowserNavigationRequest | undefined;
  readonly navigation: BrowserNavigationStatus;
}

export class BrowserNavigation {
  #state: BrowserNavigationState;

  constructor(initial: BrowserNavigationState = BrowserNavigation.empty()) {
    this.#state = initial;
  }

  static empty(): BrowserNavigationState {
    return {
      entries: [],
      index: -1,
      request: undefined,
      navigation: { status: "empty" },
    };
  }

  static current(state: BrowserNavigationState | undefined): BrowserTarget | undefined {
    if (!state || state.index < 0 || state.index >= state.entries.length) return undefined;
    return state.entries[state.index];
  }

  static canGoBack(state: BrowserNavigationState): boolean {
    return state.navigation.status !== "unknown" && state.index > 0;
  }

  static canGoForward(state: BrowserNavigationState): boolean {
    return (
      state.navigation.status !== "unknown" &&
      state.index >= 0 &&
      state.index < state.entries.length - 1
    );
  }

  get snapshot(): BrowserNavigationState {
    return this.#state;
  }

  get canGoBack(): boolean {
    return BrowserNavigation.canGoBack(this.#state);
  }

  get canGoForward(): boolean {
    return BrowserNavigation.canGoForward(this.#state);
  }

  navigate(target: BrowserTarget): BrowserNavigationRequest {
    const end = this.#state.index + 1;
    const entries = this.#state.entries.slice(Math.max(0, end + 1 - MAX_BROWSER_HISTORY), end);
    entries.push(target);
    return this.#request(target, { ...this.#state, entries, index: entries.length - 1 });
  }

  back(): BrowserNavigationRequest | undefined {
    if (!this.canGoBack) return undefined;
    const index = this.#state.index - 1;
    const target = this.#state.entries[index]!;
    return this.#request(target, { ...this.#state, index });
  }

  forward(): BrowserNavigationRequest | undefined {
    if (!this.canGoForward) return undefined;
    const index = this.#state.index + 1;
    const target = this.#state.entries[index]!;
    return this.#request(target, { ...this.#state, index });
  }

  reload(): BrowserNavigationRequest | undefined {
    const target = BrowserNavigation.current(this.#state);
    return target ? this.#request(target, this.#state) : undefined;
  }

  frameLoaded(revision: number): void {
    const nav = this.#state.navigation;
    if (nav.status === "empty" || nav.revision !== revision) return;
    if (nav.status === "loading") {
      this.#state = { ...this.#state, navigation: { status: "known", revision } };
    } else if (nav.status === "known") {
      this.#state = { ...this.#state, navigation: { status: "unknown", revision } };
    }
  }

  #request(target: BrowserTarget, basis: BrowserNavigationState): BrowserNavigationRequest {
    const request: BrowserNavigationRequest = {
      revision: (this.#state.request?.revision ?? 0) + 1,
      target,
    };
    this.#state = {
      ...basis,
      request,
      navigation: { status: "loading", revision: request.revision },
    };
    return request;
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
