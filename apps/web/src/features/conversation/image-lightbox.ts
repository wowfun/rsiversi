import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";

export const LIGHTBOX_MIN_ZOOM = 0.25;
export const LIGHTBOX_MAX_ZOOM = 4.0;
export const LIGHTBOX_ZOOM_STEP = 0.25;

export function failedImageLabel(alt: string): string {
  return alt ? t("lightbox.failed") + " · " + alt : t("lightbox.failed");
}

export function imageThumbnail(doc: Document, url: string | undefined, name: string, className: string) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = className;
  button.setAttribute("aria-label", t("lightbox.open") + ": " + name);
  const image = doc.createElement("img");
  if (url) image.src = url;
  image.alt = name;
  button.append(image);
  return button;
}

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
  img.decoding = "async";
  img.referrerPolicy = "no-referrer";

  const caption = doc.createElement("p");
  caption.className = "rsi-lightbox-caption";
  caption.setAttribute("role", "status");

  stage.append(img);
  dialog.append(toolbar, stage, caption);

  let zoom = 1;

  function showCaption(alt: string, failed: boolean): void {
    stage.hidden = zoomOutBtn.hidden = zoomResetBtn.hidden = zoomInBtn.hidden = failed;
    caption.textContent = failed ? failedImageLabel(alt) : alt;
    caption.hidden = !caption.textContent;
  }

  img.addEventListener("error", () => showCaption(img.alt, true));

  function applyZoom(next: number): void {
    zoom = Math.min(LIGHTBOX_MAX_ZOOM, Math.max(LIGHTBOX_MIN_ZOOM, Math.round(next * 100) / 100));
    img.style.transform = zoom === 1 ? "" : `scale(${zoom})`;
    zoomResetBtn.textContent = `${Math.round(zoom * 100)}%`;
    zoomOutBtn.disabled = zoom <= LIGHTBOX_MIN_ZOOM;
    zoomInBtn.disabled = zoom >= LIGHTBOX_MAX_ZOOM;
  }

  function refreshLabels(): void {
    dialog.setAttribute("aria-label", t("lightbox.dialog"));
    if (stage.hidden) caption.textContent = failedImageLabel(img.alt);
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
    event.preventDefault();
    const delta = event.deltaY < 0 ? LIGHTBOX_ZOOM_STEP : -LIGHTBOX_ZOOM_STEP;
    applyZoom(zoom + delta);
  }, { passive: false });

  // Coordinate-based backdrop light-dismiss fallback when native `closedBy` is absent (e.g. WebKitGTK).
  if (!Reflect.has(dialog, "closedBy")) {
    const isOutsideContent = (event: PointerEvent | MouseEvent) => {
      const target = event.target as Node | null;
      if (target && (toolbar.contains(target) || target === img)) return false;
      const rect = dialog.getBoundingClientRect();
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
      img.alt = alt;
      img.src = src;
      showCaption(alt, false);
      applyZoom(1);
      if (!dialog.isConnected) doc.body.append(dialog);
      if (!dialog.open) dialog.showModal();
      closeBtn.focus();
    },
    close() {
      dialog.close();
    },
    getZoom: () => zoom,
    setZoom: applyZoom,
    refreshLabels,
    dispose() {
      dialog.close();
      dialog.remove();
    },
  };
}
