import { createStore } from "./store.ts";

/** Center width protected while the normal right column is open. */
const CENTER_MIN = 400;
/** Expanded navigation width. */
export const SIDEBAR_DEFAULT = 280;
export const SIDEBAR_MIN = 264;
export const SIDEBAR_MAX = 420;
const SIDEBAR_CENTER_MIN = 240;
/** Closed-sidebar rail: a 24px icon column between 16px horizontal paddings. */
export const SIDEBAR_COLLAPSED = 56;
/** The inspector and Web sidebar become drawers below this width. */
export const SIDEBAR_DRAWER_BREAKPOINT = 768;
/** Frame width below which the sidebar auto-collapses unless manually expanded. */
export const SIDEBAR_AUTO_COLLAPSE = 1024;
/** Right column drag clamp floor. */
export const RIGHTBAR_MIN = 300;
/** First-open right panel preference as a fraction of the frame. */
export const RIGHTBAR_DEFAULT_RATIO = 0.45;

export function clampWidth(px: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, Math.round(px)));
}

export function maxSidebarWidth(viewport:number, inspector:boolean):number {
  const reserve = inspector && viewport >= 1100 ? CENTER_MIN + RIGHTBAR_MIN : SIDEBAR_CENTER_MIN;
  return clampWidth(viewport - reserve, SIDEBAR_MIN, SIDEBAR_MAX);
}

export function maxInspectorWidth(viewport: number, sidebar: number): number {
  const limit = Math.floor(viewport * 70 / 100);
  return viewport < 1100 ? limit : Math.min(limit, viewport - sidebar - CENTER_MIN);
}

export type BuiltinRightDockTab = "guide" | "files" | "review" | "terminal" | "tasks";

export interface BrowserTarget {
  readonly kind: "http" | "https";
  readonly title: string;
  readonly url: string;
}

export interface BrowserDockTab {
  readonly id: string;
  readonly target?: BrowserTarget;
}

export type InspectorDocument = {id:string} & (
  | {type:"file"; path:string; name:string; line?:number}
  | {type:"plan" | "context" | "system_prompt" | "compaction" | "compact_command" | "plugin_compaction"; seq:number}
);

export type ChatDockTab = {
  readonly id: string;
  readonly parentId?: string;
  readonly title: string;
  readonly readOnly?: boolean;
};

export type RightDockTab =
  | { kind:"document"; id:string }
  | { kind: "builtin"; tab: BuiltinRightDockTab }
  | { kind: "browser"; id: string }
  | { kind: "chat"; id: string }
  | { kind: "plugin"; key: string };

export const BUILTIN_RIGHT_DOCK_TABS: readonly BuiltinRightDockTab[] = [
  "guide",
  "files",
  "review",
  "terminal",
  "tasks",
];

export const DEFAULT_RIGHT_DOCK_TAB: RightDockTab = { kind: "builtin", tab: "guide" };
export const DOCK_SPLIT_MIN_FRACTION = 0.2;
export const DOCK_SPLIT_MAX_FRACTION = 0.8;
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
  const maxW = Math.max(0, viewportWidth - 16);
  const maxH = Math.max(0, viewportHeight - DOCK_FLOAT_TOP_CLEARANCE - 8);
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

export function rightDockTabEquals(a: RightDockTab, b: RightDockTab): boolean {
  if (a === b) return true;
  switch (a.kind) {
    case "builtin": return b.kind === "builtin" && a.tab === b.tab;
    case "document":
    case "browser":
    case "chat": return b.kind === a.kind && a.id === b.id;
    case "plugin": return b.kind === "plugin" && a.key === b.key;
  }
}

export function rightDockTabDatasetValue(tab: RightDockTab): string {
  if (tab.kind === "builtin") return tab.tab;
  if (tab.kind === "browser" || tab.kind === "document" || tab.kind === "chat") return `${tab.kind}:${tab.id}`;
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
  openTabs: readonly RightDockTab[];
  rightAutoOpenedByPlugin: boolean;
  browserTabs: readonly BrowserDockTab[];
  chatTabs: readonly ChatDockTab[];
  documents: readonly InspectorDocument[];
  secondaryTab: RightDockTab | null;
  splitRatio: number;
  floatMode: boolean;
  floatRect: DockFloatRect;
  fullscreen: boolean;
  isCompactViewport: boolean;
  sidebarMode: "wide" | "narrow" | "drawer";
}

