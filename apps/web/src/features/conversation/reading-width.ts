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
  if (!Number.isFinite(columnWidth) || columnWidth <= 0) return DEFAULT_MAX;
  return Math.max(CONTENT_MIN, Math.round(columnWidth) - CONTENT_EDGE_BUDGET);
}

export function resolveReadingWidth(columnWidth: number, preference: number | null): number {
  const safeColumn = Number.isFinite(columnWidth) && columnWidth > 0 ? columnWidth : 1200;
  if (preference === null) {
    return Math.round(Math.min(DEFAULT_MAX, Math.max(DEFAULT_MIN, safeColumn * DEFAULT_RATIO)));
  }
  const maxWidth = computeMaxReadingWidth(safeColumn);
  return Math.min(Math.max(Math.round(preference), CONTENT_MIN), maxWidth);
}

export function parseStoredReadingWidth(raw: string | null): number | null {
  if (raw === null) return null;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number.parseInt(trimmed, 10);
  if (!Number.isSafeInteger(value) || value < CONTENT_MIN || value > CONTENT_MAX_PREFERENCE) {
    return null;
  }
  return value;
}

function defaultStorage(): ReadingWidthStorage | null {
  try {
    return typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null;
  } catch {
    return null;
  }
}

export interface ReadingWidthController {
  readonly leftHandle: HTMLDivElement;
  readonly rightHandle: HTMLDivElement;
  getSavedPreference(): number | null;
  getResolvedWidth(): number;
  getMaxWidth(): number;
  setActive(active: boolean): void;
  setEndInset(insetPx: number): void;
  setColumnWidth(columnWidth: number): void;
  refreshLabels(): void;
  dispose(): void;
}

export interface ReadingWidthOptions {
  doc: Document;
  stage: HTMLElement;
  scrollPort: HTMLElement;
  storage?: ReadingWidthStorage | null;
  getColumnWidth?: () => number;
  onWidthChange?: (resolvedWidth: number, maxWidth: number) => void;
}

