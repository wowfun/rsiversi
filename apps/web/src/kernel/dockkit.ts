import { createStore } from "./store.ts";

export interface Columns {
  sidebar: number;
  center: number;
  rightbar: number;
}

/** Center width protected while the normal right column is open. */
export const CENTER_MIN = 400;
/** Sidebar drag clamp floor. */
export const SIDEBAR_MIN = 264;
/** Sidebar drag clamp ceiling. */
export const SIDEBAR_MAX = 420;
/** Sidebar width before any user drag. */
export const SIDEBAR_DEFAULT = 280;
/** Closed-sidebar rail: a 24px icon column between 16px horizontal paddings. */
export const SIDEBAR_COLLAPSED = 56;
/** Frame width below which the sidebar overlays the main content without a rail. */
export const SIDEBAR_DRAWER_BREAKPOINT = 768;
/** Frame width below which the sidebar auto-collapses to the rail unless manually expanded. */
export const SIDEBAR_AUTO_COLLAPSE = 1024;
/** Right column drag clamp floor. */
export const RIGHTBAR_MIN = 300;
/** Maximum normal right panel width as a fraction of the frame. */
export const RIGHTBAR_MAX_RATIO = 0.7;
/** First-open right panel preference as a fraction of the frame. */
export const RIGHTBAR_DEFAULT_RATIO = 0.45;

export function clampWidth(px: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, Math.round(px)));
}

export function computeColumns(
  viewport: number,
  sidebar: number,
  rightbar: number,
  collapsedWidth = SIDEBAR_COLLAPSED,
  centeredSidebar = false,
): Columns {
  const s = sidebar === 0
    ? collapsedWidth
    : centeredSidebar
      ? viewport / 2
      : clampWidth(sidebar, SIDEBAR_MIN, SIDEBAR_MAX);
  const available = viewport - s - CENTER_MIN;
  const r = rightbar === 0 || available < RIGHTBAR_MIN
    ? 0
    : Math.min(available, clampWidth(rightbar, RIGHTBAR_MIN, viewport * RIGHTBAR_MAX_RATIO));
  return { sidebar: s, center: Math.max(0, viewport - s - r), rightbar: r };
}

export type BuiltinRightDockTab = "files" | "review" | "terminal" | "tasks";

export type RightDockTab =
  | { kind: "builtin"; tab: BuiltinRightDockTab }
  | { kind: "plugin"; key: string };

export const BUILTIN_RIGHT_DOCK_TABS: readonly BuiltinRightDockTab[] = [
  "files",
  "review",
  "terminal",
  "tasks",
];

export const DEFAULT_RIGHT_DOCK_TAB: RightDockTab = { kind: "builtin", tab: "files" };

export function pluginDockKey(pluginId: string, contributionId: string): string {
  return `${pluginId}:${contributionId}`;
}

export function rightDockTabEquals(a: RightDockTab, b: RightDockTab): boolean {
  if (a.kind !== b.kind) return false;
  return a.kind === "builtin"
    ? a.tab === (b as { kind: "builtin"; tab: BuiltinRightDockTab }).tab
    : a.key === (b as { kind: "plugin"; key: string }).key;
}

export function rightDockTabDatasetValue(tab: RightDockTab): string {
  return tab.kind === "builtin" ? tab.tab : `plugin:${tab.key}`;
}

export function truncateDockTabTitle(raw: string, maxChars = 24): string {
  const chars = Array.from(raw);
  if (chars.length <= maxChars) return raw;
  return `${chars.slice(0, Math.max(1, maxChars - 1)).join("")}…`;
}

export interface DockLayoutState {
  leftOpen: boolean;
  rightOpen: boolean;
  rightTab: RightDockTab;
  rightAutoOpenedByPlugin: boolean;
  isCompactViewport: boolean;
  isNarrowViewport: boolean;
  narrowExpanded: boolean;
}

