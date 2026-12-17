import {
  DOCK_SPLIT_MAX_FRACTION,
  DOCK_SPLIT_MIN_FRACTION,
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MIN,
  clampWidth,
  maxInspectorWidth,
} from "../kernel/dockkit.ts";

type Move = (event: PointerEvent) => void;

type BindDrag = (handle: HTMLElement, start: (event: PointerEvent) => Move) => void;

export function createInspectorDrag(doc: Document) {
  const view = doc.defaultView!;
  let stop: (() => void) | undefined;
  const bind: BindDrag = (handle, start) => {
    handle.addEventListener("pointerdown", event => {
      if (stop || !event.isPrimary || event.button !== 0) return;
      const {pointerId} = event;
      const move = start(event);
      handle.setPointerCapture(pointerId);

      // If capture ends early, keep pointerup in this document even over an iframe.
      const shield = doc.createElement("div");
      shield.className = "rsi-inspector-drag";
      doc.body.append(shield);
      const listeners = new AbortController();
      const {signal} = listeners;
      const finish = () => {
        stop = undefined;
        listeners.abort();
        shield.remove();
        if (handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
      };
      stop = finish;
      view.addEventListener("pointermove", e => {
        if (e.pointerId === pointerId) move(e);
      }, {signal});
      view.addEventListener("pointerup", e => {
        if (e.pointerId !== pointerId) return;
        finish();
        move(e);
      }, {signal});
      view.addEventListener("pointercancel", e => {
        if (e.pointerId === pointerId) finish();
      }, {signal});
      view.addEventListener("blur", finish, {signal});
    });
  };
  return {bind, cancel: () => stop?.()};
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
  let ratio: number;
  function sync(next: number) {
    ratio = next;
    inspector.style.gridTemplateColumns = `minmax(0, ${ratio}fr) 8px minmax(0, ${1 - ratio}fr)`;
    divider.setAttribute("aria-valuenow", String(Math.round(ratio * 100)));
  }
  divider.addEventListener("keydown", event => {
    switch (event.key) {
      case "ArrowLeft": set(ratio - 0.05); break;
      case "ArrowRight": set(ratio + 0.05); break;
      case "Home": set(DOCK_SPLIT_MIN_FRACTION); break;
      case "End": set(DOCK_SPLIT_MAX_FRACTION); break;
      default: return;
    }
    event.preventDefault();
  });
  bindDrag(divider, event => {
    const width = inspector.clientWidth - divider.offsetWidth;
    const initial = ratio;
    return move => set(initial + (move.clientX - event.clientX) / width);
  });
  return { divider, sync };
}

export function createInspectorDivider(shell: HTMLElement, inspector: HTMLElement, bindDrag: BindDrag) {
  const minimum = RIGHTBAR_MIN;
  const divider = separator(inspector, "rsi-inspector-divider", minimum);
  let preferred: number;
  let maximum: number;
  let width: number;

  function apply() {
    width = Math.min(preferred, maximum);
    shell.style.setProperty("--rsi-inspector-width", width + "px");
    divider.setAttribute("aria-valuenow", String(width));
  }

  function sync(viewport: number, sidebar: number) {
    preferred ??= Math.round(viewport * RIGHTBAR_DEFAULT_RATIO);
    maximum = maxInspectorWidth(viewport, sidebar);
    divider.setAttribute("aria-valuemax", String(maximum));
    apply();
  }
  function set(value: number) {
    preferred = clampWidth(value, minimum, maximum);
    apply();
  }
  divider.addEventListener("keydown", event => {
    switch (event.key) {
      case "ArrowLeft": set(width + 16); break;
      case "ArrowRight": set(width - 16); break;
      case "Home": set(minimum); break;
      case "End": set(maximum); break;
      default: return;
    }
    event.preventDefault();
  });
  bindDrag(divider, event => {
    const initial = width;
    return move => set(initial + event.clientX - move.clientX);
  });
  return { divider, sync };
}
