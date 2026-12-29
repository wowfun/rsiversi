export interface VirtualListAnchor {
  key: string;
  offsetFromViewportTop: number;
}

export interface VirtualListUpdateOptions {
  anchorToEnd?: boolean;
  anchor?: VirtualListAnchor | null;
}

type VirtualListOptions<T, M extends string> = {
  doc: Document;
  scrollPort: HTMLElement;
  insetBottom?: () => number;
  host: HTMLElement;
  spacerTag?: "div" | "li";
  getKey: (item: T) => string;
  renderItem: (item: T, existing: HTMLElement | undefined, mode: M) => HTMLElement;
  keyCache?: WeakMap<readonly T[], { keys: string[]; keyToIndex: Map<string, number> }>;
  getGap?: (mode: M) => number;
  threshold?: number | ((mode: M) => number);
  overscanPx?: number | ((mode: M) => number);
  getFocusTarget?: (el: HTMLElement) => HTMLElement | null;
  onUnmountItem?: (key: string, el: HTMLElement) => void;
  onEndPositioned?: (top: number) => void;
  shouldObserveResize?: (el: HTMLElement, mode: M) => boolean;
} & (
  | {fixedHeight: (mode: M) => number; estimateHeight?: never}
  | {estimateHeight: (item: T, mode: M) => number; fixedHeight?: never}
);

export interface VirtualListController<T, M extends string = string> {
  update: (items: readonly T[], mode: M, options?: VirtualListUpdateOptions) => void;
  itemAtViewportOffset: (offset: number) => T | undefined;
  captureAnchor: () => VirtualListAnchor | null;
  restoreMountedAnchor: (anchor: VirtualListAnchor) => void;
  scrollToIndex: (index: number, focus?: boolean) => HTMLElement | undefined;
  scrollToKey: (key: string, align?: "start" | "nearest") => HTMLElement | undefined;
  getMountedCount: () => number;
  getMountedElement: (key: string) => HTMLElement | undefined;
  getTotalHeight: () => number;
  isVirtualized: () => boolean;
  isPinnedToEnd: () => boolean;
  observeExpansion: (el: HTMLElement) => void;
  clearMeasurements: (mode?: M) => void;
  dispose: () => void;
}

const DEFAULT_THRESHOLD = 160;
const DEFAULT_OVERSCAN_PX = 600;
const FALLBACK_VIEWPORT_HEIGHT = 900;

const FOLLOW_DISTANCE = 25;

function listEnd(port: HTMLElement): number {
  return Math.max(0, port.scrollHeight - port.clientHeight);
}

