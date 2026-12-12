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

export interface BrowserTarget {
  readonly kind: "http" | "https";
  readonly title: string;
  readonly url: string;
}

export interface BrowserDockTab {
  readonly id: string;
  readonly target?: BrowserTarget;
}

export type RightDockTab =
  | { kind: "builtin"; tab: BuiltinRightDockTab }
  | { kind: "browser"; id: string }
  | { kind: "plugin"; key: string };

export const BUILTIN_RIGHT_DOCK_TABS: readonly BuiltinRightDockTab[] = [
  "files",
  "review",
  "terminal",
  "tasks",
];

export const DEFAULT_RIGHT_DOCK_TAB: RightDockTab = { kind: "builtin", tab: "files" };
export const DOCK_SPLIT_MIN_FRACTION = 0.2;
export const DOCK_SPLIT_MAX_FRACTION = 0.8;
export const DOCK_SPLIT_MIN_WIDTH = 560;
export const DOCK_FLOAT_TOP_CLEARANCE = 20;
export const DOCK_FLOAT_MIN_WIDTH = 340;
export const DOCK_FLOAT_MIN_HEIGHT = 260;

export interface DockFloatRect {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

function sameRect(a: DockFloatRect, b: DockFloatRect): boolean {
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

export function clampSplitRatio(ratio: number): number {
  if (!Number.isFinite(ratio)) return 0.5;
  return Math.min(DOCK_SPLIT_MAX_FRACTION, Math.max(DOCK_SPLIT_MIN_FRACTION, ratio));
}

export function clampFloatRect(
  rect: DockFloatRect,
  viewportWidth: number,
  viewportHeight: number,
): DockFloatRect {
  const maxW = Math.max(DOCK_FLOAT_MIN_WIDTH, viewportWidth - 24);
  const maxH = Math.max(DOCK_FLOAT_MIN_HEIGHT, viewportHeight - DOCK_FLOAT_TOP_CLEARANCE - 16);
  const width = clampWidth(rect.width, DOCK_FLOAT_MIN_WIDTH, maxW);
  const height = clampWidth(rect.height, DOCK_FLOAT_MIN_HEIGHT, maxH);
  const maxX = Math.max(8, viewportWidth - width - 8);
  const maxY = Math.max(DOCK_FLOAT_TOP_CLEARANCE, viewportHeight - height - 8);
  const x = clampWidth(rect.x, 8, maxX);
  const y = clampWidth(rect.y, DOCK_FLOAT_TOP_CLEARANCE, maxY);
  return { x, y, width, height };
}

export function pluginDockKey(pluginId: string, contributionId: string): string {
  return `${pluginId}:${contributionId}`;
}

export function rightDockTabEquals(a: RightDockTab | null, b: RightDockTab | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  switch (a.kind) {
    case "builtin": return b.kind === "builtin" && a.tab === b.tab;
    case "browser": return b.kind === "browser" && a.id === b.id;
    case "plugin": return b.kind === "plugin" && a.key === b.key;
  }
}

export function rightDockTabDatasetValue(tab: RightDockTab): string {
  if (tab.kind === "builtin") return tab.tab;
  if (tab.kind === "browser") return `browser:${tab.id}`;
  return `plugin:${tab.key}`;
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
  browserTabs: readonly BrowserDockTab[];
  secondaryTab: RightDockTab | null;
  splitRatio: number;
  floatMode: boolean;
  floatRect: DockFloatRect;
  fullscreen: boolean;
  isCompactViewport: boolean;
  isNarrowViewport: boolean;
  narrowExpanded: boolean;
}

function showInspector(state: DockLayoutState, tab: RightDockTab, autoOpened = false): DockLayoutState {
  const collapseLeft = state.isCompactViewport || state.isNarrowViewport;
  return {
    ...state,
    rightTab: tab,
    secondaryTab: rightDockTabEquals(state.secondaryTab, tab) ? null : state.secondaryTab,
    rightOpen: true,
    rightAutoOpenedByPlugin: autoOpened,
    leftOpen: collapseLeft ? false : state.leftOpen,
    narrowExpanded: collapseLeft ? false : state.narrowExpanded,
  };
}

export function createDockStore(initialViewportWidth = 1440) {
  const compact = initialViewportWidth < SIDEBAR_DRAWER_BREAKPOINT;
  const narrow = !compact && initialViewportWidth < SIDEBAR_AUTO_COLLAPSE;
  let wideLeftPref = true;
  let nextBrowserSeq = 1;
  const browserId = () => 'browser-' + nextBrowserSeq++;
  const defaultFloat = clampFloatRect(
    { x: Math.max(16, initialViewportWidth - 620), y: 56, width: 580, height: 640 },
    Math.max(initialViewportWidth, 800),
    900,
  );
  const store = createStore<DockLayoutState>({
    leftOpen: !compact && !narrow,
    rightOpen: false,
    rightTab: DEFAULT_RIGHT_DOCK_TAB,
    rightAutoOpenedByPlugin: false,
    browserTabs: [],
    secondaryTab: null,
    splitRatio: 0.5,
    floatMode: false,
    floatRect: defaultFloat,
    fullscreen: false,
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
      store.setState(s => s.rightOpen && (!tab || rightDockTabEquals(s.rightTab, tab))
        ? { ...s, rightOpen: false, rightAutoOpenedByPlugin: false, fullscreen: false }
        : showInspector(s, tab ?? s.rightTab)),
    selectRightTab: (tab: RightDockTab) => store.setState(s => showInspector(s, tab)),
    resetBrowserTabs: (targets: readonly BrowserTarget[]) =>
      store.setState(s => ({
        ...s,
        browserTabs: targets.map(target => ({ id: browserId(), target })),
        rightTab: s.rightTab.kind === "browser" ? DEFAULT_RIGHT_DOCK_TAB : s.rightTab,
        secondaryTab: s.secondaryTab?.kind === "browser" ? null : s.secondaryTab,
      })),
    openBrowserTab: () => {
      const id = browserId();
      store.setState(s => ({
        ...showInspector(s, { kind: "browser", id }),
        browserTabs: [...s.browserTabs, { id }],
      }));
      return id;
    },
    navigateBrowserTab: (id: string, target: BrowserTarget) => {
      const state = store.getSnapshot();
      const index = state.browserTabs.findIndex(tab => tab.id === id);
      if (index < 0 || state.browserTabs[index]!.target?.url === target.url) return false;
      store.setState({ ...state, browserTabs: state.browserTabs.with(index, { id, target }) });
      return true;
    },
    closeBrowserTab: (id: string) =>
      store.setState(s => {
        const browserTabs = s.browserTabs.filter(item => item.id !== id);
        if (browserTabs.length === s.browserTabs.length) return s;
        const closedTab: RightDockTab = { kind: "browser", id };
        const nextSecondary =
          s.secondaryTab && rightDockTabEquals(s.secondaryTab, closedTab) ? null : s.secondaryTab;
        const nextPrimary = rightDockTabEquals(s.rightTab, closedTab)
          ? (browserTabs.length > 0
            ? { kind: "browser" as const, id: browserTabs[browserTabs.length - 1]!.id }
            : DEFAULT_RIGHT_DOCK_TAB)
          : s.rightTab;
        return {
          ...s,
          browserTabs,
          rightTab: nextPrimary,
          secondaryTab: nextSecondary && rightDockTabEquals(nextSecondary, nextPrimary) ? null : nextSecondary,
        };
      }),
    toggleSplit: (secondary?: RightDockTab | null, dockWidthPx?: number) =>
      store.setState(s => {
        if (secondary === null) return s.secondaryTab ? { ...s, secondaryTab: null } : s;
        if (dockWidthPx !== undefined && dockWidthPx < DOCK_SPLIT_MIN_WIDTH) {
          return s.secondaryTab ? { ...s, secondaryTab: null } : s;
        }
        if (s.secondaryTab && !secondary) {
          return { ...s, secondaryTab: null };
        }
        const candidate: RightDockTab =
          secondary ??
          (s.rightTab.kind === "builtin" && s.rightTab.tab === "review"
            ? { kind: "builtin", tab: "files" }
            : { kind: "builtin", tab: "review" });
        if (rightDockTabEquals(candidate, s.rightTab)) {
          return { ...s, secondaryTab: null };
        }
        return {
          ...s,
          rightOpen: true,
          secondaryTab: candidate,
        };
      }),
    setSplitRatio: (ratio: number) =>
      store.setState(s => {
        const clamped = clampSplitRatio(ratio);
        return clamped === s.splitRatio ? s : { ...s, splitRatio: clamped };
      }),
    toggleFloat: (viewportWidth = 1440, viewportHeight = 900) =>
      store.setState(s => {
        const nextFloat = !s.floatMode;
        return {
          ...s,
          rightOpen: true,
          floatMode: nextFloat,
          fullscreen: nextFloat ? false : s.fullscreen,
          floatRect: clampFloatRect(s.floatRect, viewportWidth, viewportHeight),
        };
      }),
    setFloatRect: (rect: DockFloatRect, viewportWidth: number, viewportHeight: number) =>
      store.setState(s => {
        const floatRect = clampFloatRect(rect, viewportWidth, viewportHeight);
        return sameRect(floatRect, s.floatRect) ? s : { ...s, floatRect };
      }),
    toggleFullscreen: () =>
      store.setState(s => {
        const nextFullscreen = !s.fullscreen;
        return {
          ...s,
          rightOpen: true,
          fullscreen: nextFullscreen,
          floatMode: nextFullscreen ? false : s.floatMode,
        };
      }),
    autoOpenPluginTab: (key: string) =>
      store.setState(s => showInspector(s, { kind: "plugin", key }, !s.rightOpen || s.rightAutoOpenedByPlugin)),
    reconcilePluginTabs: (availableKeys: Pick<ReadonlySet<string>, "has">) =>
      store.setState(s => {
        const secondaryGone =
          s.secondaryTab?.kind === "plugin" && !availableKeys.has(s.secondaryTab.key);
        const primaryGone = s.rightTab.kind === "plugin" && !availableKeys.has(s.rightTab.key);
        if (!primaryGone && !secondaryGone) return s;
        const nextSecondary = secondaryGone ? null : s.secondaryTab;
        if (!primaryGone) {
          return { ...s, secondaryTab: nextSecondary };
        }
        if (s.rightAutoOpenedByPlugin) {
          return {
            ...s,
            rightOpen: false,
            rightTab: DEFAULT_RIGHT_DOCK_TAB,
            secondaryTab: null,
            rightAutoOpenedByPlugin: false,
          };
        }
        return {
          ...s,
          rightTab: DEFAULT_RIGHT_DOCK_TAB,
          secondaryTab: nextSecondary && rightDockTabEquals(nextSecondary, DEFAULT_RIGHT_DOCK_TAB) ? null : nextSecondary,
          rightAutoOpenedByPlugin: false,
        };
      }),
    closeCompactDrawers: () =>
      store.setState(s =>
        s.isCompactViewport
          ? {
              ...s,
              leftOpen: false,
              narrowExpanded: false,
              rightOpen: false,
              fullscreen: false,
              floatMode: false,
              rightAutoOpenedByPlugin: false,
            }
          : s,
      ),
    syncViewportWidth: (width: number, height = 900) =>
      store.setState(s => {
        const isCompact = width < SIDEBAR_DRAWER_BREAKPOINT;
        const isNarrow = !isCompact && width < SIDEBAR_AUTO_COLLAPSE;
        const sameLayout = isCompact === s.isCompactViewport && isNarrow === s.isNarrowViewport;
        if (sameLayout && !s.floatMode) return s;
        const floatRect = s.floatMode ? clampFloatRect(s.floatRect, width, height) : s.floatRect;
        if (sameLayout) return sameRect(floatRect, s.floatRect) ? s : { ...s, floatRect };
        return {
          ...s,
          isCompactViewport: isCompact,
          isNarrowViewport: isNarrow,
          narrowExpanded: false,
          floatRect,
          floatMode: isCompact ? false : s.floatMode,
          secondaryTab: isCompact ? null : s.secondaryTab,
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
  maxDocumentBytes: 16 * 1024 * 1024,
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
