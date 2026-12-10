export interface VirtualListAnchor {
  key: string;
  offsetFromViewportTop: number;
}

export interface VirtualListUpdateOptions {
  anchorToEnd?: boolean;
  anchor?: VirtualListAnchor | null;
  disableVirtualization?: boolean;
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
}

export interface VirtualListController<T, M extends string = string> {
  update: (items: readonly T[], mode: M, options?: VirtualListUpdateOptions) => void;
  captureAnchor: () => VirtualListAnchor | null;
  scrollToIndex: (index: number, focus?: boolean) => HTMLElement | undefined;
  scrollToKey: (key: string, focus?: boolean) => HTMLElement | undefined;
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
  } = options;

  const lifetime = new AbortController();
  const heightsByMode = new Map<M, Map<string, number>>();
  const mounted = new Map<string, HTMLElement>();
  const elementToKey = new WeakMap<Element, string>();
  const spacers: HTMLElement[] = [];

  let items: readonly T[] = [];
  let keys: string[] = [];
  let keyToIndex = new Map<string, number>();
  let mode: M = "" as M;
  let gap = 0;
  let heights = new Float64Array(0);
  let offsets = new Float64Array(0);
  let totalHeight = 0;
  let virtualized = false;
  let disableVirtualization = false;
  let windowStart = 0;
  let windowEnd = 0;
  let pinnedToEnd = false;
  let pointerDownKey: string | null = null;
  let scrollFrame: number | undefined;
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

  const recomputeLayout = () => {
    const n = items.length;
    if (heights.length !== n) heights = new Float64Array(n);
    if (offsets.length !== n + 1) offsets = new Float64Array(n + 1);
    const modeHeights = ensureModeHeights(mode);
    let y = 0;
    for (let i = 0; i < n; i++) {
      offsets[i] = y;
      const key = keys[i]!;
      const h = modeHeights.get(key) ?? Math.max(1, estimateHeight(items[i]!, mode));
      heights[i] = h;
      y += h + (i + 1 < n ? gap : 0);
    }
    offsets[n] = y;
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
    const firstChild = host.firstElementChild as HTMLElement | null;
    if (
      firstChild &&
      typeof scrollPort.getBoundingClientRect === "function" &&
      typeof firstChild.getBoundingClientRect === "function"
    ) {
      const portRect = scrollPort.getBoundingClientRect();
      const firstRect = firstChild.getBoundingClientRect();
      if (portRect.height > 0 || firstRect.top !== 0 || portRect.top !== 0) {
        return Math.max(0, firstRect.top - portRect.top + scrollPort.scrollTop);
      }
    }
    return 0;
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

  const collectPinnedIndices = (): Set<number> => {
    const pinned = new Set<number>();
    const pinKey = (key: string | null) => {
      if (!key) return;
      const idx = keyToIndex.get(key);
      if (idx !== undefined) pinned.add(idx);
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
    return pinned;
  };

  let resizeObserver: ResizeObserver | undefined;
  const applyMeasuredBatch = (changes: ReadonlyArray<readonly [string, number]>) => {
    if (disposed || changes.length === 0) return;
    const modeHeights = ensureModeHeights(mode);
    const hasScrollMetrics = scrollPort.scrollHeight > 0 || scrollPort.clientHeight > 0;
    const nearBottom =
      pinnedToEnd ||
      (hasScrollMetrics &&
        scrollPort.scrollHeight - scrollPort.scrollTop - scrollPort.clientHeight <= 160);
    const hostTop = nearBottom ? 0 : getHostTopOffset();
    const relScrollTop = nearBottom ? 0 : Math.max(0, scrollPort.scrollTop - hostTop);
    const firstVisible = nearBottom ? 0 : findIndexAtOffset(relScrollTop);

    let changed = false;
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
      changed = true;
    }
    if (!changed) return;

    recomputeLayout();

    if (virtualized) {
      if (nearBottom) {
        reconcile(false, computeWindow(true));
        scrollPort.scrollTop = scrollPort.scrollHeight;
      } else {
        reconcile(false);
        if (aboveDelta !== 0) {
          scrollPort.scrollTop = Math.max(0, scrollPort.scrollTop + aboveDelta);
        }
      }
    }
  };

  if (typeof ResizeObserver !== "undefined") {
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
    el.remove();
    mounted.delete(key);
    onUnmountItem?.(key, el);
  };

  const computeWindow = (anchorToEnd: boolean): [number, number] => {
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
    const hostTop = getHostTopOffset();
    const relTop = Math.max(0, scrollPort.scrollTop - hostTop);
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
      for (const sp of spacers) {
        sp.hidden = true;
        sp.remove();
      }
      const keep = new Set<string>();
      for (let i = 0; i < n; i++) keep.add(keys[i]!);
      for (const [key, el] of mounted) {
        if (!keep.has(key)) unmountElement(key, el);
      }
      let cursor: ChildNode | null = host.firstChild;
      for (let i = 0; i < n; i++) {
        const key = keys[i]!;
        const existing = mounted.get(key);
        const el =
          existing && !forceReRender
            ? renderItem(items[i]!, existing, mode)
            : renderItem(items[i]!, existing, mode);
        if (el !== existing) {
          if (existing) resizeObserver?.unobserve(existing);
          mounted.set(key, el);
          elementToKey.set(el, key);
          resizeObserver?.observe(el);
        }
        if (el !== cursor) host.insertBefore(el, cursor);
        else cursor = cursor.nextSibling;
      }
      windowStart = 0;
      windowEnd = n;
      return;
    }

    const [start, end] = explicitWindow ?? computeWindow(false);
    windowStart = start;
    windowEnd = end;

    const pinned = collectPinnedIndices();
    const indices: number[] = [];
    for (const idx of pinned) {
      if (idx < start) indices.push(idx);
    }
    indices.sort((a, b) => a - b);
    for (let i = start; i < end; i++) indices.push(i);
    const afterPinned: number[] = [];
    for (const idx of pinned) {
      if (idx >= end) afterPinned.push(idx);
    }
    afterPinned.sort((a, b) => a - b);
    for (const idx of afterPinned) indices.push(idx);

    const desiredKeys = new Set<string>();
    for (const idx of indices) desiredKeys.add(keys[idx]!);
    for (const [key, el] of mounted) {
      if (!desiredKeys.has(key)) unmountElement(key, el);
    }

    // Build ordered node sequence: alternating spacers for unmounted slices [prevEnd, idx) and mounted items.
    const desiredNodes: HTMLElement[] = [];
    let spacerSlot = 0;
    let prevEnd = 0;

    const pushGapSpacer = (rangeStart: number, rangeEnd: number) => {
      const count = rangeEnd - rangeStart;
      if (count <= 0) return;
      const sp = getSpacer(spacerSlot++);
      const h = spacerHeightForRange(offsets, heights, rangeStart, rangeEnd);
      sp.style.height = `${h}px`;
      sp.hidden = false;
      desiredNodes.push(sp);
    };

    for (const idx of indices) {
      pushGapSpacer(prevEnd, idx);
      const key = keys[idx]!;
      const existing = mounted.get(key);
      const el = renderItem(items[idx]!, existing, mode);
      if (el !== existing) {
        if (existing) resizeObserver?.unobserve(existing);
        mounted.set(key, el);
        elementToKey.set(el, key);
        resizeObserver?.observe(el);
      }
      desiredNodes.push(el);
      prevEnd = idx + 1;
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
  };

  const onScroll = () => {
    if (disposed) return;
    if (scrollPort.scrollHeight - scrollPort.scrollTop - scrollPort.clientHeight > 160) {
      pinnedToEnd = false;
    }
    if (!virtualized) return;
    const raf =
      typeof requestAnimationFrame === "function" ? requestAnimationFrame : undefined;
    if (!raf) {
      reconcile(false);
      return;
    }
    if (scrollFrame !== undefined) return;
    scrollFrame = raf(() => {
      scrollFrame = undefined;
      if (!disposed && virtualized) reconcile(false);
    });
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

  const scrollToIndex = (index: number, focus = false): HTMLElement | undefined => {
    const n = items.length;
    if (n === 0) return undefined;
    const target = Math.max(0, Math.min(n - 1, index));
    if (virtualized) {
      const hostTop = getHostTopOffset();
      const itemTop = hostTop + offsets[target]!;
      const itemBottom = itemTop + heights[target]!;
      const viewportHeight =
        scrollPort.clientHeight > 0 ? scrollPort.clientHeight : FALLBACK_VIEWPORT_HEIGHT;
      if (itemTop < scrollPort.scrollTop) {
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
      items = nextItems;
      mode = nextMode;
      gap = getGap(nextMode);
      disableVirtualization = Boolean(opts.disableVirtualization);
      keys = new Array<string>(items.length);
      keyToIndex = new Map<string, number>();
      for (let i = 0; i < items.length; i++) {
        const k = getKey(items[i]!);
        keys[i] = k;
        keyToIndex.set(k, i);
      }

      const shouldVirtualize = !disableVirtualization && items.length > threshold;
      virtualized = shouldVirtualize;
      recomputeLayout();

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

    scrollToKey(key, focus = false) {
      const idx = keyToIndex.get(key);
      if (idx === undefined) return undefined;
      return scrollToIndex(idx, focus);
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
      if (scrollFrame !== undefined && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(scrollFrame);
        scrollFrame = undefined;
      }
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