export function createReadingWidthController(options: ReadingWidthOptions): ReadingWidthController {
  const { doc, stage, scrollPort } = options;
  const storage = options.storage === undefined ? defaultStorage() : options.storage;
  const measureColumn = options.getColumnWidth ?? (() => {
    const rect = typeof stage.getBoundingClientRect === "function" ? stage.getBoundingClientRect() : null;
    if (rect && rect.width > 0) return rect.width;
    return stage.clientWidth || 1200;
  });

  let savedPreference: number | null = null;
  try {
    savedPreference = parseStoredReadingWidth(storage?.getItem(READING_WIDTH_STORAGE_KEY) ?? null);
  } catch {
    savedPreference = null;
  }

  let active = false;
  let endInsetPx = 0;
  let columnWidth = measureColumn();
  let resolvedWidth = resolveReadingWidth(columnWidth, savedPreference);
  let rafId: number | null = null;

  interface DragState {
    side: "left" | "right";
    handle: HTMLDivElement;
    pointerId: number;
    originX: number;
    latestX: number;
    startResolved: number;
    preDragPreference: number | null;
    candidateWidth: number;
    cancelled: boolean;
  }
  let drag: DragState | null = null;

  function makeHandle(side: "left" | "right"): HTMLDivElement {
    const handle = doc.createElement("div");
    handle.className = "rsi-width-handle";
    handle.dataset.side = side;
    handle.dataset.action = "resize-reading-width";
    handle.setAttribute("role", "separator");
    handle.setAttribute("aria-orientation", "vertical");
    handle.tabIndex = 0;
    handle.hidden = true;
    return handle;
  }

  const leftHandle = makeHandle("left");
  const rightHandle = makeHandle("right");
  stage.append(leftHandle, rightHandle);

  function refreshLabels(): void {
    leftHandle.setAttribute("aria-label", t("readingWidth.resizeLeft"));
    rightHandle.setAttribute("aria-label", t("readingWidth.resizeRight"));
  }
  refreshLabels();

  function applyWidthToDom(widthPx: number, isExplicit: boolean): void {
    resolvedWidth = widthPx;
    const maxWidth = computeMaxReadingWidth(columnWidth);
    if (active && (isExplicit || savedPreference !== null || drag !== null)) {
      stage.style.setProperty("--rsi-reading-width", `${widthPx}px`);
    } else {
      stage.style.removeProperty("--rsi-reading-width");
    }
    for (const handle of [leftHandle, rightHandle]) {
      handle.setAttribute("aria-valuemin", String(CONTENT_MIN));
      handle.setAttribute("aria-valuemax", String(maxWidth));
      handle.setAttribute("aria-valuenow", String(widthPx));
    }
    options.onWidthChange?.(widthPx, maxWidth);
  }

  function scheduleWidthFrame(widthPx: number, isExplicit: boolean): void {
    if (typeof requestAnimationFrame !== "function") {
      applyWidthToDom(widthPx, isExplicit);
      return;
    }
    if (rafId !== null) cancelAnimationFrame(rafId);
    rafId = requestAnimationFrame(() => {
      rafId = null;
      applyWidthToDom(widthPx, isExplicit);
    });
  }

  function commitPreference(next: number | null): void {
    savedPreference = next === null ? null : Math.min(Math.max(Math.round(next), CONTENT_MIN), CONTENT_MAX_PREFERENCE);
    try {
      if (savedPreference === null) {
        storage?.removeItem(READING_WIDTH_STORAGE_KEY);
      } else {
        storage?.setItem(READING_WIDTH_STORAGE_KEY, String(savedPreference));
      }
    } catch {
      // Ignore storage quota or restricted-mode errors without interrupting UI.
    }
    applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference), savedPreference !== null);
  }

  function finishDrag(commit: boolean): void {
    const current = drag;
    if (!current) return;
    drag = null;
    delete current.handle.dataset.dragging;
    if (rafId !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    const win = doc.defaultView ?? globalThis;
    win.removeEventListener?.("keydown", onWindowKeyDown, true);
    try {
      if (typeof current.handle.releasePointerCapture === "function") {
        current.handle.releasePointerCapture(current.pointerId);
      }
    } catch {
      // Pointer capture may already have been released.
    }
    if (commit && !current.cancelled && current.latestX !== current.originX) {
      commitPreference(current.candidateWidth);
    } else {
      // Zero storage writes on click-without-movement, Escape cancel, or pointercancel.
      applyWidthToDom(resolveReadingWidth(columnWidth, current.preDragPreference), current.preDragPreference !== null);
    }
  }

  function onWindowKeyDown(event: Event): void {
    const keyEvent = event as KeyboardEvent;
    if (!drag || keyEvent.key !== "Escape") return;
    keyEvent.preventDefault?.();
    keyEvent.stopPropagation?.();
    drag.cancelled = true;
    finishDrag(false);
  }

  function bindHandle(handle: HTMLDivElement, side: "left" | "right"): void {
    const updateThumbY = (clientY: number) => {
      const rect = typeof handle.getBoundingClientRect === "function" ? handle.getBoundingClientRect() : null;
      if (rect && rect.height > 0) {
        const y = Math.max(36, Math.min(rect.height - 36, clientY - rect.top));
        handle.style.setProperty("--rsi-width-handle-y", `${Math.round(y)}px`);
      }
    };

    handle.addEventListener("pointermove", event => {
      const pointerEvent = event as PointerEvent;
      updateThumbY(pointerEvent.clientY);
      if (!drag || drag.handle !== handle || drag.pointerId !== pointerEvent.pointerId) return;
      drag.latestX = pointerEvent.clientX;
      const dx = drag.latestX - drag.originX;
      const outward = side === "right" ? dx : -dx;
      const scale = endInsetPx > 0 ? 1 : 2;
      const maxWidth = computeMaxReadingWidth(columnWidth);
      const nextWidth = Math.min(
        Math.max(Math.round(drag.startResolved + outward * scale), CONTENT_MIN),
        maxWidth,
      );
      drag.candidateWidth = nextWidth;
      scheduleWidthFrame(nextWidth, true);
    });

    handle.addEventListener("pointerdown", event => {
      const pointerEvent = event as PointerEvent;
      if (!active || (typeof pointerEvent.button === "number" && pointerEvent.button !== 0)) return;
      pointerEvent.preventDefault?.();
      columnWidth = measureColumn();
      const startResolved = resolveReadingWidth(columnWidth, savedPreference);
      updateThumbY(pointerEvent.clientY);
      drag = {
        side,
        handle,
        pointerId: pointerEvent.pointerId ?? 1,
        originX: pointerEvent.clientX,
        latestX: pointerEvent.clientX,
        startResolved,
        preDragPreference: savedPreference,
        candidateWidth: startResolved,
        cancelled: false,
      };
      handle.dataset.dragging = "true";
      try {
        if (typeof handle.setPointerCapture === "function") {
          handle.setPointerCapture(drag.pointerId);
        }
      } catch {
        // Synthetic test events may omit active pointer capture.
      }
      const win = doc.defaultView ?? globalThis;
      win.addEventListener?.("keydown", onWindowKeyDown, true);
    });

    handle.addEventListener("pointerup", event => {
      const pointerEvent = event as PointerEvent;
      if (!drag || drag.handle !== handle) return;
      if (typeof pointerEvent.clientX === "number") {
        drag.latestX = pointerEvent.clientX;
      }
      finishDrag(true);
    });

    handle.addEventListener("pointercancel", () => {
      if (!drag || drag.handle !== handle) return;
      drag.cancelled = true;
      finishDrag(false);
    });

    handle.addEventListener("lostpointercapture", () => {
      if (!drag || drag.handle !== handle) return;
      drag.cancelled = true;
      finishDrag(false);
    });

    handle.addEventListener("dblclick", () => {
      if (!active) return;
      commitPreference(null);
    });

    handle.addEventListener("keydown", event => {
      const keyEvent = event as KeyboardEvent;
      if (!active || keyEvent.altKey || keyEvent.ctrlKey || keyEvent.metaKey) return;
      if (drag && keyEvent.key === "Escape") {
        keyEvent.preventDefault?.();
        keyEvent.stopPropagation?.();
        drag.cancelled = true;
        finishDrag(false);
        return;
      }
      columnWidth = measureColumn();
      const maxWidth = computeMaxReadingWidth(columnWidth);
      const current = resolveReadingWidth(columnWidth, savedPreference);
      if (keyEvent.key === "ArrowLeft" || keyEvent.key === "ArrowRight") {
        keyEvent.preventDefault?.();
        const step = keyEvent.shiftKey ? 64 : 16;
        const delta = keyEvent.key === "ArrowRight" ? step : -step;
        const outward = side === "right" ? delta : -delta;
        const next = Math.min(Math.max(current + outward, CONTENT_MIN), maxWidth);
        commitPreference(next);
      } else if (keyEvent.key === "Home") {
        keyEvent.preventDefault?.();
        commitPreference(CONTENT_MIN);
      } else if (keyEvent.key === "End") {
        keyEvent.preventDefault?.();
        commitPreference(maxWidth);
      } else if (keyEvent.key === "Backspace" || keyEvent.key === "Delete") {
        keyEvent.preventDefault?.();
        commitPreference(null);
      }
    });

    handle.addEventListener("wheel", event => {
      const wheelEvent = event as WheelEvent;
      // Preserve browser pinch/Ctrl+wheel zoom untouched.
      if (wheelEvent.ctrlKey || wheelEvent.metaKey || wheelEvent.deltaY === 0) return;
      wheelEvent.preventDefault?.();
      let top = wheelEvent.deltaY;
      if (wheelEvent.deltaMode === 1) {
        const lineHeight = typeof getComputedStyle === "function"
          ? Number.parseFloat(getComputedStyle(scrollPort).lineHeight) || 16
          : 16;
        top *= lineHeight;
      } else if (wheelEvent.deltaMode === 2) {
        top *= scrollPort.clientHeight || 600;
      }
      if (typeof scrollPort.scrollBy === "function") {
        scrollPort.scrollBy({ top });
      } else {
        scrollPort.scrollTop = (scrollPort.scrollTop || 0) + top;
      }
    }, { passive: false });
  }

  bindHandle(leftHandle, "left");
  bindHandle(rightHandle, "right");

  const onStorage = (event: Event) => {
    const storageEvent = event as StorageEvent;
    if (storageEvent.key !== READING_WIDTH_STORAGE_KEY) return;
    savedPreference = parseStoredReadingWidth(storageEvent.newValue);
    applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference), savedPreference !== null);
  };
  const win = doc.defaultView ?? globalThis;
  win.addEventListener?.("storage", onStorage);

  let resizeObserver: ResizeObserver | null = null;
  if (typeof ResizeObserver !== "undefined") {
    resizeObserver = new ResizeObserver(entries => {
      const entry = entries[0];
      const nextWidth = entry?.borderBoxSize?.[0]?.inlineSize
        ?? entry?.contentRect?.width
        ?? measureColumn();
      if (nextWidth > 0 && Math.round(nextWidth) !== Math.round(columnWidth)) {
        columnWidth = nextWidth;
        // Dynamically re-clamp visually without mutating savedPreference or touching storage.
        applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference), savedPreference !== null);
      }
    });
    resizeObserver.observe(stage);
  }

  return {
    leftHandle,
    rightHandle,
    getSavedPreference: () => savedPreference,
    getResolvedWidth: () => resolvedWidth,
    getMaxWidth: () => computeMaxReadingWidth(columnWidth),
    setActive(nextActive: boolean) {
      if (active === nextActive) return;
      active = nextActive;
      leftHandle.hidden = !active;
      rightHandle.hidden = !active;
      if (!active && drag) {
        drag.cancelled = true;
        finishDrag(false);
      }
      if (active) {
        columnWidth = measureColumn();
      }
      applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference), savedPreference !== null);
    },
    setEndInset(insetPx: number) {
      const normalized = Math.max(0, Math.round(insetPx));
      if (endInsetPx === normalized) return;
      endInsetPx = normalized;
      if (endInsetPx > 0) {
        stage.style.setProperty("--rsi-chat-end-inset", `${endInsetPx}px`);
      } else {
        stage.style.removeProperty("--rsi-chat-end-inset");
      }
    },
    setColumnWidth(nextColumnWidth: number) {
      if (!Number.isFinite(nextColumnWidth) || nextColumnWidth <= 0) return;
      columnWidth = nextColumnWidth;
      applyWidthToDom(resolveReadingWidth(columnWidth, savedPreference), savedPreference !== null);
    },
    refreshLabels,
    dispose() {
      if (drag) {
        drag.cancelled = true;
        finishDrag(false);
      }
      if (rafId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(rafId);
        rafId = null;
      }
      resizeObserver?.disconnect();
      win.removeEventListener?.("storage", onStorage);
      leftHandle.remove();
      rightHandle.remove();
    },
  };
}
