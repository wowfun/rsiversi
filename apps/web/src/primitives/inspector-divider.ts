import {
  CENTER_MIN,
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MAX_RATIO,
  RIGHTBAR_MIN,
  SIDEBAR_COLLAPSED,
  SIDEBAR_DEFAULT,
  clampWidth,
  computeColumns,
} from "../kernel/dockkit.ts";

export function createInspectorDivider(shell: HTMLElement, inspector: HTMLElement) {
  const divider = shell.ownerDocument.createElement("div");
  divider.className = "rsi-inspector-divider";
  divider.tabIndex = 0;
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", "vertical");
  divider.setAttribute("aria-controls", inspector.id);
  const minimum = RIGHTBAR_MIN;
  divider.setAttribute("aria-valuemin", String(minimum));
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
  let startX = 0, startWidth = 0;
  divider.addEventListener("pointerdown", event => {
    if (event.button !== 0 || !event.isPrimary) return;
    startX = event.clientX;
    startWidth = width;
    divider.setPointerCapture(event.pointerId);
  });
  divider.addEventListener("pointermove", event => {
    if (divider.hasPointerCapture(event.pointerId)) set(startWidth + startX - event.clientX);
  });
  return { divider, sync };
}
