import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { attentionDisplay, type AttentionStore } from "../models/attention-store.ts";
import type { SessionSummaryItem } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

const name = "sidebar.session.row.hover";

let compactTimeCacheLocale = "";
let compactTimeCacheNowMin = -1;
let compactTimeCachedNowLabel = "";
const compactTimeCache = new Map<number, string>();

export function formatCompactRelativeTime(timestampMs: number, nowMs?: number): string {
  const effectiveNow = nowMs ?? Date.now();
  const useCache = nowMs === undefined;
  let tsMin = 0;
  if (useCache) {
    const loc = localeStore.getSnapshot();
    const nowMin = Math.floor(effectiveNow / 60_000);
    if (loc !== compactTimeCacheLocale || nowMin !== compactTimeCacheNowMin) {
      compactTimeCacheLocale = loc;
      compactTimeCacheNowMin = nowMin;
      compactTimeCachedNowLabel = t("nav.time.now");
      compactTimeCache.clear();
    }
    if (effectiveNow - timestampMs < 60_000) return compactTimeCachedNowLabel;
    tsMin = Math.floor(timestampMs / 60_000);
    if (nowMin - tsMin >= 2) {
      const hit = compactTimeCache.get(tsMin);
      if (hit !== undefined) return hit;
    }
  }
  const diffSec = Math.max(0, Math.floor((effectiveNow - timestampMs) / 1000));
  let formatted: string;
  if (diffSec < 60) formatted = t("nav.time.now");
  else if (diffSec < 3600) formatted = t("nav.time.minutes", { n: Math.floor(diffSec / 60) });
  else if (diffSec < 86_400) formatted = t("nav.time.hours", { n: Math.floor(diffSec / 3600) });
  else if (diffSec < 2_592_000) formatted = t("nav.time.days", { n: Math.floor(diffSec / 86_400) });
  else if (diffSec < 31_536_000) formatted = t("nav.time.months", { n: Math.floor(diffSec / 2_592_000) });
  else formatted = t("nav.time.years", { n: Math.floor(diffSec / 31_536_000) });
  if (useCache && compactTimeCacheNowMin - tsMin >= 2) {
    if (compactTimeCache.size >= 4096) compactTimeCache.clear();
    compactTimeCache.set(tsMin, formatted);
  }
  return formatted;
}

export function formatHoverRelativeTime(timestampMs: number, nowMs = Date.now()): string {
  const diffSec = Math.max(0, Math.floor((nowMs - timestampMs) / 1000));
  if (diffSec < 60) return t("nav.time.now");
  return t("nav.time.ago", { t: formatCompactRelativeTime(timestampMs, nowMs) });
}