export function createDockStore(initialViewportWidth = 1440) {
  const compact = initialViewportWidth < SIDEBAR_DRAWER_BREAKPOINT;
  const narrow = !compact && initialViewportWidth < SIDEBAR_AUTO_COLLAPSE;
  let wideLeftPref = true;
  const store = createStore<DockLayoutState>({
    leftOpen: !compact && !narrow,
    rightOpen: false,
    rightTab: DEFAULT_RIGHT_DOCK_TAB,
    rightAutoOpenedByPlugin: false,
    isCompactViewport: compact,
    isNarrowViewport: narrow,
    narrowExpanded: false,
  });

  return {
    store,
    toggleLeft: () =>
      store.setState(s => {
        if (s.isCompactViewport) {
          const nextOpen = !s.leftOpen;
          return {
            ...s,
            leftOpen: nextOpen,
            narrowExpanded: nextOpen,
            rightOpen: nextOpen ? false : s.rightOpen,
          };
        }
        if (s.isNarrowViewport) {
          const nextExpanded = !s.narrowExpanded;
          return {
            ...s,
            leftOpen: nextExpanded,
            narrowExpanded: nextExpanded,
          };
        }
        wideLeftPref = !s.leftOpen;
        return {
          ...s,
          leftOpen: wideLeftPref,
        };
      }),
    toggleRight: (tab?: RightDockTab) =>
      store.setState(s => {
        const nextTab = tab ?? s.rightTab;
        const nextOpen =
          tab && s.rightOpen && !rightDockTabEquals(s.rightTab, tab) ? true : !s.rightOpen;
        const collapseLeft = nextOpen && (s.isCompactViewport || s.isNarrowViewport);
        return {
          ...s,
          rightTab: nextTab,
          rightOpen: nextOpen,
          rightAutoOpenedByPlugin: false,
          leftOpen: collapseLeft ? false : s.leftOpen,
          narrowExpanded: collapseLeft ? false : s.narrowExpanded,
        };
      }),
    selectRightTab: (tab: RightDockTab) =>
      store.setState(s => {
        const collapseLeft = s.isCompactViewport || s.isNarrowViewport;
        return {
          ...s,
          rightTab: tab,
          rightOpen: true,
          rightAutoOpenedByPlugin: false,
          leftOpen: collapseLeft ? false : s.leftOpen,
          narrowExpanded: collapseLeft ? false : s.narrowExpanded,
        };
      }),
    autoOpenPluginTab: (key: string) =>
      store.setState(s => {
        const tab: RightDockTab = { kind: "plugin", key };
        const collapseLeft = s.isCompactViewport || s.isNarrowViewport;
        return {
          ...s,
          rightTab: tab,
          rightOpen: true,
          rightAutoOpenedByPlugin: !s.rightOpen ? true : s.rightAutoOpenedByPlugin,
          leftOpen: collapseLeft ? false : s.leftOpen,
          narrowExpanded: collapseLeft ? false : s.narrowExpanded,
        };
      }),
    reconcilePluginTabs: (availableKeys: Pick<ReadonlySet<string>, "has">) =>
      store.setState(s => {
        if (s.rightTab.kind !== "plugin" || availableKeys.has(s.rightTab.key)) {
          return s;
        }
        if (s.rightAutoOpenedByPlugin) {
          return {
            ...s,
            rightOpen: false,
            rightTab: DEFAULT_RIGHT_DOCK_TAB,
            rightAutoOpenedByPlugin: false,
          };
        }
        return {
          ...s,
          rightTab: DEFAULT_RIGHT_DOCK_TAB,
          rightAutoOpenedByPlugin: false,
        };
      }),
    closeCompactDrawers: () =>
      store.setState(s =>
        s.isCompactViewport
          ? { ...s, leftOpen: false, narrowExpanded: false, rightOpen: false, rightAutoOpenedByPlugin: false }
          : s,
      ),
    syncViewportWidth: (width: number) =>
      store.setState(s => {
        const isCompact = width < SIDEBAR_DRAWER_BREAKPOINT;
        const isNarrow = !isCompact && width < SIDEBAR_AUTO_COLLAPSE;
        if (isCompact === s.isCompactViewport && isNarrow === s.isNarrowViewport) return s;
        return {
          ...s,
          isCompactViewport: isCompact,
          isNarrowViewport: isNarrow,
          narrowExpanded: false,
          leftOpen: !isCompact && !isNarrow ? wideLeftPref : false,
          rightOpen: isCompact ? false : s.rightOpen,
          rightAutoOpenedByPlugin: isCompact ? false : s.rightAutoOpenedByPlugin,
        };
      }),
  };
}

