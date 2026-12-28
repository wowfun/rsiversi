import { t } from "../../kernel/i18n.ts";

export const READING_WIDTH_STORAGE_KEY = "rsi.conversation.readingWidth";
export const CONTENT_MIN = 640;
export const CONTENT_EDGE_BUDGET = 176;
export const DEFAULT_MIN = 680;
export const DEFAULT_MAX = 880;
export const DEFAULT_RATIO = 0.64;
export const CONTENT_MAX_PREFERENCE = 4096;

export interface ReadingWidthStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export function computeMaxReadingWidth(columnWidth: number): number {
  return Math.min(CONTENT_MAX_PREFERENCE, Math.max(DEFAULT_MIN, columnWidth - CONTENT_EDGE_BUDGET));
}

export function resolveReadingWidth(columnWidth: number, preference: number | null): number {
  if (preference === null) {
    return Math.round(Math.min(DEFAULT_MAX, Math.max(DEFAULT_MIN, columnWidth * DEFAULT_RATIO)));
  }
  const maxWidth = computeMaxReadingWidth(columnWidth);
  return Math.min(Math.max(Math.round(preference), CONTENT_MIN), maxWidth);
}

export function parseStoredReadingWidth(raw: string | null): number | null {
  if (raw === null) return null;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number.parseInt(trimmed, 10);
  return value >= CONTENT_MIN && value <= CONTENT_MAX_PREFERENCE ? value : null;
}

export interface ReadingWidthController {
  readonly leftHandle: HTMLDivElement;
  readonly rightHandle: HTMLDivElement;
  getSavedPreference(): number | null;
  getResolvedWidth(): number;
  setActive(active: boolean): void;
  setEndInset(insetPx: number): void;
  resize(paneWidth: number, viewportWidth: number): void;
  getColumnWidth(): number;
  refreshLabels(): void;
  dispose(): void;
}

export interface ReadingWidthOptions {
  doc: Document;
  stage: HTMLElement;
  scrollPort: HTMLElement;
  storage?: ReadingWidthStorage | null;
  onWidthChange?: (viewportWidth: number, readingWidth: number) => void;
}