/** Return the end the reader is following, or -1 when they move away. */
export function followedListEnd(port: HTMLElement, previousEnd = -1): number {
  const top = port.scrollTop;
  if (previousEnd >= 0 && Math.abs(top - previousEnd) <= FOLLOW_DISTANCE) return previousEnd;
  const end = listEnd(port);
  return end - top <= FOLLOW_DISTANCE ? end : -1;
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
    shouldObserveResize,
    fixedHeight,
    keyCache,
  } = options;

  const lifetime = new AbortController();
  const heightsByMode = new Map<M, Map<string, number>>();
  const modeLayouts = new Map<
    M,
    {
      items: readonly T[];
      gap: number;
      heights: number[];
      offsets: number[];
      totalHeight: number;
    }
  >();
  const mounted = new Map<string, HTMLElement>();
  const elementToKey = new WeakMap<Element, string>();
  const observedElements = new WeakSet<Element>();
  const frozenKeyCache = keyCache ?? new WeakMap<readonly T[], { keys: string[]; keyToIndex: Map<string, number> }>();
  const spacers: HTMLElement[] = [];

  let items: readonly T[] = [];
  let keys: string[] = [];
  let keyToIndex = new Map<string, number>();
  let mode: M = "" as M;
  let gap = 0;
  let uniformHeight = 0;
  let heights: number[] = [];
  let offsets = [0];
  let totalHeight = 0;
  let observedViewportHeight = 0;
  let virtualized = false;
  let windowStart = 0;
  let windowEnd = 0;
  const noPins: readonly number[] = [];
  let lastPinned = noPins;
  let cachedHostTopOffset = 0;
  let hostTopDirty = true;
  let pinnedToEnd = false;
  let lastAnchoredScrollTop = -1;
  function positionEnd() {
    scrollPort.scrollTop = scrollPort.scrollHeight;
    lastAnchoredScrollTop = scrollPort.scrollTop;
    options.onEndPositioned?.(lastAnchoredScrollTop);
  }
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

  const rowTop = (i: number) => uniformHeight ? i * (uniformHeight + gap) : offsets[i]!;
  const rowHeight = (i: number) => uniformHeight || heights[i]!;
  const rowBottom = (i: number) => rowTop(i) + rowHeight(i);

  const recomputeLayout = (first: number, measurements?: Map<string, number>) => {
    const n = items.length;
    let y = offsets[first]!;
    for (let i = first; i < n; i++) {
      if (measurements) {
        const measured = measurements.size ? measurements.get(keys[i]!) : undefined;
        heights[i] = measured ?? Math.max(1, estimateHeight!(items[i]!, mode));
      }
      y += heights[i]! + (i + 1 < n ? gap : 0);
      offsets[i + 1] = y;
    }
    totalHeight = y;
    const saved = modeLayouts.get(mode);
    if (saved) saved.totalHeight = y;
  };

  const findIndexAtOffset = (y: number): number => {
    const n = items.length;
    if (n === 0 || y <= 0) return 0;
    if (y >= totalHeight) return n - 1;
    // An offset in a gap belongs to the following row.
    if (uniformHeight) return Math.floor((y + gap) / (uniformHeight + gap));
    let lo = 0;
    let hi = n - 1;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (rowBottom(mid) <= y) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  };

  const getHostTopOffset = (): number => {
    if (!hostTopDirty) return cachedHostTopOffset;
    const rect = host.getBoundingClientRect();
    // A display:contents host has no box of its own.
    const target = rect.width || rect.height ? rect : host.firstElementChild?.getBoundingClientRect();
    if (target && (target.width || target.height)) {
      const port = scrollPort.getBoundingClientRect();
      if (port.width || port.height) {
        cachedHostTopOffset = Math.max(0, target.top - port.top + scrollPort.scrollTop);
        hostTopDirty = false;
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
    const activeEl = doc.activeElement;
    const hasFocusCandidate = Boolean(activeEl && activeEl !== doc.body && activeEl !== scrollPort);
    const sel = doc.getSelection();
    const hasSelection = Boolean(sel && !sel.isCollapsed && sel.rangeCount > 0);
    if (!pointerDownKey && !hasFocusCandidate && !hasSelection) return noPins;
    let pinned: number[] | undefined;
    const pinKey = (key: string | null) => {
      if (!key) return;
      const idx = keyToIndex.get(key);
      if (idx === undefined) return;
      if (!pinned) pinned = [idx];
      else if (!pinned.includes(idx)) pinned.push(idx);
    };
    pinKey(pointerDownKey);
    if (hasFocusCandidate && host.contains(activeEl)) {
      pinKey(findContainingKey(activeEl));
    }
    if (hasSelection) {
      const range = sel!.getRangeAt(0);
      pinKey(findContainingKey(range.startContainer));
      pinKey(findContainingKey(range.endContainer));
    }
    return pinned?.sort((a, b) => a - b) ?? noPins;
  };

  const getViewportHeight = (): number =>
    observedViewportHeight > 0
      ? observedViewportHeight
      : scrollPort.clientHeight > 0
        ? scrollPort.clientHeight
        : FALLBACK_VIEWPORT_HEIGHT;

  let portResizeObserver: ResizeObserver | undefined;
  if (typeof doc.defaultView?.ResizeObserver === "function") {
    portResizeObserver = new doc.defaultView.ResizeObserver(entries => {
      if (disposed) return;
      for (const entry of entries) {
        const h = entry.contentRect?.height ?? 0;
        if (h > 0) observedViewportHeight = h;
      }
    });
    portResizeObserver.observe(scrollPort);
  }

  let resizeObserver: ResizeObserver | undefined;
  if (!fixedHeight) {
    resizeObserver = new doc.defaultView!.ResizeObserver(entries => {
      if (disposed) return;
      const modeHeights = ensureModeHeights(mode);
      const nearBottom = virtualized && followedListEnd(scrollPort, pinnedToEnd ? lastAnchoredScrollTop : -1) >= 0;
      const keepRow = virtualized && !nearBottom;
      const hostTop = keepRow ? getHostTopOffset() : 0;
      const firstVisible = keepRow ? findIndexAtOffset(scrollPort.scrollTop - hostTop) : 0;

      let firstChanged = items.length;
      let aboveDelta = 0;
      for (const entry of entries) {
        const key = elementToKey.get(entry.target);
        if (!key) continue;
        const measured = entry.borderBoxSize[0]!.blockSize;
        if (measured <= 0) continue;
        const idx = keyToIndex.get(key);
        if (idx === undefined) continue;
        const prev = heights[idx]!;
        if (Math.abs(measured - prev) < 0.5) continue;
        if (idx < firstVisible) aboveDelta += measured - prev;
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
          positionEnd();
        } else {
          // A correction larger than the overscan must not evict its own anchor.
          const correctedTop = Math.max(0, scrollPort.scrollTop + aboveDelta);
          reconcile(false, computeWindow(false, Math.max(0, correctedTop - hostTop)));
          if (aboveDelta !== 0) scrollPort.scrollTop = correctedTop;
        }
      }
    });
  }

  const syncObservation = (el: HTMLElement) => {
    if (!resizeObserver) return;
    const want = !shouldObserveResize || shouldObserveResize(el, mode);
    if (want) {
      if (!observedElements.has(el)) {
        observedElements.add(el);
        resizeObserver.observe(el);
      }
    } else if (observedElements.has(el)) {
      observedElements.delete(el);
      resizeObserver.unobserve(el);
    }
  };

  const unmountElement = (key: string, el: HTMLElement, skipDomRemove = false) => {
    if (observedElements.has(el)) {
      observedElements.delete(el);
      resizeObserver?.unobserve(el);
    }
    elementToKey.delete(el);
    if (!skipDomRemove) el.remove();
    mounted.delete(key);
    onUnmountItem?.(key, el);
  };

  const computeWindow = (anchorToEnd: boolean, top?: number): [number, number] => {
    const n = items.length;
    if (n === 0) return [0, 0];
    const viewportHeight = getViewportHeight();
    const currentOverscan = typeof overscanPx === "function" ? overscanPx(mode) : overscanPx;
    if (anchorToEnd) {
      const targetSpan = viewportHeight + currentOverscan;
      let start = n - 1;
      let acc = rowHeight(start);
      while (start > 0 && acc < targetSpan) {
        start--;
        acc += rowHeight(start) + gap;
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

  const reconcile = (refreshRows: boolean, explicitWindow?: [number, number], modeSwitched = false) => {
    const batchSwap =
      modeSwitched &&
      typeof host.replaceChildren === "function" &&
      (!doc.activeElement || !host.contains(doc.activeElement));
    const n = items.length;
    if (!virtualized) {
      lastPinned = noPins;
      for (const sp of spacers) {
        sp.hidden = true;
        if (!batchSwap) sp.remove();
      }
      for (const [key, el] of mounted) {
        if (!keyToIndex.has(key)) unmountElement(key, el, batchSwap);
      }
      if (batchSwap) {
        const nextNodes = new Array<HTMLElement>(n);
        for (let i = 0; i < n; i++) {
          const key = keys[i]!;
          const existing = mounted.get(key);
          const el = renderItem(items[i]!, existing, mode);
          if (el !== existing) {
            if (existing) unmountElement(key, existing, true);
            mounted.set(key, el);
            elementToKey.set(el, key);
          }
          syncObservation(el);
          nextNodes[i] = el;
        }
        host.replaceChildren(...nextNodes);
        return false;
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
        }
        syncObservation(el);
        if (el !== cursor) host.insertBefore(el, cursor);
        else cursor = cursor.nextSibling;
      }
      return false;
    }

    const [start, end] = explicitWindow ?? computeWindow(false);
    // A batch swap detaches the old selection. Pointer capture can still
    // span the switch, and a focused row already prevents a batch swap.
    const pinned = !pointerDownKey && (batchSwap || !mounted.size) ? noPins : collectPinnedIndices();
    if (
      !refreshRows &&
      !explicitWindow &&
      start === windowStart &&
      end === windowEnd &&
      (pinned === lastPinned || (pinned.length === lastPinned.length && pinned.every((idx, i) => idx === lastPinned[i])))
    ) {
      return false;
    }
    windowStart = start;
    windowEnd = end;
    lastPinned = pinned;
    const indices: number[] = [];
    for (const idx of pinned) {
      if (idx < start) indices.push(idx);
    }
    for (let i = start; i < end; i++) indices.push(i);
    for (const idx of pinned) {
      if (idx >= end) indices.push(idx);
    }

    const recycleInPlace = fixedHeight && pinned.length === 0;
    const evicted: Array<[string, HTMLElement]> = [];
    for (const [key, el] of mounted) {
      const idx = keyToIndex.get(key);
      if (idx !== undefined && ((idx >= start && idx < end) || pinned.includes(idx))) continue;
      if (recycleInPlace) evicted.push([key, el]);
      else unmountElement(key, el, batchSwap);
    }

    // Build ordered node sequence: alternating spacers for unmounted slices [prevEnd, idx) and mounted items.
    const desiredNodes: HTMLElement[] = [];
    let spacerSlot = 0;
    let prevEnd = 0;
    let evictIdx = 0;

    const pushGapSpacer = (rangeStart: number, rangeEnd: number) => {
      if (rangeStart === rangeEnd) return;
      const sp = getSpacer(spacerSlot++);
      const h = rowBottom(rangeEnd - 1) - rowTop(rangeStart);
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
      const el = existing && previousKey === key && !refreshRows
        ? existing
        : renderItem(items[idx]!, existing, mode);
      if (previousKey !== key || el !== existing) {
        if (existing && el !== existing) unmountElement(previousKey, existing);
        mounted.set(key, el);
        elementToKey.set(el, key);
      }
      if (resizeObserver) syncObservation(el);
      desiredNodes.push(el);
      prevEnd = idx + 1;
    }
    for (let i = evictIdx; i < evicted.length; i++) {
      const [oldKey, leftoverEl] = evicted[i]!;
      unmountElement(oldKey, leftoverEl, batchSwap);
    }
    pushGapSpacer(prevEnd, n);

    // Hide and detach unused spacers so zero-item spacers never consume flex gaps.
    for (let s = spacerSlot; s < spacers.length; s++) {
      spacers[s]!.hidden = true;
      spacers[s]!.style.height = "0px";
      if (!batchSwap) spacers[s]!.remove();
    }

    if (batchSwap) {
      host.replaceChildren(...desiredNodes);
      return true;
    }

    const canMoveBefore = typeof (host as HTMLElement & { moveBefore?: unknown }).moveBefore === "function";
    let cursor: ChildNode | null = host.firstChild;
    for (const node of desiredNodes) {
      if (node !== cursor) {
        if (canMoveBefore && node.isConnected && host.isConnected) host.moveBefore(node, cursor);
        else host.insertBefore(node, cursor);
      } else {
        cursor = cursor.nextSibling;
      }
    }
    while (cursor) {
      const next = cursor.nextSibling;
      cursor.remove();
      cursor = next;
    }
    return true;
  };

  const onScroll = () => {
    if (disposed || !virtualized || host.hidden) return;
    const top = scrollPort.scrollTop;
    if (pinnedToEnd && lastAnchoredScrollTop >= 0) {
      const movement = Math.abs(top - lastAnchoredScrollTop);
      if (movement < 1) return;
      if (movement <= FOLLOW_DISTANCE) {
        // A small movement can reveal another row while the tail is growing.
        reconcile(false);
        return;
      }
    }
    lastAnchoredScrollTop = -1;
    if (fixedHeight) {
      const remaining = cachedHostTopOffset + totalHeight - top - getViewportHeight();
      pinnedToEnd = remaining <= FOLLOW_DISTANCE;
      reconcile(false);
      return;
    }
    const end = listEnd(scrollPort);
    const remaining = end - top;
    pinnedToEnd = remaining <= FOLLOW_DISTANCE;
    if (pinnedToEnd) lastAnchoredScrollTop = end;
    if (reconcile(false) && pinnedToEnd) {
      // A layout read during the window swap can clamp the browser's offset.
      lastAnchoredScrollTop = listEnd(scrollPort);
      const target = lastAnchoredScrollTop - remaining;
      if (Math.abs(scrollPort.scrollTop - target) >= 1) scrollPort.scrollTop = target;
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
      lastAnchoredScrollTop = -1;
      const hostTop = getHostTopOffset();
      const itemTop = hostTop + rowTop(target);
      const itemBottom = itemTop + rowHeight(target);
      const viewportHeight = getViewportHeight() - (options.insetBottom?.() ?? 0);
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

  function restoreMountedAnchor(anchor: VirtualListAnchor) {
    const row = mounted.get(anchor.key);
    if (!row) return;
    hostTopDirty = true;
    const offset = row.getBoundingClientRect().top - scrollPort.getBoundingClientRect().top;
    scrollPort.scrollTop += offset - anchor.offsetFromViewportTop;
  }

  return {
    restoreMountedAnchor,
    update(nextItems, nextMode, opts = {}) {
      if (disposed) return;
      hostTopDirty = true;
      const nextGap = getGap(nextMode);
      const frozen = Object.isFrozen(nextItems);
      const cached = frozen && frozenKeyCache.get(nextItems);
      let shared = 0;
      if (cached) {
        if (nextItems === items) shared = items.length;
        keys = cached.keys;
        keyToIndex = cached.keyToIndex;
      } else {
        if (frozen && frozenKeyCache.has(items)) {
          const common = Math.min(nextItems.length, items.length);
          while (shared < common && items[shared] === nextItems[shared]) shared++;
        }
        // Transfer the old index only when retiring its suffix touches fewer
        // keys than rebuilding the retained prefix.
        if (shared > keys.length - shared) {
          frozenKeyCache.delete(items);
          for (let i = shared; i < keys.length; i++) keyToIndex.delete(keys[i]!);
          keys.length = nextItems.length;
        } else {
          shared = 0;
          keys = new Array<string>(nextItems.length);
          keyToIndex = new Map();
        }
        for (let i = shared; i < nextItems.length; i++) {
          const k = getKey(nextItems[i]!);
          keys[i] = k;
          keyToIndex.set(k, i);
        }
        if (frozen) frozenKeyCache.set(nextItems, {keys,keyToIndex});
      }
      // The previous last row can gain or lose a trailing gap.
      const prevMode = mode;
      const modeSwitched = prevMode !== "" && prevMode !== nextMode;
      const start = mode === nextMode && gap === nextGap && heightsByMode.has(mode)
        ? Math.max(0, shared - 1) : 0;
      items = nextItems;
      mode = nextMode;
      gap = nextGap;

      const activeThreshold = typeof threshold === "function" ? threshold(mode) : threshold;
      virtualized = items.length > activeThreshold;
      if (Boolean(host.dataset?.virtualized) !== virtualized && host.dataset) {
        if (virtualized) host.dataset.virtualized = "true";
        else delete host.dataset.virtualized;
      }
      if (fixedHeight) {
        uniformHeight = fixedHeight(mode);
        totalHeight = items.length ? rowBottom(items.length - 1) : 0;
        if (host.style) {
          const nextHostHeight = virtualized ? `${totalHeight}px` : "";
          if (host.style.height !== nextHostHeight) host.style.height = nextHostHeight;
        }
      } else {
        let layout = modeLayouts.get(mode);
        if (layout && frozen && layout.items === items && layout.gap === gap) {
          heights = layout.heights;
          offsets = layout.offsets;
          totalHeight = layout.totalHeight;
        } else {
          if (!layout) {
            layout = { items, gap, heights: [], offsets: [0], totalHeight: 0 };
            modeLayouts.set(mode, layout);
          } else {
            layout.items = items;
            layout.gap = gap;
          }
          heights = layout.heights;
          offsets = layout.offsets;
          if (heights.length > items.length) {
            heights.length = items.length;
            offsets.length = items.length + 1;
          }
          recomputeLayout(start, ensureModeHeights(mode));
        }
      }

      if (!virtualized) {
        lastAnchoredScrollTop = -1;
        pinnedToEnd = Boolean(opts.anchorToEnd);
        reconcile(true, undefined, modeSwitched);
        if (opts.anchor && !pinnedToEnd) restoreMountedAnchor(opts.anchor);
        return;
      }

      if (opts.anchor && !opts.anchorToEnd) {
        lastAnchoredScrollTop = -1;
        pinnedToEnd = false;
        const anchorIdx = keyToIndex.get(opts.anchor.key);
        if (anchorIdx !== undefined) {
          const clampMax = (y: number) =>
            scrollPort.clientHeight > 0
              ? Math.min(y, Math.max(0, totalHeight + (options.insetBottom?.() ?? 0) - scrollPort.clientHeight))
              : y;
          let target = clampMax(rowTop(anchorIdx) - opts.anchor.offsetFromViewportTop);
          let anchorWindow = computeWindow(false, Math.max(0, target));
          reconcile(true, anchorWindow, modeSwitched);
          if (!fixedHeight && mode === prevMode) {
            const modeHeights = ensureModeHeights(mode);
            for (let pass = 0; pass < 2; pass++) {
              let firstChanged = items.length;
              for (const [key, el] of mounted) {
                const idx = keyToIndex.get(key);
                if (idx === undefined) continue;
                const measured = el.getBoundingClientRect().height;
                if (measured <= 0 || Math.abs(measured - heights[idx]!) < 0.5) continue;
                modeHeights.set(key, measured);
                heights[idx] = measured;
                firstChanged = Math.min(firstChanged, idx);
              }
              if (firstChanged === items.length) break;
              recomputeLayout(firstChanged);
              target = clampMax(rowTop(anchorIdx) - opts.anchor.offsetFromViewportTop);
              anchorWindow = pass === 0 ? computeWindow(false, Math.max(0, target)) : anchorWindow;
              reconcile(false, anchorWindow);
            }
          }
          scrollPort.scrollTop = Math.max(0, getHostTopOffset() + target);
          if (!fixedHeight && mode === prevMode) restoreMountedAnchor(opts.anchor);
          return;
        }
      }

      if (opts.anchorToEnd) {
        pinnedToEnd = true;
        const tailWindow = computeWindow(true);
        reconcile(true, tailWindow, modeSwitched);
        positionEnd();
        return;
      }

      lastAnchoredScrollTop = -1;
      pinnedToEnd = false;
      reconcile(true, undefined, modeSwitched);
      if (hostTopDirty) getHostTopOffset();
    },

    itemAtViewportOffset(offset) {
      return items[findIndexAtOffset(scrollPort.scrollTop + offset - getHostTopOffset())];
    },

    captureAnchor() {
      const rows = host.children;
      if (!rows.length) return null;
      const port = scrollPort.getBoundingClientRect();
      let low = 0;
      let high = rows.length;
      while (low < high) {
        const mid = (low + high) >>> 1;
        if (rows[mid]!.getBoundingClientRect().bottom > port.top) high = mid;
        else low = mid + 1;
      }
      // A spacer can precede the next mounted row.
      for (let i = low; i < rows.length; i++) {
        const row = rows[i]!;
        const key = elementToKey.get(row);
        if (key === undefined) continue;
        const rect = row.getBoundingClientRect();
        if (rect.top >= port.bottom) return null;
        return { key, offsetFromViewportTop: rect.top - port.top };
      }
      return null;
    },

    scrollToIndex,

    scrollToKey(key, align = "nearest") {
      const idx = keyToIndex.get(key);
      if (idx === undefined) return undefined;
      return scrollToIndex(idx, false, align === "start");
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

    observeExpansion(el) {
      // An explicit expansion should leave its trigger in view.
      pinnedToEnd = false;
      lastAnchoredScrollTop = -1;
      if (resizeObserver && !observedElements.has(el)) {
        observedElements.add(el);
        resizeObserver.observe(el);
      }
    },

    clearMeasurements(targetMode) {
      if (targetMode !== undefined) {
        heightsByMode.delete(targetMode);
        modeLayouts.delete(targetMode);
      } else {
        heightsByMode.clear();
        modeLayouts.clear();
      }
    },

    dispose() {
      if (disposed) return;
      disposed = true;
      lifetime.abort();
      portResizeObserver?.disconnect();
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
