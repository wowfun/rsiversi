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

export type BuiltinRightDockTab = "guide" | "files" | "review" | "tasks";

export interface BrowserTarget {
  readonly kind: "http" | "https";
  readonly title: string;
  readonly url: string;
}

export interface BrowserDockTab {
  readonly id: string;
  readonly target?: BrowserTarget;
}

export type PendingPlan = {id:string; type:"pending_plan"; text:string};
export interface WorkspaceFileSelection {
  /** Workspace byte key, with a text spelling only when the same bytes are valid UTF-8. */
  path: string;
  textPath: string | null;
  name: string;
  line?: number;
}

export type InspectorDocument = {id:string} & (
  | PendingPlan
  | ({type:"file"} & WorkspaceFileSelection)
  | {type:"plan"; seq:number}
);

export type ChatDockTab = {
  readonly id: string;
  readonly parentId?: string;
  readonly title: string;
  readonly readOnly?: boolean;
};

export type RightDockTab =
  | { kind:"document"; id:string; readonly planSeq?:number }
  | { kind:"terminal"; id:string }
  | { kind: "builtin"; tab: BuiltinRightDockTab }
  | { kind: "browser"; id: string }
  | { kind: "chat"; id: string }
  | { kind: "plugin"; key: string };

export const BUILTIN_RIGHT_DOCK_TABS: readonly BuiltinRightDockTab[] = [
  "guide",
  "files",
  "review",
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
    case "terminal":
    case "document":
    case "browser":
    case "chat": return b.kind === a.kind && a.id === b.id;
    case "plugin": return b.kind === "plugin" && a.key === b.key;
  }
}

export function rightDockTabDatasetValue(tab: RightDockTab): string {
  if (tab.kind === "builtin") return tab.tab;
  return tab.kind === "plugin" ? `plugin:${tab.key}` : `${tab.kind}:${tab.id}`;
}

export interface FloatingTab {
  readonly tab: RightDockTab;
  readonly rect: DockFloatRect;
}

interface Geometry {
  readonly rightTab: RightDockTab;
  readonly openTabs: readonly RightDockTab[];
  readonly secondaryTab: RightDockTab | null;
  readonly splitRatio: number;
  readonly floating: readonly FloatingTab[];
  readonly guidePinned: boolean;
}

interface SessionLayout extends Geometry {
  readonly rightOpen: boolean;
  readonly chatTabs: readonly ChatDockTab[];
  readonly documents: readonly InspectorDocument[];
}

export interface DockLayoutState extends SessionLayout {
  readonly leftOpen: boolean;
  readonly rightAutoOpenedByPlugin: boolean;
  readonly browserTabs: readonly BrowserDockTab[];
  readonly eagerTab?: RightDockTab;
  readonly fullscreen: boolean;
  readonly isCompactViewport: boolean;
  readonly sidebarMode: "wide" | "narrow" | "drawer";
}

export interface OpenTabOptions {
  readonly replaceGuide?: boolean;
  readonly mode?: "foreground" | "background-lazy" | "background-eager";
  readonly split?: boolean;
}

const initialLayout: SessionLayout = {
  rightOpen:false, rightTab:DEFAULT_RIGHT_DOCK_TAB, openTabs:[DEFAULT_RIGHT_DOCK_TAB],
  secondaryTab:null, splitRatio:0.5, guidePinned:false, floating:[], documents:[], chatTabs:[],
};

export function isGuideTab(tab: RightDockTab): boolean {
  return tab.kind === "builtin" && tab.tab === "guide";
}

function isFloating(layout: Geometry, tab: RightDockTab) {
  return layout.floating.length > 0 && layout.floating.some(item => rightDockTabEquals(item.tab,tab));
}

export function isTabClosable(state: Geometry, tab: RightDockTab): boolean {
  return !isGuideTab(tab) || state.openTabs.length - state.floating.length > 1 || isFloating(state,tab);
}

export function selectedDocument({rightTab, documents}: DockLayoutState) {
  if (rightTab.kind === "document") return documents.find(doc => doc.id === rightTab.id);
}

function indexOf(tabs: readonly RightDockTab[], tab: RightDockTab) {
  return tabs.findIndex(item => rightDockTabEquals(item, tab));
}

