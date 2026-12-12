import {
  CENTER_MIN,
  DOCK_SPLIT_MAX_FRACTION,
  DOCK_SPLIT_MIN_FRACTION,
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MAX_RATIO,
  RIGHTBAR_MIN,
  SIDEBAR_COLLAPSED,
  SIDEBAR_DEFAULT,
  clampWidth,
  computeColumns,
} from "../kernel/dockkit.ts";

type Move = (event: PointerEvent) => void;

export function bindInspectorDrag(handle: HTMLElement, start: (event: PointerEvent) => Move | undefined) {
  let move: Move | undefined;
  let pointerId: number;
  handle.addEventListener("pointerdown", event => {
    if (move || !event.isPrimary || event.button !== 0) return;
    const update = start(event);
    if (!update) return;
    handle.setPointerCapture(event.pointerId);
    pointerId = event.pointerId;
    move = update;
  });
  handle.addEventListener("pointermove", event => {
    if (event.pointerId === pointerId) move?.(event);
  });
  handle.addEventListener("pointerup", event => {
    if (event.pointerId !== pointerId) return;
    move?.(event);
    move = undefined;
  });
  const stop = (event: PointerEvent) => {
    if (event.pointerId === pointerId) move = undefined;
  };
  handle.addEventListener("lostpointercapture", stop);
  handle.addEventListener("pointercancel", stop);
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

export function createSplitDivider(inspector: HTMLElement, set: (fraction: number) => void) {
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
  bindInspectorDrag(divider, event => {
    const width = inspector.clientWidth - divider.offsetWidth;
    const initial = ratio;
    return move => set(initial + (move.clientX - event.clientX) / width);
  });
  return { divider, sync };
}

export function createInspectorDivider(shell: HTMLElement, inspector: HTMLElement) {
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

  function sync(viewport: number, navigationOpen: boolean) {
    preferred ??= Math.round(viewport * RIGHTBAR_DEFAULT_RATIO);
    maximum = Math.floor(viewport * RIGHTBAR_MAX_RATIO);
    if (viewport >= 1100) {
      const cols = computeColumns(viewport, navigationOpen ? SIDEBAR_DEFAULT : 0, maximum, SIDEBAR_COLLAPSED);
      maximum = Math.min(maximum, Math.max(minimum, cols.rightbar || (viewport - (navigationOpen ? SIDEBAR_DEFAULT : SIDEBAR_COLLAPSED) - CENTER_MIN)));
    }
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
  bindInspectorDrag(divider, event => {
    const initial = width;
    return move => set(initial + event.clientX - move.clientX);
  });
  return { divider, sync };
}
