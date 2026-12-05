export function createInspectorDivider(shell: HTMLElement, inspector: HTMLElement) {
  const divider = shell.ownerDocument.createElement("div");
  divider.className = "rsi-inspector-divider";
  divider.tabIndex = 0;
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", "vertical");
  divider.setAttribute("aria-controls", inspector.id);
  const minimum = 300;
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
    preferred ??= Math.round(viewport * 0.45);
    maximum = Math.floor(viewport * 0.7);
    if (viewport >= 1100) maximum = Math.min(maximum, viewport - (navigationOpen ? 280 : 56) - 400);
    divider.setAttribute("aria-valuemax", String(maximum));
    apply();
  }
  function set(value: number) {
    preferred = Math.min(maximum, Math.max(minimum, Math.round(value)));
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
