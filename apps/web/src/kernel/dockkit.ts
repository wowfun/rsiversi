import { createStore } from "./store.ts";

export type RightDockTab = "files" | "review" | "terminal" | "tasks";

export interface DockLayoutState {
  leftOpen: boolean;
  rightOpen: boolean;
  rightTab: RightDockTab;
  leftWidthPx: number;
  rightWidthPx: number;
  isCompactViewport: boolean;
}

export function createDockStore(initialViewportWidth = 1440) {
  const compact = initialViewportWidth <= 900;
  const store = createStore<DockLayoutState>({
    leftOpen: !compact,
    rightOpen: false,
    rightTab: "files",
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
        const nextOpen = tab && s.rightOpen && s.rightTab !== tab ? true : !s.rightOpen;
        return {
          ...s,
          rightTab: nextTab,
          rightOpen: nextOpen,
          leftOpen: s.isCompactViewport && nextOpen ? false : s.leftOpen,
        };
      }),
    selectRightTab: (tab: RightDockTab) =>
      store.setState(s => ({
        ...s,
        rightTab: tab,
        rightOpen: true,
        leftOpen: s.isCompactViewport ? false : s.leftOpen,
      })),
    closeCompactDrawers: () =>
      store.setState(s =>
        s.isCompactViewport ? { ...s, leftOpen: false, rightOpen: false } : s,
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
        };
      }),
  };
}