export function isGuideTab(tab: RightDockTab): boolean {
  return tab.kind === "builtin" && tab.tab === "guide";
}

export function isTabClosable(state: Pick<DockLayoutState, "openTabs">, tab: RightDockTab): boolean {
  return !(isGuideTab(tab) && state.openTabs.length === 1 && isGuideTab(state.openTabs[0]!));
}

function sameTabList(a: readonly RightDockTab[], b: readonly RightDockTab[]): boolean {
  return a.length === b.length && a.every((tab, i) => rightDockTabEquals(tab, b[i]!));
}

function placeOpenTab(
  state: DockLayoutState,
  tab: RightDockTab,
  replaceGuide = false,
): readonly RightDockTab[] {
  const existing = state.openTabs.findIndex(item => rightDockTabEquals(item, tab));
  const shouldReplaceGuide = replaceGuide ||
    (!isGuideTab(tab) && (isGuideTab(state.rightTab) || (!state.rightOpen && state.openTabs.length === 1 && isGuideTab(state.openTabs[0]!))));
  if (shouldReplaceGuide && !isGuideTab(tab)) {
    const guideIndex = state.openTabs.findIndex(isGuideTab);
    if (existing >= 0) {
      return guideIndex >= 0 ? state.openTabs.toSpliced(guideIndex, 1) : state.openTabs;
    }
    if (guideIndex >= 0) return state.openTabs.with(guideIndex, tab);
    return [...state.openTabs, tab];
  }
  return existing >= 0 ? state.openTabs : [...state.openTabs, tab];
}

export function selectedDocument({rightTab, documents}: DockLayoutState) {
  if (rightTab.kind === "document") return documents.find(doc => doc.id === rightTab.id);
}

function secondaryBeside({secondaryTab}: DockLayoutState, primary: RightDockTab): RightDockTab | null {
  return secondaryTab && rightDockTabEquals(primary, secondaryTab) ? null : secondaryTab;
}

function showInspector(
  state: DockLayoutState,
  tab: RightDockTab,
  autoOpened = false,
  openTabs: readonly RightDockTab[] = placeOpenTab(state, tab),
): DockLayoutState {
  const leftOpen = state.leftOpen && state.sidebarMode === "wide";
  if (state.rightOpen && state.leftOpen === leftOpen && state.rightAutoOpenedByPlugin === autoOpened
      && rightDockTabEquals(state.rightTab, tab) && sameTabList(state.openTabs, openTabs)) return state;
  return {
    ...state,
    rightTab: tab,
    openTabs,
    secondaryTab: secondaryBeside(state, tab),
    rightOpen: true,
    rightAutoOpenedByPlugin: autoOpened,
    leftOpen,
  };
}

function removeTabs(state: DockLayoutState, shouldRemove: (tab: RightDockTab) => boolean): DockLayoutState {
  const activeIndex = state.openTabs.findIndex(item => rightDockTabEquals(item, state.rightTab));
  const remaining = state.openTabs.filter(tab => !shouldRemove(tab));
  if (remaining.length === state.openTabs.length) return state;
  const removedBrowserIds = new Set(
    state.openTabs.filter(tab => tab.kind === "browser" && shouldRemove(tab)).map(tab => (tab as { kind: "browser"; id: string }).id),
  );
  const removedDocumentIds = new Set(
    state.openTabs.filter(tab => tab.kind === "document" && shouldRemove(tab)).map(tab => (tab as { kind: "document"; id: string }).id),
  );
  const removedChatIds = new Set(
    state.openTabs.filter(tab => tab.kind === "chat" && shouldRemove(tab)).map(tab => (tab as { kind: "chat"; id: string }).id),
  );
  const browserTabs = removedBrowserIds.size
    ? state.browserTabs.filter(item => !removedBrowserIds.has(item.id))
    : state.browserTabs;
  const documents = removedDocumentIds.size
    ? state.documents.filter(item => !removedDocumentIds.has(item.id))
    : state.documents;
  const chatTabs = removedChatIds.size
    ? state.chatTabs.filter(item => !removedChatIds.has(item.id))
    : state.chatTabs;
  if (remaining.length === 0) {
    return {
      ...state,
      browserTabs,
      chatTabs,
      documents,
      openTabs: [DEFAULT_RIGHT_DOCK_TAB],
      rightTab: DEFAULT_RIGHT_DOCK_TAB,
      rightOpen: false,
      fullscreen: false,
      floatMode: false,
      secondaryTab: null,
      rightAutoOpenedByPlugin: false,
    };
  }
  const activeRemoved = shouldRemove(state.rightTab);
  const rightTab = activeRemoved
    ? (remaining[Math.min(Math.max(activeIndex, 0), remaining.length - 1)] ?? remaining[0]!)
    : state.rightTab;
  const secondaryCleaned = state.secondaryTab && shouldRemove(state.secondaryTab) ? null : state.secondaryTab;
  return {
    ...state,
    browserTabs,
    chatTabs,
    documents,
    openTabs: remaining,
    rightTab,
    secondaryTab: secondaryCleaned && rightDockTabEquals(rightTab, secondaryCleaned) ? null : secondaryCleaned,
  };
}