function geometry({rightTab, openTabs, secondaryTab, splitRatio, floating, guidePinned}: Geometry): Geometry {
  return {rightTab, openTabs, secondaryTab, splitRatio, floating, guidePinned};
}

function inPrimaryStrip(layout: Geometry, tab: RightDockTab) {
  return tab !== layout.secondaryTab && !isFloating(layout,tab);
}

export function primaryTabs(layout: Geometry) {
  return layout.secondaryTab || layout.floating.length
    ? layout.openTabs.filter(tab => inPrimaryStrip(layout,tab)) : layout.openTabs;
}

function place(s: DockLayoutState, tab: RightDockTab, options: OpenTabOptions = {}, autoOpened = false): DockLayoutState {
  const foreground = !options.mode || options.mode === "foreground";
  let openTabs = s.openTabs;
  const existing = indexOf(openTabs, tab);
  if (existing >= 0) tab = openTabs[existing]!;
  const replace = foreground && !s.guidePinned && !isGuideTab(tab) && !options.split &&
    (options.replaceGuide || isGuideTab(s.rightTab));
  const guide = replace ? openTabs.findIndex(isGuideTab) : -1;
  const retired = guide >= 0 ? openTabs[guide] : undefined;
  if (guide >= 0) openTabs = existing >= 0 ? openTabs.toSpliced(guide,1) : openTabs.with(guide,tab);
  else if (existing < 0) openTabs = [...openTabs, tab];
  if (!foreground) {
    const eagerTab = options.mode === "background-eager" ? tab : undefined;
    return openTabs === s.openTabs && eagerTab === s.eagerTab ? s : {...s, openTabs, eagerTab};
  }

  const floating = s.floating.length ? without(s.floating,item => item.tab === tab || item.tab === retired) : s.floating;
  let rightTab = tab;
  let secondaryTab = s.secondaryTab === tab || s.secondaryTab === retired ? null : s.secondaryTab;
  if (options.replaceGuide && s.secondaryTab && isGuideTab(s.secondaryTab) && tab !== s.rightTab) {
    rightTab = s.rightTab;
    secondaryTab = tab;
  } else if (options.split && !s.isCompactViewport && s.rightOpen) {
    const primary = tab === s.rightTab ? s.openTabs.find(other => other !== tab && !isFloating(s,other)) : s.rightTab;
    if (primary) {
      rightTab = primary;
      secondaryTab = tab;
    }
  }
  const leftOpen = s.leftOpen && (s.sidebarMode === "wide" || s.rightOpen);
  if (s.rightOpen && s.leftOpen === leftOpen && s.rightAutoOpenedByPlugin === autoOpened &&
      s.rightTab === rightTab && s.secondaryTab === secondaryTab && s.openTabs === openTabs) return s;
  return {...s, leftOpen, rightOpen:true, rightTab, secondaryTab, floating, openTabs, eagerTab:undefined,
    rightAutoOpenedByPlugin:autoOpened};
}

// Unchanged tab lists retain their subscribers' current views.
function without<T>(items: readonly T[], remove: (item:T, index:number) => boolean): readonly T[] {
  const first = items.findIndex(remove);
  if (first < 0) return items;
  const kept = items.slice(0,first);
  for (let i = first + 1; i < items.length; i++) {
    const item = items[i]!;
    if (!remove(item,i)) kept.push(item);
  }
  return kept;
}

function withoutIds<T extends {id:string}>(items: readonly T[], ids?: Set<string>) {
  return ids ? without(items, item => ids.has(item.id)) : items;
}

function settlePrimary(openTabs:readonly RightDockTab[], floating:readonly FloatingTab[], rightTab:RightDockTab | null | undefined) {
  if (rightTab) return {openTabs, floating, rightTab};
  const guide = floating.findIndex(item => isGuideTab(item.tab));
  return guide < 0
    ? {openTabs:[...openTabs,DEFAULT_RIGHT_DOCK_TAB],floating,rightTab:DEFAULT_RIGHT_DOCK_TAB}
    : {openTabs,floating:floating.toSpliced(guide,1),rightTab:floating[guide]!.tab};
}