export function sessionPreview(root: HTMLElement, slots: SlotRegistry,
    summary: (row: HTMLButtonElement) => SessionSummaryItem, attention?: AttentionStore) {
  const doc = root.ownerDocument;
  let active: HTMLButtonElement | undefined;
  let previousTitle = "";
  let timer: ReturnType<typeof setTimeout> | undefined;
  let leaveTimer: ReturnType<typeof setTimeout> | undefined;
  let card: HTMLElement | undefined;
  let hide: (() => void) | undefined;
  let hadSlotContributions = false;
  let warmUntil = 0;

  function close(keepWarm = false) {
    clearTimeout(leaveTimer);
    leaveTimer = undefined;
    if (!active) return;
    if (keepWarm && card) warmUntil = Date.now() + 250;
    else warmUntil = 0;
    clearTimeout(timer);
    timer = undefined;
    active.title = previousTitle;
    active.removeAttribute("aria-describedby");
    active = undefined;
    hadSlotContributions = false;
    card?.remove();
    card = undefined;
    doc.removeEventListener("keydown", escape);
    doc.removeEventListener("focusin", onFocusIn);
    doc.removeEventListener("scroll", onScroll, true);
    doc.defaultView!.removeEventListener("resize", onResize);
    const release = hide;
    hide = undefined;
    release?.();
  }

  function onResize() {
    close();
  }

  function onScroll(event: Event) {
    if (event.target !== card) close();
  }

  function onFocusIn(event: FocusEvent) {
    if (event.target instanceof Node && (active?.contains(event.target) || card?.contains(event.target))) return;
    close();
  }

  function escape(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
    if (card && !doc.querySelector(":popover-open:not(#rsi-session-preview), dialog[open]")) {
      event.preventDefault();
    }
    close();
  }

  function leave(event: PointerEvent) {
    const to = event.relatedTarget;
    if (to instanceof Node && (active?.parentElement?.contains(to) || card?.contains(to))) return;
    if (to instanceof Element && to.closest(".rsi-session-item") && root.contains(to)) {
      close(true);
      return;
    }
    clearTimeout(leaveTimer);
    if (!card) {
      close();
      return;
    }
    leaveTimer = setTimeout(() => close(), 60);
  }

  function show(row: HTMLButtonElement) {
    const item = summary(row);
    const {sessionId, cwd} = item;
    const tip = doc.createElement("div");
    tip.popover = "manual";
    tip.id = "rsi-session-preview";
    tip.setAttribute("role", "tooltip");
    const title = doc.createElement("strong");
    title.textContent = row.querySelector(".rsi-session-title")!.textContent;
    title.setAttribute("aria-hidden", "true");
    tip.append(title);
    if (cwd) {
      const path = doc.createElement("div");
      path.className = "rsi-hover-path";
      const docIdx = cwd.indexOf("/Documents/");
      const displayPath = docIdx > 0 ? "~" + cwd.slice(docIdx) : cwd;
      path.textContent = displayPath;
      path.onclick = event => {
        event.stopPropagation();
        void doc.defaultView?.navigator?.clipboard?.writeText?.(cwd).catch(() => {});
        const original = path.textContent;
        path.textContent = t("nav.hover.copied");
        setTimeout(() => {
          if (path.isConnected) path.textContent = original;
        }, 1200);
      };
      tip.append(path);
    }
    if (item.lastActivityMs !== undefined) {
      const meta = doc.createElement("div");
      meta.className = "rsi-hover-meta";
      meta.textContent = formatHoverRelativeTime(item.lastActivityMs);
      tip.append(meta);
    }
    if (item.schedule) {
      const {title,due_ms}=item.schedule;
      const line=doc.createElement("div");
      line.className="rsi-session-schedule";
      const date=new Date(due_ms).toLocaleString(localeStore.getSnapshot(),{dateStyle:"medium",timeStyle:"short"});
      line.append(icon(doc,"clock"),(title || t("schedule.fromSchedule")) + " · " + t("schedule.next",{date}));
      tip.append(line);
    }
    const details = doc.createElement("div");
    tip.append(details);
    hadSlotContributions = slots.contributionsFor(name).length > 0;
    const entry = attention?.get(sessionId);
    if (entry && (!item.archived || entry.status === "running" || entry.status === "waiting")) {
      const statusRow = doc.createElement("div");
      statusRow.className = "rsi-hover-status";
      const dot = doc.createElement("span");
      dot.className = "rsi-state-dot";
      const display = attentionDisplay(entry);
      dot.dataset.state = display.dot;
      const label = doc.createElement("span");
      label.textContent = display.label;
      statusRow.append(dot, label);
      tip.append(statusRow);
    } else if (!item.archived && item.lastActivityMs !== undefined && !hadSlotContributions) {
      const statusRow = doc.createElement("div");
      statusRow.className = "rsi-hover-status";
      const dot = doc.createElement("span");
      dot.className = "rsi-state-dot";
      dot.dataset.state = "idle";
      const label = doc.createElement("span");
      label.textContent = t("nav.idle");
      statusRow.append(dot, label);
      tip.append(statusRow);
    }
    if (item.archived) {
      const archivedRow = doc.createElement("div");
      archivedRow.className = "rsi-hover-status";
      archivedRow.append(icon(doc, "archive"));
      const label = doc.createElement("span");
      label.textContent = t("archive.show");
      archivedRow.append(label);
      tip.append(archivedRow);
    }
    const display = slotList<true>(details, slots, name, (contrib, host) =>
      slots.mountContribution(contrib, host, `preview:${sessionId}:${contrib.id}`, {sessionId}, "root"), {tag:"div"});
    card = tip;
    hide = () => display(undefined);
    display(true);
    if (card !== tip) return;
    doc.body.append(tip);
    row.setAttribute("aria-describedby", tip.id);
    tip.onpointerenter = () => { clearTimeout(leaveTimer); leaveTimer = undefined; };
    tip.onpointerleave = leave;
    tip.showPopover();
    const {innerWidth, innerHeight} = doc.defaultView!;
    const rect = row.parentElement!.getBoundingClientRect();
    const {width, height} = tip.getBoundingClientRect();
    const gap = 9;
    const beside = rect.right + gap + width <= innerWidth - 8;
    const top = beside ? rect.top : rect.bottom + 4 + height <= innerHeight - 8 ? rect.bottom + 4 : rect.top - height - 4;
    tip.style.left = Math.max(8, Math.min(beside ? rect.right + gap : rect.left, innerWidth - width - 8)) + "px";
    tip.style.top = Math.max(8, Math.min(top, innerHeight - height - 8)) + "px";
  }

  function enter(event: PointerEvent | FocusEvent) {
    const row = event.target instanceof Element && event.target.closest<HTMLButtonElement>(".rsi-session-item");
    const pointer = event instanceof PointerEvent;
    if (!row || (pointer ? event.buttons || event.pointerType === "touch" ||
        (doc.defaultView?.matchMedia && !doc.defaultView.matchMedia("(any-hover: hover)").matches)
      : !row.matches(":focus-visible"))) return;
    clearTimeout(leaveTimer);
    leaveTimer = undefined;
    if (row === active) {
      if (!pointer && !card) {
        clearTimeout(timer);
        show(row);
      }
      return;
    }
    if (summary(row).draftKind) return;
    const warm = pointer && Date.now() < warmUntil;
    close();
    active = row;
    previousTitle = row.title;
    row.removeAttribute("title");
    doc.addEventListener("keydown", escape);
    doc.addEventListener("focusin", onFocusIn);
    doc.addEventListener("scroll", onScroll, true);
    doc.defaultView!.addEventListener("resize", onResize);
    if (pointer && !warm) timer = setTimeout(() => show(row), 800);
    else show(row);
  }

  function watch() {
    const listeners = new AbortController();
    const {signal} = listeners;
    root.addEventListener("pointerover", enter, {signal});
    root.addEventListener("pointerout", leave, {signal});
    root.addEventListener("focusin", enter, {signal});
    root.addEventListener("focusout", () => close(), {signal});
    root.addEventListener("click", () => close(), {signal});
    const off = slots.subscribe(name, () => {
      if (hadSlotContributions && !slots.contributionsFor(name).length) close();
    });
    return () => { off(); listeners.abort(); close(); };
  }

  return {watch, get active() { return !!active; }, retire(row: HTMLButtonElement) { if (row === active) close(); }};
}