export const PREVIEW_DECODE_BOUNDS = {
  maxTextBytes: 2 * 1024 * 1024,
  maxImageBytes: 16 * 1024 * 1024,
  maxSpreadsheetBytes: 8 * 1024 * 1024,
  timeoutMs: 15_000,
} as const;

export interface BoundedPreviewTask<T> {
  promise: Promise<T>;
  abort: (reason?: unknown) => void;
}

export function createBoundedPreviewTask<T>(
  run: (signal: AbortSignal) => Promise<T>,
  timeoutMs: number = PREVIEW_DECODE_BOUNDS.timeoutMs,
  parentSignal?: AbortSignal,
): BoundedPreviewTask<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;

  const onParentAbort = () => {
    controller.abort(parentSignal?.reason ?? new DOMException("Preview aborted", "AbortError"));
  };
  if (parentSignal) {
    if (parentSignal.aborted) {
      onParentAbort();
    } else {
      parentSignal.addEventListener("abort", onParentAbort, { once: true });
    }
  }

  const cleanup = () => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    parentSignal?.removeEventListener("abort", onParentAbort);
  };

  if (timeoutMs > 0 && !controller.signal.aborted) {
    timer = setTimeout(() => {
      controller.abort(new DOMException("Preview timed out", "TimeoutError"));
    }, timeoutMs);
  }

  const promise = Promise.resolve()
    .then(() => {
      if (controller.signal.aborted) {
        throw controller.signal.reason ?? new DOMException("Preview aborted", "AbortError");
      }
      return run(controller.signal);
    })
    .finally(cleanup);

  return {
    promise,
    abort(reason?: unknown) {
      if (!controller.signal.aborted) {
        controller.abort(reason ?? new DOMException("Preview aborted", "AbortError"));
      }
      cleanup();
    },
  };
}

export interface ViewerLruPool<K, V> {
  readonly capacity: number;
  readonly size: number;
  has: (key: K) => boolean;
  get: (key: K) => V | undefined;
  set: (key: K, value: V) => void;
  delete: (key: K) => boolean;
  clear: () => void;
  keys: () => K[];
}

export function createViewerLruPool<K, V>(
  capacity = 2,
  onEvict?: (key: K, value: V) => void,
): ViewerLruPool<K, V> {
  const cap = Math.max(1, Math.floor(capacity));
  const entries = new Map<K, V>();

  return {
    capacity: cap,
    get size() {
      return entries.size;
    },
    has(key: K) {
      return entries.has(key);
    },
    get(key: K) {
      if (!entries.has(key)) return undefined;
      const value = entries.get(key)!;
      entries.delete(key);
      entries.set(key, value);
      return value;
    },
    set(key: K, value: V) {
      if (entries.has(key)) {
        const previous = entries.get(key)!;
        entries.delete(key);
        if (previous !== value) onEvict?.(key, previous);
      }
      entries.set(key, value);
      while (entries.size > cap) {
        const oldestKey = entries.keys().next().value as K;
        const oldestValue = entries.get(oldestKey)!;
        entries.delete(oldestKey);
        onEvict?.(oldestKey, oldestValue);
      }
    },
    delete(key: K) {
      if (!entries.has(key)) return false;
      const value = entries.get(key)!;
      entries.delete(key);
      onEvict?.(key, value);
      return true;
    },
    clear() {
      if (entries.size === 0) return;
      const snapshot = Array.from(entries.entries());
      entries.clear();
      for (const [key, value] of snapshot) {
        onEvict?.(key, value);
      }
    },
    keys() {
      return Array.from(entries.keys());
    },
  };
}
