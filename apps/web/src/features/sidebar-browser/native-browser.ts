import type { DesktopBridgeClient } from "../../kernel/desktop-bridge.ts";
import type { ShortcutRegistry } from "../../kernel/shortcuts.ts";

interface GuestState {
  tab: number;
  url?: string;
  back: boolean;
  forward: boolean;
  busy: boolean;
  failed: boolean;
}

let nextTab = 1;

/** Native controllers are children of the window, outside the DOM's clipping and top layer. */
export function nativeBrowser(
  bridge: DesktopBridgeClient, workspace: string | null, viewport: HTMLElement,
  shortcuts: ShortcutRegistry | undefined, changed: (state: GuestState) => void, failed: () => void,
) {
  const tab = nextTab++;
  const doc = viewport.ownerDocument;
  const win = doc.defaultView!;
  let open = false;
  let stopped = false;
  let frame = 0;
  let unwatch: (() => void) | undefined;
  let pending = Promise.resolve();

  function send(action: Record<string, unknown>) {
    pending = pending.then(async () => {
      if (!stopped || action.kind === "close") await bridge.invoke({kind:"browser", tab, action});
    }).catch(() => { if (!stopped) failed(); });
  }
  function bounds() {
    if (!viewport.isConnected || doc.querySelector("dialog[open], :popover-open")) return null;
    const rect = viewport.getBoundingClientRect();
    const dpr = win.devicePixelRatio;
    const x = Math.ceil(Math.max(0, rect.left) * dpr);
    const y = Math.ceil(Math.max(0, rect.top) * dpr);
    const width = Math.floor(Math.min(win.innerWidth, rect.right) * dpr) - x;
    const height = Math.floor(Math.min(win.innerHeight, rect.bottom) * dpr) - y;
    return width > 0 && height > 0 ? {x, y, width, height} : null;
  }
  let last: ReturnType<typeof bounds> = null;
  function layout() {
    if (!open || frame) return;
    frame = win.requestAnimationFrame(() => {
      frame = 0;
      const next = bounds();
      if (last?.x === next?.x && last?.y === next?.y && last?.width === next?.width && last?.height === next?.height) return;
      last = next;
      send({kind:"layout", bounds:next});
    });
  }
  const size = new ResizeObserver(layout);
  const position = new IntersectionObserver(layout);
  const dialog = new MutationObserver(layout);
  const accelerator = (event: Event) => {
    const detail = (event as CustomEvent<{tab:number, binding:string}>).detail;
    if (detail.tab === tab && last && viewport.isConnected && !doc.querySelector("dialog[open], :popover-open")) {
      shortcuts?.guestShortcut(detail.binding);
    }
  };
  const update = (event: Event) => {
    const state = (event as CustomEvent<GuestState>).detail;
    if (state.tab === tab) changed(state);
  };

  return {
    open(url:string) {
      if (!open) {
        open = true;
        viewport.dataset.sidebarBrowserFrame = "native";
        size.observe(viewport);
        position.observe(viewport);
        dialog.observe(doc.body, {attributes:true, attributeFilter:["open"], subtree:true});
        doc.addEventListener("toggle", layout, true);
        win.addEventListener("resize", layout);
        win.addEventListener("rsi-browser", update);
        win.addEventListener("rsi-browser-shortcut", accelerator);
        unwatch = shortcuts?.watchGuestBindings(bindings => send({kind:"shortcuts", bindings}));
      }
      last = bounds();
      send({kind:"open", workspace, url, bounds:last, shortcuts:shortcuts?.guestBindings() ?? []});
    },
    history(kind:"back" | "forward" | "reload") { send({kind}); },
    external(url:string) { send({kind:"external", url}); },
    dispose() {
      stopped = true;
      if (!open) return;
      size.disconnect();
      position.disconnect();
      dialog.disconnect();
      doc.removeEventListener("toggle", layout, true);
      win.removeEventListener("resize", layout);
      win.removeEventListener("rsi-browser", update);
      win.removeEventListener("rsi-browser-shortcut", accelerator);
      unwatch?.();
      if (frame) win.cancelAnimationFrame(frame);
      send({kind:"close"});
    },
  };
}
