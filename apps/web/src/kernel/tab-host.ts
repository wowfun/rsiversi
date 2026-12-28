import type { DockLayoutState, RightDockTab } from "./dockkit.ts";

interface TabHost {
  readonly element: HTMLElement;
  readonly transient: boolean;
  setVisible?(shown: boolean): void;
  dispose(): void;
}

/** Each host stays under the same parent, including when its grid area changes. */
export function createTabHostPool<T extends TabHost>(mount: (tab: RightDockTab) => T) {
  const hosts = new Map<RightDockTab,T>();
  const hidden = new Set<RightDockTab>();

  function release(tab: RightDockTab) {
    const host = hosts.get(tab);
    if (!host) return;
    hosts.delete(tab);
    hidden.delete(tab);
    host.dispose();
    host.element.remove();
  }

  function sync(layout: DockLayoutState) {
    const visible = new Set<RightDockTab>();
    if (layout.rightOpen) {
      visible.add(layout.rightTab);
      if (layout.secondaryTab) visible.add(layout.secondaryTab);
    }
    for (const item of layout.floating) visible.add(item.tab);
    for (const [tab,host] of hosts) {
      if (visible.has(tab)) continue;
      if (host.transient || !layout.openTabs.includes(tab)) {
        release(tab);
      } else if (!hidden.has(tab)) {
        host.setVisible?.(false);
        host.element.hidden = true;
        hidden.add(tab);
      }
    }
    const eager = layout.eagerTab;
    if (eager && !visible.has(eager) && !hosts.has(eager)) {
      const host = mount(eager);
      hosts.set(eager,host);
      host.element.hidden = true;
      host.setVisible?.(false);
      hidden.add(eager);
    }
    for (const tab of visible) {
      let host = hosts.get(tab);
      if (!host) {
        host = mount(tab);
        hosts.set(tab,host);
      } else if (hidden.delete(tab)) {
        host.element.hidden = false;
      } else continue;
      host.setVisible?.(true);
    }
    while (hidden.size > 6) release(hidden.values().next().value!);
  }

  return {
    get:(tab:RightDockTab) => hosts.get(tab),
    entries:() => hosts.entries(),
    sync, release,
    clear() { for (const tab of hosts.keys()) release(tab); },
  };
}
