import {
  DOCK_SPLIT_MAX_FRACTION,
  DOCK_SPLIT_MIN_FRACTION,
  clampWidth,
  clampFloatRect,
  type DockFloatRect,
} from "../kernel/dockkit.ts";

type Move = (event: PointerEvent, final: boolean) => void;

type BindDrag = (handle: HTMLElement, start: (event: PointerEvent, signal: AbortSignal) => Move) => void;

export function createPanelDrag(doc: Document, gesture?: {beginGesture(): void; endGesture(): void}) {
  const view = doc.defaultView!;
  let stop: (() => void) | undefined;
  const bind: BindDrag = (handle, start) => {
    handle.addEventListener("pointerdown", event => {
      if (stop || !event.isPrimary || event.button !== 0) return;
      const {pointerId} = event;
      const listeners = new AbortController();
      const {signal} = listeners;
      const move = start(event, signal);
      gesture?.beginGesture();
      handle.setPointerCapture(pointerId);

      // If capture ends early, keep pointerup in this document even over an iframe.
      const shield = doc.createElement("div");
      shield.className = "rsi-inspector-drag";
      doc.body.append(shield);
      const finish = () => {
        stop = undefined;
        listeners.abort();
        shield.remove();
        if (handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
        gesture?.endGesture();
      };
      stop = finish;
      view.addEventListener("pointermove", e => {
        if (e.pointerId === pointerId) move(e, false);
      }, {signal});
      view.addEventListener("pointerup", e => {
        if (e.pointerId !== pointerId) return;
        move(e, true);
        finish();
      }, {signal});
      view.addEventListener("pointercancel", e => {
        if (e.pointerId === pointerId) finish();
      }, {signal});
      view.addEventListener("blur", finish, {signal});
    });
  };
  return {bind, cancel: () => stop?.()};
}

const floatReach = 120;
function resistance(distance: number) {
  return distance * floatReach / (floatReach + Math.abs(distance));
}

function unresisted(distance: number) {
  const shown = Math.min(Math.abs(distance), floatReach * 0.99);
  return Math.sign(distance) * floatReach * shown / (floatReach - shown);
}

export function bindFloatGrip(grip:HTMLElement, panel:HTMLElement, bind:BindDrag,
  position:()=>DockFloatRect, commit:(rect:DockFloatRect)=>void) {
  const view = grip.ownerDocument.defaultView!;
  let returning: Animation | undefined;
  bind(grip, (start, signal) => {
    const rect = position();
    let left = rect.x - start.clientX;
    let top = rect.y - start.clientY;
    if (returning) {
      const drawn = panel.getBoundingClientRect();
      const legal = clampFloatRect(drawn, view.innerWidth, view.innerHeight);
      // Continue the same resistance curve without compressing the offset twice.
      left = legal.x + unresisted(drawn.x - legal.x) - start.clientX;
      top = legal.y + unresisted(drawn.y - legal.y) - start.clientY;
      panel.style.translate = `${drawn.x - rect.x}px ${drawn.y - rect.y}px`;
      returning.onfinish = null;
      returning.cancel();
      returning = undefined;
    }
    panel.dataset.dockMotion = "";
    signal.addEventListener("abort", () => {
      panel.style.translate = "";
      if (!returning) delete panel.dataset.dockMotion;
    });
    return (event, final) => {
      const x = Math.round(left + event.clientX);
      const y = Math.round(top + event.clientY);
      const target = clampFloatRect({...rect,x,y}, view.innerWidth, view.innerHeight);
      const dx = resistance(x - target.x);
      const dy = resistance(y - target.y);
      if (!final) {
        panel.style.translate = `${target.x + dx - rect.x}px ${target.y + dy - rect.y}px`;
        return;
      }
      commit(target);
      if ((!dx && !dy) || view.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
      returning = panel.animate([{translate:`${dx}px ${dy}px`},{translate:"0px 0px"}],
        {duration:320, easing:"cubic-bezier(.28,.23,.16,1.22)"});
      returning.onfinish = () => {
        returning = undefined;
        delete panel.dataset.dockMotion;
      };
    };
  });
}

function separator(inspector: HTMLElement, className: string, minimum: number) {
  const divider = inspector.ownerDocument.createElement("div");
  divider.className = className;
  divider.tabIndex = 0;
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", "vertical");
  divider.setAttribute("aria-controls", inspector.id);
  divider.setAttribute("aria-valuemin", String(minimum));
  return divider;
}

export function createSplitDivider(inspector: HTMLElement, set: (fraction: number) => void, bindDrag: BindDrag) {
  const divider = separator(inspector, "rsi-dock-split-divider", DOCK_SPLIT_MIN_FRACTION * 100);
  divider.setAttribute("aria-valuemax", String(DOCK_SPLIT_MAX_FRACTION * 100));
  const paneMinimum = 112;
  let minimum = DOCK_SPLIT_MIN_FRACTION;
  let preferred: number;
  let ratio = 0;
  function announce(attribute: string, before: number, after: number) {
    const percent = Math.round(after * 100);
    if (percent !== Math.round(before * 100)) divider.setAttribute(attribute, String(percent));
  }
  function updateShare() {
    const visible = Math.max(minimum, Math.min(1 - minimum, preferred));
    if (ratio === visible) return;
    announce("aria-valuenow", ratio, visible);
    ratio = visible;
  }
  function sync(next: number) {
    preferred = next;
    const primary = preferred * 100;
    const floor = `min(${paneMinimum}px, 50%)`;
    inspector.style.gridTemplateColumns = `minmax(${floor}, ${primary}fr) 0px minmax(${floor}, ${100 - primary}fr)`;
    updateShare();
  }
  function resize(width: number) {
    // Keep the minimum share of a 560px split usable when its inspector shrinks.
    const next = Math.max(DOCK_SPLIT_MIN_FRACTION, Math.min(0.5, paneMinimum / width));
    if (next === minimum) return;
    announce("aria-valuemin", minimum, next);
    announce("aria-valuemax", 1 - minimum, 1 - next);
    minimum = next;
    updateShare();
  }
  divider.addEventListener("keydown", event => {
    switch (event.key) {
      case "ArrowLeft": if (ratio > minimum) set(ratio - 0.05); break;
      case "ArrowRight": if (ratio < 1 - minimum) set(ratio + 0.05); break;
      case "Home": set(DOCK_SPLIT_MIN_FRACTION); break;
      case "End": set(DOCK_SPLIT_MAX_FRACTION); break;
      default: return;
    }
    event.preventDefault();
  });
  bindDrag(divider, event => {
    const width = inspector.clientWidth;
    const initial = ratio, saved = preferred;
    return move => set(move.clientX === event.clientX ? saved : initial + (move.clientX - event.clientX) / width);
  });
  return { divider, sync, resize };
}

export function createWidthDivider(panel: HTMLElement, bindDrag: BindDrag, options: {
  className: string;
  edge: "left" | "right";
  minimum: number;
  resize(width: number): void;
  commit?(width: number): void;
}) {
  const {minimum} = options;
  const direction = options.edge === "right" ? 1 : -1;
  const divider = separator(panel, options.className, minimum);
  let preferred: number;
  let maximum: number;
  let width: number;

  function display(next: number) {
    width = next;
    options.resize(width);
    divider.setAttribute("aria-valuenow", String(width));
  }

  function sync(limit: number, initial = minimum) {
    if (limit === maximum) return;
    preferred ??= initial;
    maximum = limit;
    divider.setAttribute("aria-valuemax", String(maximum));
    const next = Math.min(preferred, maximum);
    if (next !== width) display(next);
  }
  function set(value: number) {
    const next = clampWidth(value, minimum, maximum);
    if (next === width) return;
    preferred = next;
    display(next);
  }
  divider.addEventListener("keydown", event => {
    const initial = width;
    switch (event.key) {
      case "ArrowLeft": set(width - direction * 16); break;
      case "ArrowRight": set(width + direction * 16); break;
      case "Home": set(minimum); break;
      case "End": set(maximum); break;
      default: return;
    }
    event.preventDefault();
    if (width !== initial) options.commit?.(width);
  });
  bindDrag(divider, event => {
    const initial = width;
    return (move, final) => {
      set(initial + direction * (move.clientX - event.clientX));
      if (final && width !== initial) options.commit?.(width);
    };
  });
  return { divider, sync };
}
