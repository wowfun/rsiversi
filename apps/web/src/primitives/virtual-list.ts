export interface VirtualListAnchor {
  key: string;
  offsetFromViewportTop: number;
}

export interface VirtualListUpdateOptions {
  anchorToEnd?: boolean;
  anchor?: VirtualListAnchor | null;
  forceReRender?: boolean;
}

export interface VirtualListOptions<T, M extends string = string> {
  doc: Document;
  scrollPort: HTMLElement;
  host: HTMLElement;
  spacerTag?: "div" | "li";
  getKey: (item: T) => string;
  renderItem: (item: T, existing: HTMLElement | undefined, mode: M) => HTMLElement;
  estimateHeight: (item: T, mode: M) => number;
  getGap?: (mode: M) => number;
  threshold?: number;
  overscanPx?: number | ((mode: M) => number);
  getFocusTarget?: (el: HTMLElement) => HTMLElement | null;
  onUnmountItem?: (key: string, el: HTMLElement) => void;
  fixedHeights?: boolean;
}

export interface VirtualListController<T, M extends string = string> {
  update: (items: readonly T[], mode: M, options?: VirtualListUpdateOptions) => void;
  itemAtViewportOffset: (offset: number) => T | undefined;
  captureAnchor: () => VirtualListAnchor | null;
  scrollToIndex: (index: number, focus?: boolean) => HTMLElement | undefined;
  scrollToKey: (key: string, align?: "start" | "nearest") => HTMLElement | undefined;
  measureKey: (key: string, height: number) => void;
  getMountedCount: () => number;
  getMountedElement: (key: string) => HTMLElement | undefined;
  getTotalHeight: () => number;
  isVirtualized: () => boolean;
  isPinnedToEnd: () => boolean;
  clearMeasurements: (mode?: M) => void;
  dispose: () => void;
}

const DEFAULT_THRESHOLD = 160;
const DEFAULT_OVERSCAN_PX = 600;
const FALLBACK_VIEWPORT_HEIGHT = 900;

const FOLLOW_DISTANCE = 25;

function remainingScroll(port: HTMLElement): number {
  return port.scrollHeight - port.scrollTop - port.clientHeight;
}

export function nearListEnd(port: HTMLElement): boolean {
  return remainingScroll(port) <= FOLLOW_DISTANCE;
}

export function spacerHeightForRange(
  offsets: Float64Array,
  heights: Float64Array,
  start: number,
  end: number,
): number {
  const count = end - start;
  if (count <= 0) return 0;
  return offsets[end - 1]! + heights[end - 1]! - offsets[start]!;
}

