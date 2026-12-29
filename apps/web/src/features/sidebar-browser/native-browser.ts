import type { DesktopBridgeClient } from "../../kernel/desktop-bridge.ts";
import type { ShortcutRegistry } from "../../kernel/shortcuts.ts";
import { parseBrowserAddress, type BrowserAddressResult } from "./url.ts";

interface GuestState {
  tab: number;
  url?: string;
  back: boolean;
  forward: boolean;
  busy: boolean;
  failed: boolean;
  released?:boolean;
}

let nextTab = 1;
// The native window counts visible guests until their placement change arrives.
let lastWithdrawal = Promise.resolve();

/** Native controllers are children of the window, outside the DOM's clipping and top layer. */
export function nativeBrowser(
  bridge: DesktopBridgeClient, workspace: string | null, viewport: HTMLElement,
  shortcuts: ShortcutRegistry | undefined, changed: (state: GuestState) => void, failed: () => void,
  openTab?: (address:BrowserAddressResult) => void, release?: () => void,
) {
  const tab = nextTab++;
  const doc = viewport.ownerDocument;
  const panel = viewport.closest<HTMLElement>(".rsi-dock-host");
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
  const covered = () => doc.querySelector("dialog[open], :popover-open, [data-dock-motion]");
  let overlay: Element | null = null;
  function bounds() {
    const hidden = !viewport.isConnected || viewport.hidden || panel?.hidden;
    const next = hidden ? null : covered();
    if (next !== overlay) {
      // A removed popover loses its box without dispatching a closing toggle.
      if (overlay) size.unobserve(overlay);
      overlay = next;
      if (overlay) size.observe(overlay);
    }
    if (hidden || overlay) return null;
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
  const size = new ResizeObserver(() => {
    if (!overlay?.isConnected) layout();
  });
  const position = new IntersectionObserver(layout);
  const placement = new MutationObserver(records => {
    for (const {attributeName,target} of records) {
      if (attributeName === "open" && target.nodeName !== "DIALOG") continue;
      if (attributeName === "style" && !last) continue;
      return layout();
    }
  });
  const toggle = (event:Event) => {
    if (event.target instanceof HTMLElement && event.target.hasAttribute("popover")) layout();
  };
  const visible = () => last && viewport.isConnected && viewport.getClientRects().length && !covered();
  const popup = (event:Event) => {
    const detail = (event as CustomEvent<{tab:number,url:string}>).detail;
    if (detail?.tab !== tab || !openTab || !visible() || typeof detail.url !== "string") return;
    const parsed = parseBrowserAddress(detail.url,win.location.origin);
    if (parsed.ok) openTab(parsed);
  };
  const accelerator = (event: Event) => {
    const detail = (event as CustomEvent<{tab:number, binding:string}>).detail;
    if (detail?.tab === tab && visible()) {
      shortcuts?.guestShortcut(detail.binding);
    }
  };
  const update = (event: Event) => {
    const state = (event as CustomEvent<GuestState>).detail;
    if (state?.tab !== tab) return;
    if (state.released) {
      open = false;
      release?.();
    } else changed(state);
  };

  function watchPlacement() {
    size.observe(viewport);
    position.observe(viewport);
    placement.observe(doc.body, {attributes:true, attributeFilter:["open","data-dock-motion"], subtree:true});
    if (panel) placement.observe(panel, {attributes:true,attributeFilter:["style"]});
    doc.addEventListener("toggle", toggle, true);
    win.addEventListener("resize", layout);
  }
  function stopPlacement() {
    size.disconnect();
    position.disconnect();
    placement.disconnect();
    doc.removeEventListener("toggle", toggle, true);
    win.removeEventListener("resize", layout);
    overlay = null;
    if (frame) win.cancelAnimationFrame(frame);
    frame = 0;
  }

  return {
    setVisible(shown:boolean) {
      if (!open) return;
      if (shown) return watchPlacement();
      stopPlacement();
      if (last) {
        last = null;
        send({kind:"layout",bounds:null});
      }
      lastWithdrawal = pending;
    },
    open(url:string, retry = false) {
      if (!workspace) return failed();
      let setup = null;
      if (!open || retry) {
        last = bounds();
        setup = {bounds:last, shortcuts:shortcuts?.guestBindings() ?? [], recording:shortcuts?.recording ?? false};
      }
      if (!open) {
        pending = lastWithdrawal;
        open = true;
        viewport.dataset.sidebarBrowserFrame = "native";
        if (!panel?.hidden) watchPlacement();
        win.addEventListener("rsi-browser", update);
        win.addEventListener("rsi-browser-shortcut", accelerator);
        win.addEventListener("rsi-browser-open-requested", popup);
        unwatch = shortcuts?.watchGuestBindings(bindings => send({kind:"shortcuts", bindings, recording:shortcuts.recording}));
      }
      send({kind:"open", workspace, url, setup});
    },
    history(kind:"back" | "forward" | "reload") { send({kind}); },
    external(url:string) { send({kind:"external", url}); },
    dispose() {
      stopped = true;
      stopPlacement();
      win.removeEventListener("rsi-browser", update);
      win.removeEventListener("rsi-browser-shortcut", accelerator);
      win.removeEventListener("rsi-browser-open-requested", popup);
      unwatch?.();
      if (open) {
        send({kind:"close"});
        lastWithdrawal = pending;
      }
    },
  };
}
