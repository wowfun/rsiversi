import { anchorImageZoom, bindImagePan } from "../../primitives/image-pan.ts";
import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";

const LIGHTBOX_MIN_ZOOM = 0.25;
const LIGHTBOX_MAX_ZOOM = 4.0;
const LIGHTBOX_ZOOM_STEP = 0.25;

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

export function createImageLightbox(doc: Document) {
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

  const refreshPan = bindImagePan(img);
  const size = new doc.defaultView!.ResizeObserver(() => {
    refreshPan();
    caption.tabIndex = caption.scrollHeight > caption.clientHeight ? 0 : -1;
  });
  let zoom = 1;
  let fallback: HTMLElement | null = null;

  function showCaption(alt: string, failed: boolean): void {
    stage.hidden = zoomOutBtn.hidden = zoomResetBtn.hidden = zoomInBtn.hidden = failed;
    caption.textContent = failed ? failedImageLabel(alt) : alt;
    caption.hidden = !caption.textContent;
  }

  img.addEventListener("error", () => showCaption(img.alt, true));

  function labelZoom() {
    const percent = `${zoom * 100}%`;
    zoomResetBtn.textContent = percent;
    zoomResetBtn.setAttribute("aria-label", `${t("lightbox.zoomReset")} · ${percent}`);
  }

  function applyZoom(next: number, pointer?: WheelEvent): void {
    next = Math.min(LIGHTBOX_MAX_ZOOM, Math.max(LIGHTBOX_MIN_ZOOM, next));
    if (next === zoom) return;
    const before = next > 1 ? img.getBoundingClientRect() : undefined;
    zoom = next;
    img.style.setProperty("--image-scale", String(zoom));
    labelZoom();
    zoomOutBtn.disabled = zoom <= LIGHTBOX_MIN_ZOOM;
    zoomInBtn.disabled = zoom >= LIGHTBOX_MAX_ZOOM;
    if (before) anchorImageZoom(img, before, pointer);
    // CSS zoom can change the scroll range without changing either observed box.
    refreshPan();
  }

  function refreshLabels(): void {
    dialog.setAttribute("aria-label", t("lightbox.dialog"));
    if (stage.hidden) caption.textContent = failedImageLabel(img.alt);
    closeBtn.setAttribute("aria-label", t("lightbox.close"));
    zoomOutBtn.setAttribute("aria-label", t("lightbox.zoomOut"));
    labelZoom();
    zoomInBtn.setAttribute("aria-label", t("lightbox.zoomIn"));
  }
  refreshLabels();

  zoomOutBtn.addEventListener("click", () => applyZoom(zoom - LIGHTBOX_ZOOM_STEP));
  zoomInBtn.addEventListener("click", () => applyZoom(zoom + LIGHTBOX_ZOOM_STEP));
  zoomResetBtn.addEventListener("click", () => applyZoom(1));
  closeBtn.addEventListener("click", () => dialog.close());

  dialog.addEventListener("close", () => {
    // A thumbnail can reopen this dialog before the queued close event.
    if (dialog.open) return;
    size.disconnect();
    applyZoom(1);
    img.removeAttribute("src");
    dialog.remove();
    if (doc.activeElement === doc.body) fallback?.focus();
    fallback = null;
  });

  stage.addEventListener("wheel", event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || !event.deltaY || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
    event.preventDefault();
    const delta = event.deltaY < 0 ? LIGHTBOX_ZOOM_STEP : -LIGHTBOX_ZOOM_STEP;
    applyZoom(zoom + delta, event.target === img ? event : undefined);
  }, { passive: false });

  function onBackdrop(event: PointerEvent) {
    return event.target === dialog || event.target === stage;
  }
  let pressedOutside = false;
  dialog.addEventListener("pointerdown", event => {
    pressedOutside = event.button === 0 && onBackdrop(event);
  });
  dialog.addEventListener("pointerup", event => {
    if (pressedOutside && onBackdrop(event)) dialog.close();
    pressedOutside = false;
  });

  return {
    open(src: string, alt = "", focusFallback: HTMLElement | null = null) {
      img.alt = alt;
      img.src = src;
      showCaption(alt, false);
      applyZoom(1);
      if (!dialog.isConnected) doc.body.append(dialog);
      if (!dialog.open) {
        fallback = focusFallback;
        dialog.showModal();
        size.observe(stage);
        size.observe(img);
        size.observe(caption);
      }
    },
    refreshLabels,
    dispose() {
      dialog.close();
      dialog.remove();
    },
  };
}
