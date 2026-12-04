export function createInspectorDivider(shell: HTMLElement, inspector: HTMLElement) {
  const divider = shell.ownerDocument.createElement("div");
  divider.className = "rsi-inspector-divider";
  divider.tabIndex = 0;
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", "vertical");
  divider.setAttribute("aria-controls", inspector.id);
  divider.setAttribute("aria-valuemin", "280");
  let preferred = 360;
  let maximum = 360;
  let width = 360;

  function apply() {
    width = Math.max(280, Math.min(preferred, maximum));
    shell.style.setProperty("--rsi-inspector-width", width + "px");
    divider.setAttribute("aria-valuenow", String(width));
  }

  function sync(viewport: number) {
    maximum = Math.max(280, viewport - (viewport >= 1100 ? 600 : 120));
    divider.setAttribute("aria-valuemax", String(maximum));
    apply();
  }
  function set(value: number) {
    preferred = Math.min(maximum, Math.max(280, Math.round(value)));
    apply();
  }
  divider.addEventListener("keydown", event => {
    switch (event.key) {
      case "ArrowLeft": set(width + 16); break;
      case "ArrowRight": set(width - 16); break;
      case "Home": set(280); break;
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