function removeTabs(s: DockLayoutState, remove: (tab: RightDockTab, index:number) => boolean): DockLayoutState {
  const removed: Partial<Record<"document" | "chat" | "browser", Set<string>>> = {};
  const floats = s.floating.length ? new Set(s.floating.map(item => item.tab)) : undefined;
  const remaining = without(s.openTabs, (tab, index) => {
    if (!remove(tab,index)) return false;
    floats?.delete(tab);
    if (tab.kind === "document" || tab.kind === "browser" || tab.kind === "chat") {
      (removed[tab.kind] ??= new Set()).add(tab.id);
    }
    return true;
  });
  if (remaining === s.openTabs) return s;
  const floating = floats && floats.size !== s.floating.length ? s.floating.filter(item => floats.has(item.tab)) : s.floating;
  const documents = withoutIds(s.documents,removed.document);
  const browserTabs = withoutIds(s.browserTabs,removed.browser);
  const chatTabs = withoutIds(s.chatTabs,removed.chat);
  const secondary = s.secondaryTab && remaining.includes(s.secondaryTab) ? s.secondaryTab : null;
  const candidates = secondary || floats ? remaining.filter(tab => tab !== secondary && !floats?.has(tab)) : remaining;
  const rightTab = candidates.includes(s.rightTab) ? s.rightTab :
    candidates[Math.min(s.openTabs.indexOf(s.rightTab), candidates.length - 1)] ?? secondary;
  const close = (!rightTab && s.rightTab.kind !== "plugin") || (s.rightAutoOpenedByPlugin && s.rightTab !== rightTab);
  return {...s, ...settlePrimary(remaining,floating,rightTab), documents, browserTabs, chatTabs, eagerTab:undefined,
    rightAutoOpenedByPlugin:!close && s.rightAutoOpenedByPlugin,
    rightOpen:!close && s.rightOpen, fullscreen:!close && s.fullscreen,
    guidePinned:s.guidePinned && remaining.some(isGuideTab),
    secondaryTab:secondary === rightTab ? null : secondary};
}

function dismissInspector(state: DockLayoutState, leftOpen: boolean): DockLayoutState {
  return {...state, leftOpen, rightOpen:false, fullscreen:false, rightAutoOpenedByPlugin:false};
}

const CHECKPOINT = "rsi.sidebar-right.v2";
const MAX_LAYOUTS = 32;
const MAX_LAYOUT_BYTES = 4096;
type Saved = [id:string, open:boolean, pinned:boolean, keys:string[], primary:number, secondary:number,
  ratio:number, floats:[number,number,number,number,number][]];

function documentTab(doc:InspectorDocument):RightDockTab {
  return doc.type === "plan" ? {kind:"document",id:doc.id,planSeq:doc.seq} : {kind:"document",id:doc.id};
}

function savedTab(tab:RightDockTab | null) {
  return tab?.kind === "builtin" || (tab?.kind === "document" && tab.planSeq !== undefined) ? tab : null;
}

// Tabs and floating rectangles keep their identity until replaced. Compare only
// the entries that can appear in another window after a reload.
function sameSavedOrder<T extends RightDockTab | FloatingTab>(a:readonly T[], b:readonly T[]) {
  if (a === b) return true;
  const included = (item:T) => savedTab("rect" in item ? item.tab : item);
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    while (i < a.length && !included(a[i]!)) i++;
    while (j < b.length && !included(b[j]!)) j++;
    if (a[i++] !== b[j++]) return false;
  }
  return true;
}

function sameSavedLayout(a:SessionLayout, b:SessionLayout) {
  const primary = savedTab(b.rightTab);
  const secondary = savedTab(b.secondaryTab);
  return a.guidePinned === b.guidePinned && a.splitRatio === b.splitRatio &&
    savedTab(a.rightTab) === primary && savedTab(a.secondaryTab) === secondary &&
    (!(primary || secondary) || a.rightOpen === b.rightOpen) &&
    sameSavedOrder(a.openTabs,b.openTabs) && sameSavedOrder(a.floating,b.floating);
}

