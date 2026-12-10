/** Application-known iframe navigation state machine and restart checkpoints. */
import { parseBrowserAddress, type BrowserTarget } from "./url.ts";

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

export interface BrowserTabCheckpoint {
  readonly id: string;
  readonly title: string;
  readonly url: string;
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
    const entries = [...this.#state.entries.slice(0, this.#state.index + 1), target];
    if (entries.length > MAX_BROWSER_HISTORY) {
      entries.splice(0, entries.length - MAX_BROWSER_HISTORY);
    }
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
  storage: Pick<Storage, "getItem"> | null | undefined =
    typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null,
): BrowserTabCheckpoint[] {
  try {
    const raw = storage?.getItem(BROWSER_CHECKPOINT_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const valid: BrowserTabCheckpoint[] = [];
    for (const item of parsed) {
      if (valid.length >= MAX_BROWSER_CHECKPOINTS) break;
      if (
        !item ||
        typeof item !== "object" ||
        typeof item.id !== "string" ||
        !item.id ||
        typeof item.url !== "string"
      ) {
        continue;
      }
      const checked = parseBrowserAddress(item.url, applicationOrigin);
      if (!checked.ok) continue;
      valid.push({
        id: item.id,
        title: typeof item.title === "string" && item.title.trim() ? item.title.trim() : checked.target.title,
        url: checked.target.url,
      });
    }
    return valid;
  } catch {
    return [];
  }
}

export function saveBrowserCheckpoints(
  checkpoints: readonly BrowserTabCheckpoint[],
  storage: Pick<Storage, "setItem" | "removeItem"> | null | undefined =
    typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null,
): void {
  try {
    if (!storage) return;
    const bounded = checkpoints.slice(-MAX_BROWSER_CHECKPOINTS);
    if (bounded.length === 0) {
      storage.removeItem(BROWSER_CHECKPOINT_STORAGE_KEY);
    } else {
      storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, JSON.stringify(bounded));
    }
  } catch {
    // Ignore storage quota / private mode failures.
  }
}