export function createReadingWidthController(options: ReadingWidthOptions): ReadingWidthController {
  const { doc, stage, scrollPort } = options;
  const win = doc.defaultView!;
  let storage = options.storage;
  let savedPreference: number | null = null;
  try {
    if (storage === undefined) storage = win.localStorage;
    savedPreference = parseStoredReadingWidth(storage?.getItem(READING_WIDTH_STORAGE_KEY) ?? null);
  } catch {
    // Restricted storage leaves the controller on its adaptive default.
  }

  let active = false;
  let widthApplied = false;
  let endInsetPx = 0;
  let columnWidth = stage.clientWidth;
  let viewportWidth = columnWidth;
  let resolvedWidth = resolveReadingWidth(columnWidth, savedPreference);
  let rafId: number | null = null;

  interface DragState {
    side: "left" | "right";
    handle: HTMLDivElement;
    pointerId: number;
    originX: number;
    latestX: number;
    latestY: number;
    appliedX: number;
    width: number;
  }
  let drag: DragState | null = null;

  function makeHandle(side: "left" | "right"): HTMLDivElement {
    const handle = doc.createElement("div");
    handle.className = "rsi-width-handle";
    handle.dataset.side = side;
    handle.dataset.action = "resize-reading-width";
    handle.setAttribute("role", "separator");
    handle.setAttribute("aria-orientation", "vertical");
    handle.setAttribute("aria-valuemin", String(CONTENT_MIN));
    handle.tabIndex = 0;
    handle.hidden = true;
    return handle;
  }

  const leftHandle = makeHandle("left");
  const rightHandle = makeHandle("right");

  function refreshLabels(): void {
    leftHandle.setAttribute("aria-label", t("readingWidth.resizeLeft"));
    rightHandle.setAttribute("aria-label", t("readingWidth.resizeRight"));
  }
  refreshLabels();

  function applyWidthToDom(widthPx: number): void {
    widthApplied = true;
    resolvedWidth = widthPx;
    const maxWidth = computeMaxReadingWidth(columnWidth);
    if (active && (savedPreference !== null || drag !== null)) {
      stage.style.setProperty("--rsi-user-width", `${widthPx}px`);
    } else {
      stage.style.removeProperty("--rsi-user-width");
    }
    for (const handle of [leftHandle, rightHandle]) {
      handle.setAttribute("aria-valuemax", String(maxWidth));
      handle.setAttribute("aria-valuenow", String(widthPx));
    }
    options.onWidthChange?.(viewportWidth, widthPx);
  }

  function advance(current: DragState): number {
    const delta = current.latestX - current.appliedX;
    current.appliedX = current.latestX;
    // A resize can dock or undock the panel partway through a gesture.
    const pinned = endInsetPx > 0 && viewportWidth - current.width < endInsetPx * 2;
    current.width += (current.side === "right" ? delta : -delta) * (pinned ? 1 : 2);
    return resolveReadingWidth(columnWidth, current.width);
  }

  function paintDrag(): void {
    rafId = null;
    if (!drag) return;
    drag.handle.style.setProperty("--rsi-width-handle-y", `${drag.latestY}px`);
    if (drag.latestX !== drag.appliedX) applyWidthToDom(advance(drag));
  }

  function commitPreference(next: number | null): void {
    if (savedPreference === next) {
      const width = resolveReadingWidth(columnWidth, next);
      if (width !== resolvedWidth) applyWidthToDom(width);
      return;
    }
    savedPreference = next;
    try {
      if (next === null) storage?.removeItem(READING_WIDTH_STORAGE_KEY);
      else storage?.setItem(READING_WIDTH_STORAGE_KEY, String(next));
    } catch {
      // The live preference still works when storage is unavailable.
    }
    applyWidthToDom(next ?? resolveReadingWidth(columnWidth, null));
  }

  function finishDrag(commit: boolean): void {
    const current = drag;
    if (!current) return;
    drag = null;
    delete current.handle.dataset.dragging;
    current.handle.style.removeProperty("--rsi-width-handle-y");
    if (rafId !== null) {
      win.cancelAnimationFrame(rafId);
      rafId = null;
    }
    win.removeEventListener("keydown", onWindowKeyDown, true);
    if (current.handle.hasPointerCapture(current.pointerId)) {
      current.handle.releasePointerCapture(current.pointerId);
    }
    if (commit && current.latestX !== current.originX) {
      commitPreference(advance(current));
    } else {
      // Zero storage writes on click-without-movement, Escape cancel, or pointercancel.
      applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference));
    }
  }

  function onWindowKeyDown(keyEvent: KeyboardEvent): void {
    if (keyEvent.key !== "Escape") return;
    keyEvent.preventDefault();
    keyEvent.stopPropagation();
    finishDrag(false);
  }

  function bindHandle(handle: HTMLDivElement, side: "left" | "right"): void {
    handle.addEventListener("pointermove", pointerEvent => {
      if (!drag || drag.handle !== handle || drag.pointerId !== pointerEvent.pointerId) return;
      drag.latestX = pointerEvent.clientX;
      drag.latestY = pointerEvent.offsetY;
      rafId ??= win.requestAnimationFrame(paintDrag);
    });

    handle.addEventListener("pointerdown", pointerEvent => {
      if (!active || drag || pointerEvent.button !== 0) return;
      pointerEvent.preventDefault();
      handle.setPointerCapture(pointerEvent.pointerId);
      drag = {
        side,
        handle,
        pointerId: pointerEvent.pointerId,
        originX: pointerEvent.clientX,
        latestX: pointerEvent.clientX,
        latestY: pointerEvent.offsetY,
        appliedX: pointerEvent.clientX,
        width: resolvedWidth,
      };
      handle.dataset.dragging = "true";
      win.addEventListener("keydown", onWindowKeyDown, true);
    });

    handle.addEventListener("pointerup", pointerEvent => {
      if (!drag || drag.handle !== handle || drag.pointerId !== pointerEvent.pointerId) return;
      drag.latestX = pointerEvent.clientX;
      finishDrag(true);
    });

    const cancelPointer = (event: PointerEvent) => {
      if (drag?.handle === handle && drag.pointerId === event.pointerId) finishDrag(false);
    };
    handle.addEventListener("pointercancel", cancelPointer);
    handle.addEventListener("lostpointercapture", cancelPointer);

    handle.addEventListener("dblclick", () => {
      if (!active) return;
      commitPreference(null);
    });

    handle.addEventListener("keydown", keyEvent => {
      if (!active || drag || keyEvent.altKey || keyEvent.ctrlKey || keyEvent.metaKey) return;
      const maxWidth = computeMaxReadingWidth(columnWidth);
      const current = resolvedWidth;
      if (keyEvent.key === "ArrowLeft" || keyEvent.key === "ArrowRight") {
        keyEvent.preventDefault();
        const step = keyEvent.shiftKey ? 64 : 16;
        const delta = keyEvent.key === "ArrowRight" ? step : -step;
        const outward = side === "right" ? delta : -delta;
        const next = Math.min(Math.max(current + outward, CONTENT_MIN), maxWidth);
        commitPreference(next);
      } else if (keyEvent.key === "Home") {
        keyEvent.preventDefault();
        commitPreference(CONTENT_MIN);
      } else if (keyEvent.key === "End") {
        keyEvent.preventDefault();
        commitPreference(maxWidth);
      } else if (keyEvent.key === "Backspace" || keyEvent.key === "Delete") {
        keyEvent.preventDefault();
        commitPreference(null);
      }
    });

    handle.addEventListener("wheel", wheelEvent => {
      // Preserve browser pinch/Ctrl+wheel zoom untouched.
      if (wheelEvent.ctrlKey || wheelEvent.metaKey || wheelEvent.deltaY === 0) return;
      wheelEvent.preventDefault();
      let top = wheelEvent.deltaY;
      if (wheelEvent.deltaMode === 1) {
        top *= Number.parseFloat(win.getComputedStyle(scrollPort).lineHeight) || 16;
      } else if (wheelEvent.deltaMode === 2) {
        top *= scrollPort.clientHeight;
      }
      scrollPort.scrollBy({ top });
    }, { passive: false });
  }

  bindHandle(leftHandle, "left");
  bindHandle(rightHandle, "right");

  const onStorage = (storageEvent: StorageEvent) => {
    if (storageEvent.key !== READING_WIDTH_STORAGE_KEY) return;
    savedPreference = parseStoredReadingWidth(storageEvent.newValue);
    if (!drag) applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference));
  };
  win.addEventListener("storage", onStorage);

  return {
    leftHandle,
    rightHandle,
    resize(width, available) {
      if (!width || (columnWidth === width && viewportWidth === available)) return;
      if (columnWidth - viewportWidth !== width - available) {
        stage.style.setProperty("--rsi-scroll-end", `${width - available}px`);
      }
      columnWidth = width;
      viewportWidth = available;
      applyWidthToDom(resolveReadingWidth(width, drag?.width ?? savedPreference));
    },
    getColumnWidth: () => columnWidth,
    getSavedPreference: () => savedPreference,
    getResolvedWidth: () => resolvedWidth,
    setActive(nextActive: boolean) {
      if (active === nextActive) return;
      active = nextActive;
      leftHandle.hidden = !active;
      rightHandle.hidden = !active;
      if (!active && drag) return finishDrag(false);
      if (!widthApplied || savedPreference !== null || drag !== null) {
        applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference));
      }
    },
    setEndInset(insetPx: number) {
      if (endInsetPx === insetPx) return;
      endInsetPx = insetPx;
      if (endInsetPx > 0) {
        stage.style.setProperty("--rsi-chat-end-inset", `${endInsetPx}px`);
      } else {
        stage.style.removeProperty("--rsi-chat-end-inset");
      }
    },
    refreshLabels,
    dispose() {
      finishDrag(false);
      win.removeEventListener("storage", onStorage);
      leftHandle.remove();
      rightHandle.remove();
    },
  };
}