export function createVirtualList<T, M extends string = string>(
  options: VirtualListOptions<T, M>,
): VirtualListController<T, M> {
  const {
    doc,
    scrollPort,
    host,
    spacerTag = "div",
    getKey,
    renderItem,
    estimateHeight,
    getGap = () => 0,
    threshold = DEFAULT_THRESHOLD,
    overscanPx = DEFAULT_OVERSCAN_PX,
    getFocusTarget,
    onUnmountItem,
    fixedHeights = false,
  } = options;

  const lifetime = new AbortController();
  const heightsByMode = new Map<M, Map<string, number>>();
  const mounted = new Map<string, HTMLElement>();
  const elementToKey = new WeakMap<Element, string>();
  const frozenKeyCache = new WeakMap<readonly T[], { keys: string[]; keyToIndex: Map<string, number> }>();
  const spacers: HTMLElement[] = [];

  let items: readonly T[] = [];
  let keys: string[] = [];
  let keyToIndex = new Map<string, number>();
  let mode: M = "" as M;
  let gap = 0;
  let heights = new Float64Array(0);
  let offsets = new Float64Array(1);
  let totalHeight = 0;
  let virtualized = false;
  let windowStart = 0;
  let windowEnd = 0;
  let hasReconciledVirtualized = false;
  const noPins: readonly number[] = [];
  let lastPinned = noPins;
  let cachedHostTopOffset = 0;
  let hostTopDirty = true;
  let pinnedToEnd = false;
  let pointerDownKey: string | null = null;
  let disposed = false;

  const ensureModeHeights = (targetMode: M): Map<string, number> => {
    let map = heightsByMode.get(targetMode);
    if (!map) {
      map = new Map();
      heightsByMode.set(targetMode, map);
    }
    return map;
  };

  const makeSpacer = (): HTMLElement => {
    const el = doc.createElement(spacerTag);
    el.className = "rsi-virtual-spacer";
    el.setAttribute("aria-hidden", "true");
    el.hidden = true;
    return el;
  };

  const getSpacer = (slotIndex: number): HTMLElement => {
    while (spacers.length <= slotIndex) spacers.push(makeSpacer());
    return spacers[slotIndex]!;
  };

  const recomputeLayout = (first: number, measurements?: Map<string, number>) => {
    const n = items.length;
    let y = offsets[first]!;
    for (let i = first; i < n; i++) {
      if (measurements) {
        const measured = measurements.size ? measurements.get(keys[i]!) : undefined;
        heights[i] = measured ?? Math.max(1, estimateHeight(items[i]!, mode));
      }
      y += heights[i]! + (i + 1 < n ? gap : 0);
      offsets[i + 1] = y;
    }
    totalHeight = y;
  };

  const findIndexAtOffset = (y: number): number => {
    const n = items.length;
    if (n === 0 || y <= 0) return 0;
    if (y >= totalHeight) return n - 1;
    let lo = 0;
    let hi = n - 1;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const bottom = offsets[mid]! + heights[mid]!;
      if (bottom <= y) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  };

  const getHostTopOffset = (): number => {
    if (!hostTopDirty) return cachedHostTopOffset;
    if (typeof scrollPort.getBoundingClientRect === "function") {
      let targetRect: DOMRect | null = null;
      if (typeof host.getBoundingClientRect === "function") {
        const rect = host.getBoundingClientRect();
        if (rect.width > 0 || rect.height > 0) targetRect = rect;
      }
      if (!targetRect) {
        const firstChild = host.firstElementChild as HTMLElement | null;
        if (firstChild && typeof firstChild.getBoundingClientRect === "function") {
          const rect = firstChild.getBoundingClientRect();
          if (rect.width > 0 || rect.height > 0) targetRect = rect;
        }
      }
      if (targetRect) {
        const portRect = scrollPort.getBoundingClientRect();
        if (portRect.width > 0 || portRect.height > 0) {
          cachedHostTopOffset = Math.max(0, targetRect.top - portRect.top + scrollPort.scrollTop);
          hostTopDirty = false;
          return cachedHostTopOffset;
        }
      }
    }
    return cachedHostTopOffset;
  };

  const findContainingKey = (node: Node | null): string | null => {
    let cur: Node | null = node;
    while (cur && cur !== host && cur !== scrollPort) {
      if (cur.nodeType === 1) {
        const key = elementToKey.get(cur as Element);
        if (key !== undefined) return key;
      }
      cur = cur.parentNode;
    }
    return null;
  };

  const collectPinnedIndices = (): readonly number[] => {
    let pinned: number[] | undefined;
    const pinKey = (key: string | null) => {
      if (!key) return;
      const idx = keyToIndex.get(key);
      if (idx === undefined) return;
      if (!pinned) pinned = [idx];
      else if (!pinned.includes(idx)) pinned.push(idx);
    };
    pinKey(pointerDownKey);
    if (doc.activeElement && host.contains(doc.activeElement)) {
      pinKey(findContainingKey(doc.activeElement));
    }
    const sel = typeof doc.getSelection === "function" ? doc.getSelection() : null;
    if (sel && !sel.isCollapsed && sel.rangeCount > 0) {
      const range = sel.getRangeAt(0);
      pinKey(findContainingKey(range.startContainer));
      pinKey(findContainingKey(range.endContainer));
    }
    return pinned?.sort((a, b) => a - b) ?? noPins;
  };

  let resizeObserver: ResizeObserver | undefined;
  const applyMeasuredBatch = (changes: ReadonlyArray<readonly [string, number]>) => {
    if (disposed || changes.length === 0) return;
    const modeHeights = ensureModeHeights(mode);
    const nearBottom = pinnedToEnd || nearListEnd(scrollPort);
    const hostTop = nearBottom ? 0 : getHostTopOffset();
    const relScrollTop = nearBottom ? 0 : Math.max(0, scrollPort.scrollTop - hostTop);
    const firstVisible = nearBottom ? 0 : findIndexAtOffset(relScrollTop);

    let firstChanged = items.length;
    let aboveDelta = 0;
    for (const [key, measured] of changes) {
      if (!Number.isFinite(measured) || measured <= 0) continue;
      const idx = keyToIndex.get(key);
      if (idx === undefined) continue;
      const prev = heights[idx]!;
      if (Math.abs(measured - prev) < 0.5) continue;
      if (!nearBottom && idx < firstVisible) {
        aboveDelta += measured - prev;
      }
      modeHeights.set(key, measured);
      heights[idx] = measured;
      firstChanged = Math.min(firstChanged, idx);
    }
    if (firstChanged === items.length) return;

    recomputeLayout(firstChanged);
    hostTopDirty = true;
    if (virtualized) {
      if (nearBottom) {
        reconcile(false, computeWindow(true));
        scrollPort.scrollTop = scrollPort.scrollHeight;
      } else {
        // A correction larger than the overscan must not evict its own anchor.
        const correctedTop = Math.max(0, scrollPort.scrollTop + aboveDelta);
        reconcile(false, computeWindow(false, Math.max(0, correctedTop - hostTop)));
        if (aboveDelta !== 0) scrollPort.scrollTop = correctedTop;
      }
    }
  };

  if (!fixedHeights && typeof ResizeObserver !== "undefined") {
    resizeObserver = new ResizeObserver(entries => {
      if (disposed) return;
      const batch: Array<readonly [string, number]> = [];
      for (const entry of entries) {
        const key = elementToKey.get(entry.target);
        if (!key) continue;
        const box = Array.isArray(entry.borderBoxSize)
          ? entry.borderBoxSize[0]
          : (entry.borderBoxSize as unknown as ResizeObserverSize | undefined);
        const h =
          box && typeof box.blockSize === "number" && box.blockSize > 0
            ? box.blockSize
            : entry.contentRect.height;
        batch.push([key, h]);
      }
      if (batch.length > 0) applyMeasuredBatch(batch);
    });
  }

  const unmountElement = (key: string, el: HTMLElement) => {
    resizeObserver?.unobserve(el);
    elementToKey.delete(el);
    el.remove();
    mounted.delete(key);
    onUnmountItem?.(key, el);
  };

  const computeWindow = (anchorToEnd: boolean, top?: number): [number, number] => {
    const n = items.length;
    if (n === 0) return [0, 0];
    const viewportHeight =
      scrollPort.clientHeight > 0 ? scrollPort.clientHeight : FALLBACK_VIEWPORT_HEIGHT;
    const currentOverscan = typeof overscanPx === "function" ? overscanPx(mode) : overscanPx;
    if (anchorToEnd) {
      const targetSpan = viewportHeight + currentOverscan;
      let start = n - 1;
      let acc = heights[start]!;
      while (start > 0 && acc < targetSpan) {
        start--;
        acc += heights[start]! + gap;
      }
      return [start, n];
    }
    const relTop = top ?? (scrollPort.scrollTop <= 0 ? 0 : Math.max(0, scrollPort.scrollTop - getHostTopOffset()));
    const viewTop = Math.max(0, relTop - currentOverscan);
    const viewBottom = relTop + viewportHeight + currentOverscan;
    const start = findIndexAtOffset(viewTop);
    let end = findIndexAtOffset(viewBottom) + 1;
    if (end > n) end = n;
    if (end <= start) end = Math.min(n, start + 1);
    return [start, end];
  };

  const reconcile = (forceReRender: boolean, explicitWindow?: [number, number]) => {
    const n = items.length;
    if (!virtualized) {
      hasReconciledVirtualized = false;
      lastPinned = noPins;
      for (const sp of spacers) {
        sp.hidden = true;
        sp.remove();
      }
      for (const [key, el] of mounted) {
        if (!keyToIndex.has(key)) unmountElement(key, el);
      }
      let cursor: ChildNode | null = host.firstChild;
      for (let i = 0; i < n; i++) {
        const key = keys[i]!;
        const existing = mounted.get(key);
        const el = renderItem(items[i]!, existing, mode);
        if (el !== existing) {
          if (existing) {
            if (cursor === existing) cursor = existing.nextSibling;
            unmountElement(key, existing);
          }
          mounted.set(key, el);
          elementToKey.set(el, key);
          resizeObserver?.observe(el);
        }
        if (el !== cursor) host.insertBefore(el, cursor);
        else cursor = cursor.nextSibling;
      }
      windowStart = 0;
      windowEnd = n;
      return false;
    }

    const [start, end] = explicitWindow ?? computeWindow(false);
    const pinned = collectPinnedIndices();
    if (
      !forceReRender &&
      !explicitWindow &&
      hasReconciledVirtualized &&
      start === windowStart &&
      end === windowEnd &&
      (pinned === lastPinned || (pinned.length === lastPinned.length && pinned.every((idx, i) => idx === lastPinned[i])))
    ) {
      return false;
    }
    windowStart = start;
    windowEnd = end;
    lastPinned = pinned;
    hasReconciledVirtualized = true;
    const indices: number[] = [];
    for (const idx of pinned) {
      if (idx < start) indices.push(idx);
    }
    for (let i = start; i < end; i++) indices.push(i);
    for (const idx of pinned) {
      if (idx >= end) indices.push(idx);
    }

    const recycleInPlace = fixedHeights && pinned.length === 0;
    const evicted: Array<[string, HTMLElement]> = [];
    for (const [key, el] of mounted) {
      const idx = keyToIndex.get(key);
      if (idx !== undefined && ((idx >= start && idx < end) || pinned.includes(idx))) continue;
      if (recycleInPlace) evicted.push([key, el]);
      else unmountElement(key, el);
    }

    // Build ordered node sequence: alternating spacers for unmounted slices [prevEnd, idx) and mounted items.
    const desiredNodes: HTMLElement[] = [];
    let spacerSlot = 0;
    let prevEnd = 0;
    let evictIdx = 0;

    const pushGapSpacer = (rangeStart: number, rangeEnd: number) => {
      const count = rangeEnd - rangeStart;
      if (count <= 0) return;
      const sp = getSpacer(spacerSlot++);
      const h = spacerHeightForRange(offsets, heights, rangeStart, rangeEnd);
      const nextHeight = `${h}px`;
      if (sp.style.height !== nextHeight) sp.style.height = nextHeight;
      if (sp.hidden) sp.hidden = false;
      desiredNodes.push(sp);
    };

    for (const idx of indices) {
      pushGapSpacer(prevEnd, idx);
      const key = keys[idx]!;
      let existing = mounted.get(key);
      let previousKey = key;
      if (!existing && recycleInPlace && evictIdx < evicted.length) {
        const [oldKey, recycledEl] = evicted[evictIdx++]!;
        mounted.delete(oldKey);
        existing = recycledEl;
        previousKey = oldKey;
      }
      const el = renderItem(items[idx]!, existing, mode);
      if (previousKey !== key || el !== existing) {
        if (existing && el !== existing) unmountElement(previousKey, existing);
        mounted.set(key, el);
        elementToKey.set(el, key);
        if (el !== existing) resizeObserver?.observe(el);
      }
      desiredNodes.push(el);
      prevEnd = idx + 1;
    }
    for (let i = evictIdx; i < evicted.length; i++) {
      const [oldKey, leftoverEl] = evicted[i]!;
      unmountElement(oldKey, leftoverEl);
    }
    pushGapSpacer(prevEnd, n);

    // Hide and detach unused spacers so zero-item spacers never consume flex gaps.
    for (let s = spacerSlot; s < spacers.length; s++) {
      spacers[s]!.hidden = true;
      spacers[s]!.style.height = "0px";
      spacers[s]!.remove();
    }

    let cursor: ChildNode | null = host.firstChild;
    for (const node of desiredNodes) {
      if (node !== cursor) host.insertBefore(node, cursor);
      else cursor = cursor.nextSibling;
    }
    while (cursor) {
      const next = cursor.nextSibling;
      cursor.remove();
      cursor = next;
    }
    return true;
  };

  const onScroll = () => {
    if (disposed || !virtualized) return;
    const remaining = remainingScroll(scrollPort);
    pinnedToEnd = remaining <= FOLLOW_DISTANCE;
    if (reconcile(false) && pinnedToEnd) {
      // A layout read during the window swap can clamp the browser's offset.
      const drift = remainingScroll(scrollPort) - remaining;
      if (Math.abs(drift) >= 1) scrollPort.scrollTop += drift;
    }
  };

  scrollPort.addEventListener("scroll", onScroll, {
    passive: true,
    signal: lifetime.signal,
  });

  host.addEventListener(
    "pointerdown",
    event => {
      if (disposed) return;
      pointerDownKey = findContainingKey(event.target as Node | null);
    },
    { passive: true, signal: lifetime.signal },
  );
  const clearPointerDown = () => {
    pointerDownKey = null;
  };
  doc.addEventListener("pointerup", clearPointerDown, { passive: true, signal: lifetime.signal });
  doc.addEventListener("pointercancel", clearPointerDown, { passive: true, signal: lifetime.signal });

  const scrollToIndex = (index: number, focus = false, alignStart = false): HTMLElement | undefined => {
    const n = items.length;
    if (n === 0) return undefined;
    const target = Math.max(0, Math.min(n - 1, index));
    if (virtualized) {
      const hostTop = getHostTopOffset();
      const itemTop = hostTop + offsets[target]!;
      const itemBottom = itemTop + heights[target]!;
      const viewportHeight =
        scrollPort.clientHeight > 0 ? scrollPort.clientHeight : FALLBACK_VIEWPORT_HEIGHT;
      if (alignStart) pinnedToEnd = false;
      if (alignStart || itemTop < scrollPort.scrollTop) {
        scrollPort.scrollTop = itemTop;
      } else if (itemBottom > scrollPort.scrollTop + viewportHeight) {
        scrollPort.scrollTop = Math.max(0, itemBottom - viewportHeight);
      }
      reconcile(false);
      // Ensure target is mounted even if scrollPort had 0 height in a headless test.
      if (!mounted.has(keys[target]!)) {
        const winStart = Math.max(0, target - 4);
        const winEnd = Math.min(n, target + 8);
        reconcile(false, [winStart, winEnd]);
      }
    }
    const el = mounted.get(keys[target]!);
    if (!virtualized && alignStart) el?.scrollIntoView({ block: "start" });
    if (el && focus) {
      const targetEl = getFocusTarget ? getFocusTarget(el) : el;
      targetEl?.focus({ preventScroll: true });
    }
    return el;
  };

  if (getFocusTarget) {
    scrollPort.addEventListener(
      "keydown",
      event => {
        if (
          disposed ||
          event.defaultPrevented ||
          event.isComposing ||
          event.keyCode === 229 ||
          event.altKey ||
          event.ctrlKey ||
          event.metaKey ||
          event.shiftKey ||
          (event.key !== "ArrowDown" && event.key !== "ArrowUp")
        ) {
          return;
        }
        const active = doc.activeElement as HTMLElement | null;
        if (!active || !host.contains(active)) return;
        const key = findContainingKey(active);
        if (!key) return;
        const el = mounted.get(key);
        if (!el || getFocusTarget(el) !== active) return;
        const idx = keyToIndex.get(key);
        if (idx === undefined) return;
        const nextIdx = event.key === "ArrowDown" ? idx + 1 : idx - 1;
        if (nextIdx < 0 || nextIdx >= items.length) return;
        event.preventDefault();
        scrollToIndex(nextIdx, true);
      },
      { signal: lifetime.signal },
    );
  }

  return {
    update(nextItems, nextMode, opts = {}) {
      if (disposed) return;
      hostTopDirty = true;
      hasReconciledVirtualized = false;
      items = nextItems;
      mode = nextMode;
      gap = getGap(nextMode);
      const frozen = Object.isFrozen(nextItems);
      let cached = frozen ? frozenKeyCache.get(nextItems) : undefined;
      if (!cached) {
        const nextKeys = new Array<string>(items.length);
        const nextMap = new Map<string, number>();
        for (let i = 0; i < items.length; i++) {
          const k = getKey(items[i]!);
          nextKeys[i] = k;
          nextMap.set(k, i);
        }
        cached = { keys: nextKeys, keyToIndex: nextMap };
        if (frozen) frozenKeyCache.set(nextItems, cached);
      }
      keys = cached.keys;
      keyToIndex = cached.keyToIndex;

      virtualized = items.length > threshold;
      if (heights.length !== items.length) {
        heights = new Float64Array(items.length);
        offsets = new Float64Array(items.length + 1);
      }
      recomputeLayout(0, ensureModeHeights(mode));

      if (!virtualized) {
        pinnedToEnd = Boolean(opts.anchorToEnd);
        reconcile(Boolean(opts.forceReRender));
        return;
      }

      if (opts.anchor && !opts.anchorToEnd) {
        pinnedToEnd = false;
        const anchorIdx = keyToIndex.get(opts.anchor.key);
        if (anchorIdx !== undefined) {
          const hostTop = getHostTopOffset();
          const targetScrollTop = Math.max(
            0,
            hostTop + offsets[anchorIdx]! - opts.anchor.offsetFromViewportTop,
          );
          scrollPort.scrollTop = targetScrollTop;
          reconcile(Boolean(opts.forceReRender));
          // Re-align precisely if hostTop shifted once spacers settled.
          const mountedAnchor = mounted.get(opts.anchor.key);
          if (
            mountedAnchor &&
            typeof scrollPort.getBoundingClientRect === "function" &&
            typeof mountedAnchor.getBoundingClientRect === "function"
          ) {
            const portRect = scrollPort.getBoundingClientRect();
            const elRect = mountedAnchor.getBoundingClientRect();
            if (portRect.height > 0) {
              const drift = elRect.top - portRect.top - opts.anchor.offsetFromViewportTop;
              if (Math.abs(drift) >= 1) {
                scrollPort.scrollTop = Math.max(0, scrollPort.scrollTop + drift);
              }
            }
          }
          return;
        }
      }

      if (opts.anchorToEnd) {
        pinnedToEnd = true;
        const tailWindow = computeWindow(true);
        reconcile(Boolean(opts.forceReRender), tailWindow);
        scrollPort.scrollTop = scrollPort.scrollHeight;
        return;
      }

      pinnedToEnd = false;
      reconcile(Boolean(opts.forceReRender));
      if (hostTopDirty) getHostTopOffset();
    },

    itemAtViewportOffset(offset) {
      return items[findIndexAtOffset(scrollPort.scrollTop + offset - getHostTopOffset())];
    },

    captureAnchor() {
      if (items.length === 0 || mounted.size === 0) return null;
      const hasRects = typeof scrollPort.getBoundingClientRect === "function";
      const portTop = hasRects ? scrollPort.getBoundingClientRect().top : 0;
      let bestIdx = Number.POSITIVE_INFINITY;
      let best: VirtualListAnchor | null = null;
      for (const [key, el] of mounted) {
        const idx = keyToIndex.get(key);
        if (idx === undefined || idx >= bestIdx) continue;
        if (hasRects && typeof el.getBoundingClientRect === "function") {
          const rect = el.getBoundingClientRect();
          if (rect.height > 0 && rect.bottom <= portTop) continue;
          bestIdx = idx;
          best = { key, offsetFromViewportTop: rect.top - portTop };
        } else {
          if (offsets[idx]! + heights[idx]! <= scrollPort.scrollTop) continue;
          bestIdx = idx;
          best = { key, offsetFromViewportTop: offsets[idx]! - scrollPort.scrollTop };
        }
      }
      return best;
    },

    scrollToIndex,

    scrollToKey(key, align = "nearest") {
      const idx = keyToIndex.get(key);
      if (idx === undefined) return undefined;
      return scrollToIndex(idx, false, align === "start");
    },

    measureKey(key, height) {
      applyMeasuredBatch([[key, height]]);
    },

    getMountedCount() {
      return mounted.size;
    },

    getMountedElement(key) {
      return mounted.get(key);
    },

    getTotalHeight() {
      return totalHeight;
    },

    isVirtualized() {
      return virtualized;
    },

    isPinnedToEnd() {
      return pinnedToEnd;
    },

    clearMeasurements(targetMode) {
      if (targetMode !== undefined) heightsByMode.delete(targetMode);
      else heightsByMode.clear();
    },

    dispose() {
      if (disposed) return;
      disposed = true;
      lifetime.abort();
      resizeObserver?.disconnect();
      for (const [key, el] of mounted) {
        el.remove();
        onUnmountItem?.(key, el);
      }
      mounted.clear();
      for (const sp of spacers) sp.remove();
      spacers.length = 0;
    },
  };
}