function checkpoint(id:string, s:SessionLayout):Saved | undefined {
  const keys:string[] = [];
  let primary = -1;
  let secondary = -1;
  const positions = s.floating.length ? new Map<RightDockTab,number>() : undefined;
  for (const item of s.openTabs) {
    const tab = savedTab(item);
    if (!tab) continue;
    keys.push(tab.kind === "builtin" ? tab.tab : "plan-" + tab.planSeq);
    const index = keys.length - 1;
    if (tab === s.rightTab) primary = index;
    else if (tab === s.secondaryTab) secondary = index;
    else positions?.set(tab,index);
  }
  const floats:Saved[7] = [];
  for (const {tab,rect} of s.floating) {
    const index = positions?.get(tab);
    if (index !== undefined) floats.push([index,rect.x,rect.y,rect.width,rect.height]);
  }
  const open = s.rightOpen && (primary >= 0 || secondary >= 0);
  if (!keys.length || (keys.length === 1 && keys[0] === "guide" && !s.guidePinned && !floats.length)) return;
  return [id,open,s.guidePinned,keys,primary,secondary,s.splitRatio,floats];
}

function restore(line: string, width: number, height: number): SessionLayout | undefined {
  let saved: Saved;
  try { saved = JSON.parse(line); } catch { return; }
  if (!Array.isArray(saved) || saved.length !== 8) return;
  const [,rightOpen,guidePinned,keys,primary,secondary,splitRatio,rectangles] = saved;
  if (!Array.isArray(keys) || !keys.length || !Array.isArray(rectangles) ||
      typeof rightOpen !== "boolean" || typeof guidePinned !== "boolean" || !Number.isFinite(splitRatio)) return;
  const slot = (index:number) => Number.isInteger(index) && index >= -1 && index < keys.length;
  if (!slot(primary) || !slot(secondary) || (primary >= 0 && primary === secondary)) return;
  if (rightOpen && primary < 0 && secondary < 0) return;
  const docked = new Set(keys);
  if (docked.size !== keys.length) return;
  const documents: InspectorDocument[] = [];
  const openTabs: RightDockTab[] = [];
  for (const key of keys) {
    const tab = BUILTIN_RIGHT_DOCK_TABS.find(item => item === key);
    if (tab) { openTabs.push({kind:"builtin",tab}); continue; }
    if (typeof key !== "string") return;
    const match = /^plan-([1-9]\d*)$/.exec(key);
    if (!match || !Number.isSafeInteger(Number(match[1]))) return;
    const plan: InspectorDocument = {id:key,type:"plan",seq:Number(match[1])};
    documents.push(plan);
    openTabs.push(documentTab(plan));
  }
  const floating: FloatingTab[] = [];
  for (const rect of rectangles) {
    if (!Array.isArray(rect) || rect.length !== 5 || !rect.every(Number.isSafeInteger)) return;
    const [index,x,y,w,h] = rect;
    const tab = openTabs[index];
    if (!tab || w <= 0 || h <= 0 || index === primary || index === secondary) return;
    if (!docked.delete(keys[index]!)) return;
    floating.push({tab,rect:clampFloatRect({x,y,width:w,height:h},width,height)});
  }
  const rightTab = openTabs[primary] ?? openTabs[secondary] ?? openTabs.find((_, i) => docked.has(keys[i]!));
  const secondaryTab = primary < 0 ? null : openTabs[secondary] ?? null;
  return {...settlePrimary(openTabs,floating,rightTab),rightOpen,guidePinned:guidePinned && keys.includes("guide"),secondaryTab,
    splitRatio:clampSplitRatio(splitRatio),documents,chatTabs:[]};
}