function dismissInspector(state: DockLayoutState, leftOpen: boolean): DockLayoutState {
  return { ...state, leftOpen, rightOpen: false, fullscreen: false, floatMode: false, rightAutoOpenedByPlugin: false };
}

export function createDockStore(initialViewportWidth = 1440, windowMenu = false) {
  const drawerWidth = windowMenu ? SIDEBAR_DEFAULT + SIDEBAR_CENTER_MIN : SIDEBAR_DRAWER_BREAKPOINT;
  const modeFor = (width: number) =>
    width < drawerWidth ? "drawer" : width < SIDEBAR_AUTO_COLLAPSE ? "narrow" : "wide";
  const initialMode = modeFor(initialViewportWidth);
  let wideLeftPref = true;
  let nextBrowserSeq = 1;
  let sessionId: string | null = null;
  const sessions = new Map<string, Pick<DockLayoutState, "rightOpen" | "rightTab" | "openTabs" | "chatTabs" | "documents" | "secondaryTab">>();
  const browserId = () => 'browser-' + nextBrowserSeq++;
  const defaultFloat = clampFloatRect(
    { x: Math.max(16, initialViewportWidth - 620), y: 56, width: 580, height: 640 },
    Math.max(initialViewportWidth, 800),
    900,
  );
  const store = createStore<DockLayoutState>({
    leftOpen: initialMode === "wide",
    rightOpen: false,
    rightTab: DEFAULT_RIGHT_DOCK_TAB,
    openTabs: [DEFAULT_RIGHT_DOCK_TAB],
    rightAutoOpenedByPlugin: false,
    browserTabs: [],
    chatTabs: [],
    documents: [],
    secondaryTab: null,
    splitRatio: 0.5,
    floatMode: false,
    floatRect: defaultFloat,
    fullscreen: false,
    isCompactViewport: initialViewportWidth < SIDEBAR_DRAWER_BREAKPOINT,
    sidebarMode: initialMode,
  });

  return {
    store,
    toggleLeft: () =>
      store.setState(s => {
        const leftOpen = !s.leftOpen;
        if (s.isCompactViewport) return dismissInspector(s, leftOpen);
        if (s.sidebarMode === "wide") wideLeftPref = leftOpen;
        return { ...s, leftOpen };
      }),
    toggleRight: (tab?: RightDockTab) =>
      store.setState(s => s.rightOpen && (!tab || rightDockTabEquals(s.rightTab, tab))
        ? { ...s, rightOpen: false, rightAutoOpenedByPlugin: false, fullscreen: false }
        : showInspector(s, tab ?? s.rightTab)),
    selectRightTab: (tab: RightDockTab, options?: { replaceGuide?: boolean }) =>
      store.setState(s => showInspector(s, tab, false, placeOpenTab(s, tab, options?.replaceGuide))),
    closeTab: (tab: RightDockTab) =>
      store.setState(s => isTabClosable(s, tab)
        ? removeTabs(s, item => rightDockTabEquals(item, tab))
        : s),
    closeOtherTabs: (keep: RightDockTab) =>
      store.setState(s => removeTabs(s, item => !rightDockTabEquals(item, keep))),
    closeTabsToRight: (anchor: RightDockTab) =>
      store.setState(s => {
        const index = s.openTabs.findIndex(item => rightDockTabEquals(item, anchor));
        if (index < 0 || index >= s.openTabs.length - 1) return s;
        const targets = s.openTabs.slice(index + 1);
        return removeTabs(s, item => targets.some(t => rightDockTabEquals(t, item)));
      }),
    selectSession(next: string | null) {
      if (next === sessionId) return;
      const s = store.getSnapshot();
      const nonDefaultTabs = s.openTabs.length !== 1 || !isGuideTab(s.openTabs[0]!);
      if (sessionId && (s.documents.length || s.chatTabs.length || nonDefaultTabs || (s.rightOpen && !s.rightAutoOpenedByPlugin))) {
        const savedTabs = s.openTabs.filter(tab => tab.kind !== "plugin");
        const openTabs = savedTabs.length ? savedTabs : [DEFAULT_RIGHT_DOCK_TAB];
        const rightTab = s.rightTab.kind === "plugin"
          ? (openTabs[0] ?? DEFAULT_RIGHT_DOCK_TAB)
          : s.rightTab;
        const secondaryTab = s.secondaryTab?.kind === "plugin" ? null : s.secondaryTab;
        sessions.set(sessionId, {
          rightTab,
          openTabs,
          chatTabs: s.chatTabs,
          documents: s.documents,
          rightOpen: s.rightOpen && !s.rightAutoOpenedByPlugin,
          secondaryTab,
        });
      }
      sessionId = next;
      const prior = next ? sessions.get(next) : undefined;
      if (next && prior) sessions.delete(next);
      const basePriorTabs = (prior?.openTabs ?? (s.browserTabs.length ? [] : [DEFAULT_RIGHT_DOCK_TAB])).filter(
        tab => tab.kind !== "browser" || s.browserTabs.some(item => item.id === tab.id),
      );
      const missingBrowserTabs: RightDockTab[] = s.browserTabs
        .filter(item => !basePriorTabs.some(tab => tab.kind === "browser" && tab.id === item.id))
        .map(item => ({ kind: "browser", id: item.id }));
      const validPriorTabs = [...basePriorTabs, ...missingBrowserTabs];
      const openTabs = validPriorTabs.length ? validPriorTabs : [DEFAULT_RIGHT_DOCK_TAB];
      const priorTab = prior?.rightTab ?? openTabs[0] ?? DEFAULT_RIGHT_DOCK_TAB;
      const rightTab = openTabs.some(tab => rightDockTabEquals(tab, priorTab))
        ? priorTab
        : openTabs[0] ?? DEFAULT_RIGHT_DOCK_TAB;
      if (!prior && !s.rightOpen && !s.documents.length && !s.chatTabs.length && sameTabList(s.openTabs, openTabs) && rightDockTabEquals(s.rightTab, rightTab)) return;
      store.setState({...s,
        rightOpen: !!prior?.rightOpen && !s.isCompactViewport,
        rightTab,
        openTabs,
        chatTabs: prior?.chatTabs ?? [],
        documents: prior?.documents ?? [],
        secondaryTab: s.isCompactViewport ? null : prior?.secondaryTab ?? null,
        rightAutoOpenedByPlugin: false, fullscreen: false,
      });
    },
    openDocument(document: InspectorDocument) {
      const tab: RightDockTab = {kind:"document", id:document.id};
      store.setState(s => {
        const index = s.documents.findIndex(item => item.id === document.id);
        const next = showInspector(s, tab);
        const saved = s.documents[index];
        if (!saved) return {...next, documents:[...s.documents, document]};
        if (saved.type === "file" && document.type === "file" && saved.line !== document.line) {
          return {...next, documents:s.documents.with(index, document)};
        }
        return next;
      });
    },
    closeDocument(id:string) {
      store.setState(s => {
        if (!s.documents.some(item => item.id === id)) return s;
        return removeTabs(s, tab => tab.kind === "document" && tab.id === id);
      });
    },
    resetBrowserTabs: (targets: readonly BrowserTarget[]) =>
      store.setState(s => {
        const browserTabs = targets.map(target => ({ id: browserId(), target }));
        const kept = s.openTabs.filter(tab => tab.kind !== "browser");
        const added = browserTabs.map(tab => ({ kind: "browser" as const, id: tab.id }));
        const replaceIdleGuide = added.length > 0 && !s.rightOpen && kept.length === 1 && isGuideTab(kept[0]!);
        const openTabs = replaceIdleGuide ? added : [...kept, ...added];
        const finalTabs = openTabs.length ? openTabs : [DEFAULT_RIGHT_DOCK_TAB];
        const rightTab = s.rightTab.kind === "browser" || replaceIdleGuide
          ? (finalTabs[0] ?? DEFAULT_RIGHT_DOCK_TAB)
          : s.rightTab;
        return {
          ...s,
          browserTabs,
          openTabs: finalTabs,
          rightTab,
          secondaryTab: s.rightTab.kind === "browser" || replaceIdleGuide ? secondaryBeside(s, rightTab) : s.secondaryTab,
        };
      }),
    openBrowserTab: (options?: { replaceGuide?: boolean }) => {
      const id = browserId();
      const tab: RightDockTab = { kind: "browser", id };
      store.setState(s => ({
        ...showInspector(s, tab, false, placeOpenTab(s, tab, options?.replaceGuide)),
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
        if (!s.browserTabs.some(item => item.id === id)) return s;
        return removeTabs(s, tab => tab.kind === "browser" && tab.id === id);
      }),
    openChatTab: (chat: ChatDockTab, options?: { split?: boolean; replaceGuide?: boolean }) => {
      const tab: RightDockTab = { kind: "chat", id: chat.id };
      store.setState(s => {
        const idx = s.chatTabs.findIndex(item => item.id === chat.id);
        const chatTabs = idx >= 0 ? s.chatTabs.with(idx, chat) : [...s.chatTabs, chat];
        const openTabs = placeOpenTab(s, tab, options?.replaceGuide);
        if ((options?.split || s.secondaryTab !== null) && !s.isCompactViewport && s.rightOpen && !rightDockTabEquals(s.rightTab, tab)) {
          return {
            ...s,
            chatTabs,
            openTabs,
            rightOpen: true,
            secondaryTab: tab,
            leftOpen: s.leftOpen && s.sidebarMode === "wide",
          };
        }
        return {
          ...showInspector(s, tab, false, openTabs),
          chatTabs,
        };
      });
    },
    closeChatTabs: (predicate?: (chat: ChatDockTab) => boolean) =>
      store.setState(s => {
        const targets = new Set(
          s.chatTabs.filter(item => !predicate || predicate(item)).map(item => item.id),
        );
        if (!targets.size) return s;
        return removeTabs(s, tab => tab.kind === "chat" && targets.has(tab.id));
      }),
    openInSplit: (tab: RightDockTab) =>
      store.setState(s => {
        if (s.isCompactViewport) return showInspector(s, tab);
        const openTabs = placeOpenTab(s, tab);
        if (!s.rightOpen) return showInspector(s, tab, false, openTabs);
        if (rightDockTabEquals(s.rightTab, tab)) {
          const fallback = openTabs.find(item => !rightDockTabEquals(item, tab));
          if (!fallback) return { ...s, openTabs };
          return { ...s, openTabs, rightTab: fallback, secondaryTab: tab };
        }
        return { ...s, rightOpen: true, openTabs, secondaryTab: tab };
      }),
    toggleSplit: () =>
      store.setState(s => {
        if (s.secondaryTab) return { ...s, rightOpen: true, secondaryTab: null };
        if (s.rightTab.kind === "chat") {
          const peerChat = s.openTabs.find(tab => tab.kind === "chat" && !rightDockTabEquals(tab, s.rightTab));
          return {
            ...s,
            rightOpen: true,
            secondaryTab: peerChat ?? { kind: "builtin", tab: "guide" },
          };
        }
        const nextSecondary: RightDockTab = s.rightTab.kind === "builtin" && s.rightTab.tab === "review"
          ? { kind: "builtin", tab: "files" }
          : { kind: "builtin", tab: "review" };
        return {
          ...s,
          rightOpen: true,
          secondaryTab: nextSecondary,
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
        const missing = (tab: RightDockTab) => tab.kind === "plugin" && !availableKeys.has(tab.key);
        if (!s.openTabs.some(missing) && !missing(s.rightTab)) return s;
        const remaining = s.openTabs.filter(tab => !missing(tab));
        const activeMissing = missing(s.rightTab);
        const openTabs = remaining.length ? remaining : [DEFAULT_RIGHT_DOCK_TAB];
        const rightTab = activeMissing ? openTabs[0]! : s.rightTab;
        if (activeMissing && s.rightAutoOpenedByPlugin) {
          return {
            ...s,
            rightOpen: false,
            openTabs,
            rightTab,
            secondaryTab: secondaryBeside(s, rightTab),
            rightAutoOpenedByPlugin: false,
          };
        }
        return {
          ...s,
          openTabs,
          rightTab,
          secondaryTab: secondaryBeside(s, rightTab),
          rightAutoOpenedByPlugin: s.rightAutoOpenedByPlugin && !activeMissing,
        };
      }),
    closeCompactDrawers: () =>
      store.setState(s => s.isCompactViewport && (s.rightOpen || (s.sidebarMode === "drawer" && s.leftOpen))
        ? dismissInspector(s, false) : s),
    syncViewportWidth: (width: number, height = 900) =>
      store.setState(s => {
        const isCompact = width < SIDEBAR_DRAWER_BREAKPOINT;
        const sidebarMode = modeFor(width);
        const sameLayout = isCompact === s.isCompactViewport && sidebarMode === s.sidebarMode;
        if (sameLayout && !s.floatMode) return s;
        const floatRect = s.floatMode ? clampFloatRect(s.floatRect, width, height) : s.floatRect;
        if (sameLayout) return sameRect(floatRect, s.floatRect) ? s : { ...s, floatRect };
        return {
          ...s,
          isCompactViewport: isCompact,
          sidebarMode,
          floatRect,
          floatMode: isCompact ? false : s.floatMode,
          secondaryTab: isCompact ? null : s.secondaryTab,
          leftOpen: sidebarMode === "wide" ? wideLeftPref : sidebarMode === s.sidebarMode && s.leftOpen && !s.rightOpen,
        };
      }),
  };
}

export const MAX_CACHED_PREVIEW_BYTES = 16 * 1024 * 1024;

export interface BoundedPreviewTask<T> {
  promise: Promise<T>;
  abort: () => void;
}

export function createBoundedPreviewTask<T>(
  run: (signal: AbortSignal) => Promise<T>,
  parent: AbortSignal,
  timeoutMs = 15_000,
): BoundedPreviewTask<T> {
  const controller = new AbortController();
  const signal = AbortSignal.any([parent, controller.signal]);
  const timer = setTimeout(() => {
    controller.abort(new DOMException("Preview timed out", "TimeoutError"));
  }, timeoutMs);
  let started: Promise<T>;
  try {
    signal.throwIfAborted();
    started = Promise.resolve(run(signal));
  } catch (error) {
    started = Promise.reject(error);
  }
  const promise = started.finally(() => clearTimeout(timer));
  return { promise, abort: () => controller.abort() };
}

export function createViewerLruPool<K, V extends object>(
  onEvict: (key: K, value: V) => void,
) {
  const entries = new Map<K, V>();
  function remove(key: K) {
    const value = entries.get(key);
    if (!value) return false;
    entries.delete(key);
    onEvict(key, value);
    return true;
  }

  return {
    has: (key: K) => entries.has(key),
    entries: () => entries.entries(),
    get(key: K) {
      const value = entries.get(key);
      if (value) {
        entries.delete(key);
        entries.set(key, value);
      }
      return value;
    },
    set(key: K, value: V) {
      if (entries.get(key) !== value) remove(key);
      else entries.delete(key);
      entries.set(key, value);
      if (entries.size > 2) remove(entries.keys().next().value as K);
    },
    delete: remove,
    clear() {
      for (const key of entries.keys()) remove(key);
    },
  };
}
