import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";

export const LIGHTBOX_MIN_ZOOM = 0.25;
export const LIGHTBOX_MAX_ZOOM = 4.0;
export const LIGHTBOX_ZOOM_STEP = 0.25;

export interface ImageLightboxController {
  readonly dialog: HTMLDialogElement;
  open(src: string, alt?: string): void;
  close(): void;
  getZoom(): number;
  setZoom(scale: number): void;
  refreshLabels(): void;
  dispose(): void;
}

/**
 * Accessible modal image viewer built on native `<dialog closedby="any">` + `showModal()`,
 * pairing CSS `overscroll-behavior: contain` with a coordinate-based backdrop light-dismiss
 * fallback for engines without `HTMLDialogElement.prototype.closedBy`.
 */
export function createImageLightbox(doc: Document): ImageLightboxController {
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-image-lightbox";
  dialog.setAttribute("closedby", "any");

  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-lightbox-toolbar";

  const zoomOutBtn = doc.createElement("button");
  zoomOutBtn.type = "button";
  zoomOutBtn.className = "rsi-lightbox-btn";
  zoomOutBtn.dataset.action = "lightbox-zoom-out";
  zoomOutBtn.textContent = "−";

  const zoomResetBtn = doc.createElement("button");
  zoomResetBtn.type = "button";
  zoomResetBtn.className = "rsi-lightbox-btn rsi-lightbox-zoom-label";
  zoomResetBtn.dataset.action = "lightbox-zoom-reset";
  zoomResetBtn.textContent = "100%";

  const zoomInBtn = doc.createElement("button");
  zoomInBtn.type = "button";
  zoomInBtn.className = "rsi-lightbox-btn";
  zoomInBtn.dataset.action = "lightbox-zoom-in";
  zoomInBtn.textContent = "+";

  const closeBtn = doc.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "rsi-lightbox-btn rsi-lightbox-close";
  closeBtn.dataset.action = "close-lightbox";
  closeBtn.autofocus = true;
  closeBtn.append(icon(doc, "close"));

  toolbar.append(zoomOutBtn, zoomResetBtn, zoomInBtn, closeBtn);

  const stage = doc.createElement("div");
  stage.className = "rsi-lightbox-stage";

  const img = doc.createElement("img");
  img.className = "rsi-lightbox-image";
  img.alt = "";

  const caption = doc.createElement("p");
  caption.className = "rsi-lightbox-caption";
  caption.hidden = true;

  stage.append(img);
  dialog.append(toolbar, stage, caption);

  let zoom = 1;

  function applyZoom(next: number): void {
    zoom = Math.min(LIGHTBOX_MAX_ZOOM, Math.max(LIGHTBOX_MIN_ZOOM, Math.round(next * 100) / 100));
    img.style.transform = zoom === 1 ? "" : `scale(${zoom})`;
    zoomResetBtn.textContent = `${Math.round(zoom * 100)}%`;
    zoomOutBtn.disabled = zoom <= LIGHTBOX_MIN_ZOOM;
    zoomInBtn.disabled = zoom >= LIGHTBOX_MAX_ZOOM;
  }

  function refreshLabels(): void {
    dialog.setAttribute("aria-label", t("lightbox.dialog"));
    closeBtn.setAttribute("aria-label", t("lightbox.close"));
    zoomOutBtn.setAttribute("aria-label", t("lightbox.zoomOut"));
    zoomResetBtn.setAttribute("aria-label", t("lightbox.zoomReset"));
    zoomInBtn.setAttribute("aria-label", t("lightbox.zoomIn"));
  }
  refreshLabels();

  zoomOutBtn.addEventListener("click", () => applyZoom(zoom - LIGHTBOX_ZOOM_STEP));
  zoomInBtn.addEventListener("click", () => applyZoom(zoom + LIGHTBOX_ZOOM_STEP));
  zoomResetBtn.addEventListener("click", () => applyZoom(1));
  closeBtn.addEventListener("click", () => dialog.close("close"));

  dialog.addEventListener("close", () => {
    dialog.returnValue = "";
    applyZoom(1);
    img.removeAttribute("src");
    dialog.remove();
  });

  stage.addEventListener("wheel", event => {
    const wheelEvent = event as WheelEvent;
    if (!dialog.open) return;
    wheelEvent.preventDefault?.();
    const delta = wheelEvent.deltaY < 0 ? LIGHTBOX_ZOOM_STEP : -LIGHTBOX_ZOOM_STEP;
    applyZoom(zoom + delta);
  }, { passive: false });

  // Coordinate-based backdrop light-dismiss fallback when native `closedBy` is absent (e.g. WebKitGTK).
  const supportsClosedBy =
    typeof HTMLDialogElement !== "undefined"
    && "closedBy" in HTMLDialogElement.prototype;
  if (!supportsClosedBy) {
    const isOutsideContent = (event: PointerEvent | MouseEvent) => {
      const target = event.target as Node | null;
      if (target && (toolbar.contains(target) || target === img)) return false;
      const rect = typeof dialog.getBoundingClientRect === "function" ? dialog.getBoundingClientRect() : null;
      if (!rect || (rect.width === 0 && rect.height === 0)) {
        return target === dialog || target === stage;
      }
      const outsideDialog =
        event.clientX < rect.left
        || event.clientX > rect.right
        || event.clientY < rect.top
        || event.clientY > rect.bottom;
      return outsideDialog || target === dialog || target === stage;
    };
    let pressedOutside = false;
    dialog.addEventListener("pointerdown", event => {
      pressedOutside = isOutsideContent(event as PointerEvent);
    });
    dialog.addEventListener("pointerup", event => {
      if (pressedOutside && isOutsideContent(event as PointerEvent) && dialog.open) {
        dialog.close("backdrop");
      }
      pressedOutside = false;
    });
  }

  return {
    dialog,
    open(src: string, alt = "") {
      if (!src) return;
      img.src = src;
      img.alt = alt || t("lightbox.dialog");
      caption.textContent = alt;
      caption.hidden = !alt;
      applyZoom(1);
      if (!dialog.isConnected) doc.body.append(dialog);
      if (!dialog.open) {
        if (typeof dialog.showModal === "function") {
          dialog.showModal();
        } else {
          dialog.setAttribute("open", "");
        }
      }
      closeBtn.focus();
    },
    close() {
      if (dialog.open) {
        if (typeof dialog.close === "function") {
          dialog.close();
        } else {
          dialog.removeAttribute("open");
        }
      }
    },
    getZoom: () => zoom,
    setZoom: applyZoom,
    refreshLabels,
    dispose() {
      if (dialog.open) {
        try {
          dialog.close();
        } catch {
          dialog.removeAttribute("open");
        }
      }
      dialog.remove();
    },
  };
}
