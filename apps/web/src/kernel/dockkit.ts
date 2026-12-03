import { createStore } from "./store.ts";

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
  leftWidthPx: number;
  rightWidthPx: number;
  isCompactViewport: boolean;
}

export function createDockStore(initialViewportWidth = 1440) {
  const compact = initialViewportWidth <= 900;
  const store = createStore<DockLayoutState>({
    leftOpen: !compact,
    rightOpen: false,
    rightTab: DEFAULT_RIGHT_DOCK_TAB,
    rightAutoOpenedByPlugin: false,
    leftWidthPx: 260,
    rightWidthPx: 360,
    isCompactViewport: compact,
  });

  return {
    store,
    toggleLeft: () =>
      store.setState(s => ({
        ...s,
        leftOpen: !s.leftOpen,
        rightOpen: s.isCompactViewport && !s.leftOpen ? false : s.rightOpen,
      })),
    toggleRight: (tab?: RightDockTab) =>
      store.setState(s => {
        const nextTab = tab ?? s.rightTab;
        const nextOpen =
          tab && s.rightOpen && !rightDockTabEquals(s.rightTab, tab) ? true : !s.rightOpen;
        return {
          ...s,
          rightTab: nextTab,
          rightOpen: nextOpen,
          rightAutoOpenedByPlugin: false,
          leftOpen: s.isCompactViewport && nextOpen ? false : s.leftOpen,
        };
      }),
    selectRightTab: (tab: RightDockTab) =>
      store.setState(s => ({
        ...s,
        rightTab: tab,
        rightOpen: true,
        rightAutoOpenedByPlugin: false,
        leftOpen: s.isCompactViewport ? false : s.leftOpen,
      })),
    autoOpenPluginTab: (key: string) =>
      store.setState(s => {
        const tab: RightDockTab = { kind: "plugin", key };
        return {
          ...s,
          rightTab: tab,
          rightOpen: true,
          rightAutoOpenedByPlugin: !s.rightOpen ? true : s.rightAutoOpenedByPlugin,
          leftOpen: s.isCompactViewport ? false : s.leftOpen,
        };
      }),
    reconcilePluginTabs: (availableKeys: ReadonlySet<string>) =>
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
          ? { ...s, leftOpen: false, rightOpen: false, rightAutoOpenedByPlugin: false }
          : s,
      ),
    syncViewportWidth: (width: number) =>
      store.setState(s => {
        const isCompact = width <= 900;
        if (isCompact === s.isCompactViewport) return s;
        return {
          ...s,
          isCompactViewport: isCompact,
          leftOpen: !isCompact,
          rightOpen: isCompact ? false : s.rightOpen,
          rightAutoOpenedByPlugin: isCompact ? false : s.rightAutoOpenedByPlugin,
        };
      }),
  };
}