function readLayouts() {
  const entries = new Map<string,string>();
  try {
    const raw = localStorage.getItem(CHECKPOINT);
    if (!raw || raw.length > (MAX_LAYOUT_BYTES + 1) * MAX_LAYOUTS - 1) return entries;
    const lines = raw.split("\n", MAX_LAYOUTS + 1);
    if (lines.length > MAX_LAYOUTS) return entries;
    const seen = new Set<string>();
    for (const line of lines) {
      // Session IDs need no JSON escapes. Leave the rest for the selected Session.
      const id = /^\["([\w.:-]+)",/.exec(line)?.[1];
      if (!id) continue;
      if (seen.has(id)) {
        entries.delete(id);
        continue;
      }
      seen.add(id);
      if (line.length <= MAX_LAYOUT_BYTES && !/[^ -~]/.test(line)) entries.set(id,line);
    }
  } catch { /* Storage is optional. */ }
  return entries;
}

export function createDockStore(initialViewportWidth = 1440, windowMenu = false) {
  const drawerWidth = windowMenu ? SIDEBAR_DEFAULT + SIDEBAR_CENTER_MIN : SIDEBAR_DRAWER_BREAKPOINT;
  const modeFor = (width: number) =>
    width < drawerWidth ? "drawer" : width < SIDEBAR_AUTO_COLLAPSE ? "narrow" : "wide";
  const initialMode = modeFor(initialViewportWidth);
  let width = initialViewportWidth;
  let height = 900;
  let wideLeftPref = true;
  let nextBrowserSeq = 1;
  let sessionId:string|null = null;
  let saved:ReturnType<typeof readLayouts> | undefined;
  const sessions = new Map<string,SessionLayout>();
  const browserId = () => 'browser-' + nextBrowserSeq++;
  const store = createStore<DockLayoutState>({
    ...initialLayout, leftOpen:initialMode === "wide", rightAutoOpenedByPlugin:false, browserTabs:[],
    fullscreen:false, isCompactViewport:width < SIDEBAR_DRAWER_BREAKPOINT, sidebarMode:initialMode,
  });

  function save(previous:DockLayoutState, s:DockLayoutState) {
    if (!sessionId || s.rightAutoOpenedByPlugin || sameSavedLayout(previous,s)) return;
    const entry = checkpoint(sessionId,s);
    // Opening an unpinned Start alone still leaves the layout at its default.
    if (!entry && !checkpoint(sessionId,previous)) return;
    saved ??= readLayouts();
    const data = entry && JSON.stringify(entry);
    if (saved.get(sessionId) === data) return;
    const removed = saved.delete(sessionId);
    if (data && data.length <= MAX_LAYOUT_BYTES && !/[^ -~]/.test(data)) {
      saved.set(sessionId,data);
      if (saved.size > MAX_LAYOUTS) saved.delete(saved.keys().next().value!);
    } else if (!removed) return;
    try {
      if (saved.size) localStorage.setItem(CHECKPOINT,[...saved.values()].join("\n"));
      else localStorage.removeItem(CHECKPOINT);
    } catch { /* Workbench remains usable without storage. */ }
  }

  // Only positions and live tab references can cross an undo boundary.
  const past:Geometry[] = [];
  const future:Geometry[] = [];
  let drag:DockLayoutState | undefined;
  function resetHistory() {
    past.length = future.length = 0;
    drag = undefined;
  }

  function record(state:DockLayoutState, next:DockLayoutState) {
    if (state === next) return;
    future.length = 0;
    past.push(geometry(state));
    if (past.length > 80) past.shift();
    save(state,next);
  }

  function change(update:(state:DockLayoutState) => DockLayoutState, layout = false) {
    const state = store.getSnapshot();
    const next = update(state);
    if (next === state) return;
    if (layout) {
      if (!drag) record(state,next);
    } else {
      const tabsChanged = state.openTabs !== next.openTabs;
      // Non-geometry changes can append tabs, replace Start, or remove tabs.
      if (tabsChanged && (drag || past.length || future.length) &&
          state.openTabs.some((tab,i) => next.openTabs[i] !== tab)) resetHistory();
      save(state,next);
    }
    store.setState(next);
  }

  function step(from:Geometry[], to:Geometry[]) {
    const prior = from.pop();
    if (!prior) return false;
    const state = store.getSnapshot();
    to.push(geometry(state));
    const openTabs = [...prior.openTabs, ...state.openTabs.filter(tab => !prior.openTabs.includes(tab) && !isGuideTab(tab))];
    const next = {...state,...prior,openTabs,rightOpen:state.rightOpen || state.floating.length > prior.floating.length};
    save(state,next);
    store.setState(next);
    return true;
  }

  function floatTab(tab:RightDockTab, rect?:DockFloatRect) {
    change(s => {
      const target = s.openTabs[indexOf(s.openTabs,tab)];
      if (!target || s.isCompactViewport || isFloating(s,target)) return s;
      const rightTab = target !== s.rightTab ? s.rightTab
        : s.openTabs.find(other => other !== target && inPrimaryStrip(s,other)) ?? s.secondaryTab;
      if (!rightTab && isGuideTab(target)) return s;
      const offset = s.floating.length * 24;
      const initial = rect ?? {x:width - 620 - offset,y:56 + offset,width:580,height:640};
      const floating = [...s.floating,{tab:target,rect:clampFloatRect(initial,width,height)}];
      return {...s, ...settlePrimary(s.openTabs,floating,rightTab), fullscreen:false, rightOpen:s.rightOpen && !!rightTab,
        secondaryTab:target === s.secondaryTab || rightTab === s.secondaryTab ? null : s.secondaryTab};
    },true);
  }

  return {
    store, floatTab,
    undo:() => step(past,future),
    redo:() => step(future,past),
    beginGesture() { drag = store.getSnapshot(); },
    endGesture() {
      if (drag) record(drag,store.getSnapshot());
      drag = undefined;
    },
    toggleLeft: () =>
      store.setState(s => {
        const leftOpen = !s.leftOpen;
        if (s.isCompactViewport) return dismissInspector(s, leftOpen);
        if (s.sidebarMode === "wide") wideLeftPref = leftOpen;
        return { ...s, leftOpen };
      }),
    toggleRight: (tab?:RightDockTab) => change(s => s.rightOpen && (!tab || rightDockTabEquals(s.rightTab,tab))
      ? dismissInspector(s,s.leftOpen) : place(s,tab ?? s.rightTab)),
    selectRightTab:(tab:RightDockTab,options?:OpenTabOptions) => change(s => place(s,tab,options)),
    pinGuide:() => change(s => s.openTabs.some(isGuideTab) ? {...s, guidePinned:!s.guidePinned} : s, true),
    closeTab:(tab:RightDockTab) => change(s => isTabClosable(s,tab)
      ? removeTabs(s, item => rightDockTabEquals(item,tab)) : s),
    // A terminal leaves the layout only after its Host acknowledges close.
    syncTerminalTabs:(keys: readonly string[], reveal?:string) => change(s => {
      let next = removeTabs(s,tab => tab.kind === "terminal" && !keys.includes(tab.id));
      for (const id of keys) {
        if (id !== reveal) next = place(next,{kind:"terminal",id},{mode:"background-lazy"});
      }
      return reveal ? place(next,{kind:"terminal",id:reveal},{replaceGuide:true}) : next;
    }),
    closePeerTabs(tab:RightDockTab, scope:"others"|"right") {
      const terminals: string[] = [];
      change(s => {
        const index = indexOf(s.openTabs,tab);
        if (index < 0 || !inPrimaryStrip(s,s.openTabs[index]!)) return s;
        return removeTabs(s,(item,i) => {
          if ((scope === "right" ? i <= index : i === index) || !inPrimaryStrip(s,item)) return false;
          if (item.kind !== "terminal") return true;
          terminals.push(item.id);
          return false;
        });
      });
      return terminals;
    },
    moveTab(tab:RightDockTab, destination:RightDockTab) {
      change(s => {
        const from = indexOf(s.openTabs,tab);
        const to = indexOf(s.openTabs,destination);
        if (from < 0 || to < 0 || from === to) return s;
        const openTabs = s.openTabs.slice();
        openTabs.splice(to,0,...openTabs.splice(from,1));
        return {...s,openTabs};
      },true);
    },
    onStorage({key}:StorageEvent) {
      if (key === CHECKPOINT || key === null) saved = undefined;
    },
    selectSession(next:string|null) {
      if (sessionId === next) return;
      const s = store.getSnapshot();
      resetHistory();
      if (sessionId) {
        const current = removeTabs(s,tab => tab.kind === "plugin" || tab.kind === "browser");
        sessions.set(sessionId,{...geometry(current),chatTabs:current.chatTabs,documents:current.documents,
          rightOpen:current.rightOpen && !s.rightAutoOpenedByPlugin});
        if (sessions.size > MAX_LAYOUTS) sessions.delete(sessions.keys().next().value!);
      }
      sessionId = next;
      let prior:SessionLayout | undefined;
      if (next) {
        saved ??= readLayouts();
        prior = sessions.get(next);
        sessions.delete(next);
        const checkpoint = saved.get(next);
        if (checkpoint) {
          saved.delete(next);
          saved.set(next,checkpoint);
          prior ??= restore(checkpoint,width,height);
        }
      }
      const closed = !prior?.rightOpen || s.isCompactViewport;
      const layout = prior ?? initialLayout;
      const browsers = s.browserTabs.map(item => ({kind:"browser" as const,id:item.id}));
      const openTabs = !browsers.length ? layout.openTabs : prior ? [...layout.openTabs,...browsers] : browsers;
      store.setState({...s,...layout,openTabs,rightOpen:!closed,rightTab:prior?.rightTab ?? openTabs[0]!,
        secondaryTab:s.isCompactViewport ? null : layout.secondaryTab,
        floating:s.isCompactViewport ? [] : layout.floating,
        eagerTab:undefined, rightAutoOpenedByPlugin:false,fullscreen:false});
    },
    openDocument(document:InspectorDocument,options?:OpenTabOptions) {
      change(s => {
        const next = place(s,documentTab(document),options);
        const index = s.documents.findIndex(item => item.id === document.id);
        const previous = s.documents[index];
        if (!previous) return {...next, documents:[...s.documents,document]};
        return previous.type === "file" && document.type === "file" && previous.line !== document.line
          ? {...next,documents:s.documents.with(index,document)} : next;
      });
    },
    returnToFiles:(id:string, split:boolean) => change(s => removeTabs(
      place(s,{kind:"builtin",tab:"files"},{split}), tab => tab.kind === "document" && tab.id === id,
    )),
    resetBrowserTabs:(targets:readonly BrowserTarget[]) => {
      store.setState(s => {
        const state = removeTabs(s,tab => tab.kind === "browser");
        if (!targets.length) return state;
        const browserTabs = targets.map(target => ({id:browserId(),target}));
        const added = browserTabs.map(item => ({kind:"browser" as const,id:item.id}));
        const replace = !state.rightOpen && !state.guidePinned && state.openTabs.length === 1 && isGuideTab(state.rightTab);
        return {...state,browserTabs,openTabs:replace ? added : [...state.openTabs,...added],
          rightTab:replace ? added[0]! : state.rightTab};
      });
      past.length = future.length = 0;
    },
    openBrowserTab:(options?:OpenTabOptions) => {
      const id = browserId();
      change(s => ({...place(s,{kind:"browser",id},options),browserTabs:[...s.browserTabs,{id}]}));
      return id;
    },
    navigateBrowserTab:(id:string,target:BrowserTarget) => {
      const state = store.getSnapshot();
      const index = state.browserTabs.findIndex(tab => tab.id === id);
      if (index < 0 || state.browserTabs[index]!.target?.url === target.url) return;
      store.setState({...state,browserTabs:state.browserTabs.with(index,{id,target})});
    },
    openChatTab:(chat:ChatDockTab,options?:OpenTabOptions) => {
      change(s => {
        const tab = {kind:"chat" as const, id:chat.id};
        const split = options?.split ?? (!!s.secondaryTab && !rightDockTabEquals(s.rightTab, tab));
        const next = place(s, tab, {...options,split});
        const idx = s.chatTabs.findIndex(item => item.id === chat.id);
        const prior = s.chatTabs[idx];
        if (prior && prior.title === chat.title && prior.parentId === chat.parentId && prior.readOnly === chat.readOnly) return next;
        return {...next,chatTabs:prior ? s.chatTabs.with(idx,chat) : [...s.chatTabs,chat]};
      });
    },
    switchChatTab(id:string, chat:ChatDockTab) {
      const s = store.getSnapshot();
      const index = s.openTabs.findIndex(tab => tab.kind === "chat" && tab.id === id);
      const source = s.openTabs[index];
      if (!source) return;
      const existing = s.openTabs.find(tab => tab.kind === "chat" && tab.id === chat.id);
      if (existing) {
        const selected = existing === s.rightTab || existing === s.secondaryTab;
        if ((selected && s.rightOpen) || isFloating(s,existing)) return;
        if (source === s.rightTab) store.setState({...s,rightTab:existing});
        else if (source === s.secondaryTab) store.setState({...s,secondaryTab:existing});
        else change(s => ({...s,rightOpen:true,rightTab:selected ? s.rightTab : existing}));
        return;
      }

      // A chat has no durable key. Its replacement changes no checkpoint positions.
      const tab = {kind:"chat" as const,id:chat.id};
      const slot = s.chatTabs.findIndex(item => item.id === id);
      const float = s.floating.findIndex(item => item.tab === source);
      resetHistory();
      store.setState({...s,openTabs:s.openTabs.with(index,tab),chatTabs:s.chatTabs.with(slot,chat),
        rightTab:s.rightTab === source ? tab : s.rightTab, secondaryTab:s.secondaryTab === source ? tab : s.secondaryTab,
        floating:float < 0 ? s.floating : s.floating.with(float,{tab,rect:s.floating[float]!.rect}),
        eagerTab:undefined});
    },
    closeChatTabs:(id?:string) => change(s => removeTabs(s,tab =>
      tab.kind === "chat" && (id === undefined || tab.id === id))),
    openInSplit:(tab:RightDockTab) => change(s => place(s,tab,{split:true}),true),
    toggleSplit:() => change(s => {
      if (s.secondaryTab) return {...s, secondaryTab:null};
      if (s.isCompactViewport) return s;
      const peer = s.rightTab.kind === "chat"
        ? s.openTabs.find(tab => tab.kind === "chat" && tab !== s.rightTab && !isFloating(s,tab)) : undefined;
      const tab = s.rightTab.kind === "builtin" && s.rightTab.tab === "review" ? "files" :
        s.rightTab.kind === "chat" ? "guide" : "review";
      return place(s,peer ?? {kind:"builtin",tab},{split:true});
    },true),
    setSplitRatio:(ratio:number) => change(s => {
      const splitRatio = clampSplitRatio(ratio);
      return splitRatio === s.splitRatio ? s : {...s,splitRatio};
    },true),
    dockTab:(tab:RightDockTab) => change(s => place(s,tab),true),
    setFloatRect:(tab:RightDockTab,rect:DockFloatRect) => change(s => {
      const index = s.floating.findIndex(item => rightDockTabEquals(item.tab,tab));
      if (index < 0) return s;
      const next = clampFloatRect(rect,width,height);
      if (sameRect(next,s.floating[index]!.rect)) return s;
      return {...s,floating:s.floating.with(index,{tab:s.floating[index]!.tab,rect:next})};
    },true),
    toggleFullscreen:() => store.setState(s => ({...s,rightOpen:true,fullscreen:!s.fullscreen})),
    autoOpenPluginTab:(key:string) => change(s => place(s,{kind:"plugin",key},{},!s.rightOpen || s.rightAutoOpenedByPlugin)),
    reconcilePluginTabs:(keys:Pick<ReadonlySet<string>,"has">) =>
      change(s => removeTabs(s,tab => tab.kind === "plugin" && !keys.has(tab.key))),
    closeCompactDrawers:() => store.setState(s => s.isCompactViewport && (s.rightOpen || (s.sidebarMode === "drawer" && s.leftOpen))
      ? dismissInspector(s,false) : s),
    syncViewportWidth:(w:number,h = 900,focusedPanel?:() => RightDockTab | undefined) => {
      width = w;
      height = h;
      store.setState(s => {
        const compact = width < SIDEBAR_DRAWER_BREAKPOINT;
        const sidebarMode = modeFor(width);
        const sameLayout = compact === s.isCompactViewport && sidebarMode === s.sidebarMode;
        let floating = s.floating;
        let rightTab = s.rightTab;
        if (compact && !s.isCompactViewport) {
          if (s.secondaryTab || floating.length) rightTab = focusedPanel?.() ?? rightTab;
          past.length = future.length = 0;
          floating = [];
        } else if (s.floating.length) {
          const updated = s.floating.map(({tab,rect}) => ({tab,rect:clampFloatRect(rect,width,height)}));
          if (updated.some((item,i) => !sameRect(item.rect,s.floating[i]!.rect))) floating = updated;
        }
        if (sameLayout) return s.floating === floating ? s : {...s,floating};
        const rightOpen = s.rightOpen || rightTab !== s.rightTab;
        return {...s,isCompactViewport:compact,sidebarMode,floating,rightTab,rightOpen,
          rightAutoOpenedByPlugin:s.rightAutoOpenedByPlugin && rightTab === s.rightTab,
          secondaryTab:compact ? null : s.secondaryTab,
          leftOpen:sidebarMode === "wide" ? wideLeftPref : sidebarMode === s.sidebarMode && s.leftOpen && !rightOpen};
      });
    },
  };
}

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
  let cancelled: () => void;
  const promise = new Promise<T>((resolve, reject) => {
    cancelled = () => reject(signal.reason);
    signal.throwIfAborted();
    signal.addEventListener("abort", cancelled);
    run(signal).then(resolve, reject);
  }).finally(() => {
    clearTimeout(timer);
    signal.removeEventListener("abort", cancelled);
  });
  return {promise, abort:controller.abort.bind(controller)};
}
