import { bindCopyFeedback, type CopyText } from "../primitives/copy-button.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { attentionDisplay, type AttentionStore } from "../models/attention-store.ts";
import type { SessionSummaryItem, WorkspaceItem } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { pathLeaf } from "../primitives/path-label.ts";
import { stateDot } from "../primitives/state-dot.ts";
import { slotList } from "./slot-list.ts";

const name = "sidebar.session.row.hover";
const anchor = ".rsi-session-item, [data-action=select-workspace]";

const minute = 60_000;
const hour = 60 * minute;
const day = 24 * hour;

function compactAge(elapsed: number): string {
  if (elapsed < minute) return t("nav.time.now");
  if (elapsed < hour) return t("nav.time.minutes", {n: Math.floor(elapsed / minute)});
  if (elapsed < day) return t("nav.time.hours", {n: Math.floor(elapsed / hour)});
  if (elapsed < 30 * day) return t("nav.time.days", {n: Math.floor(elapsed / day)});
  if (elapsed < 365 * day) return t("nav.time.months", {n: Math.floor(elapsed / (30 * day))});
  return t("nav.time.years", {n: Math.floor(elapsed / (365 * day))});
}

export function formatCompactRelativeTime(timestampMs: number): string {
  return compactAge(Date.now() - timestampMs);
}

export function formatHoverRelativeTime(timestampMs: number): string {
  const elapsed = Date.now() - timestampMs;
  const age = compactAge(elapsed);
  return elapsed < minute ? age : t("nav.time.ago", {t: age});
}

export function rowPreview(root: HTMLElement, slots: SlotRegistry,
    summary: (row: HTMLButtonElement) => SessionSummaryItem | WorkspaceItem | undefined,
    attention: AttentionStore, write: CopyText) {
  const doc = root.ownerDocument;
  let active: HTMLButtonElement | undefined;
  let previousTitle: string | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let leaveTimer: ReturnType<typeof setTimeout> | undefined;
  let card: HTMLElement | undefined;
  let hide: (() => void) | undefined;
  let updateStatus: ((item?: SessionSummaryItem) => void) | undefined;
  let warmUntil = 0;

  function cancelLeave() {
    clearTimeout(leaveTimer);
    leaveTimer = undefined;
  }

  function close(keepWarm = false) {
    cancelLeave();
    if (!active) return;
    if (keepWarm && card) warmUntil = Date.now() + 250;
    else warmUntil = 0;
    clearTimeout(timer);
    timer = undefined;
    if (previousTitle !== null) active.title = previousTitle;
    active.removeAttribute("aria-describedby");
    active.removeAttribute("aria-details");
    active = undefined;
    updateStatus = undefined;
    card?.remove();
    card = undefined;
    doc.removeEventListener("keydown", keydown);
    doc.removeEventListener("focusin", onFocusIn);
    doc.removeEventListener("scroll", onScroll, true);
    doc.defaultView!.removeEventListener("resize", onResize);
    const release = hide;
    hide = undefined;
    release?.();
  }

  function keyboardInCard() {
    return card?.contains(doc.activeElement) && doc.activeElement?.matches(":focus-visible");
  }

  function onResize() {
    if (!card || !(active?.matches(":focus-visible") || keyboardInCard())) return close();
    card.style.removeProperty("--rsi-preview-space");
    reposition();
    const focused = doc.activeElement;
    if (focused && card?.contains(focused)) focused.scrollIntoView({block:"nearest"});
  }

  function onScroll(event: Event) {
    if (active && event.target instanceof Node && event.target.contains(active)) close();
  }

  function onFocusIn(event: FocusEvent) {
    if (event.target instanceof Node && (active?.contains(event.target) || card?.contains(event.target))) return cancelLeave();
    close();
  }

  function keydown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing) return;
    if (event.target === active && card) {
      if (event.key === "Tab") return close();
      if (event.key === "ArrowRight" && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
        event.preventDefault();
        card.querySelector("button")!.focus();
        return;
      }
    }
    if (event.key !== "Escape") return;
    if (card && !doc.querySelector(":popover-open:not(.rsi-row-preview), dialog[open]")) {
      if (card.contains(doc.activeElement)) active?.focus({preventScroll:true});
      event.preventDefault();
    }
    close();
  }

  function leave(event: PointerEvent) {
    if (!active || keyboardInCard()) return;
    const to = event.relatedTarget;
    if (to instanceof Node && (active?.parentElement?.contains(to) || card?.contains(to))) return;
    if (to instanceof Element && to.closest(anchor) && root.contains(to)) {
      close(true);
      return;
    }
    if (!card) return close();
    clearTimeout(leaveTimer);
    leaveTimer = setTimeout(() => close(), 60);
  }

  function copyLine(text: string, kind: "title" | "path" | "cwd") {
    const line = doc.createElement("div");
    line.className = kind === "title" ? "rsi-hover-title" : "rsi-hover-path";
    const button = doc.createElement("button");
    button.type = "button";
    if (kind === "cwd") {
      const leaf = pathLeaf(text);
      const parent = doc.createElement("span");
      const path = doc.createElement("bdi");
      path.dir = "ltr";
      path.textContent = text.slice(0, text.length - leaf.length);
      parent.append(path);
      button.append(parent, leaf);
    } else {
      button.textContent = text;
    }
    button.setAttribute("aria-label", kind === "title"
      ? t("nav.hover.copyTitle", {title:text}) : t("nav.hover.copyPath", {path:text}));
    const feedback = doc.createElement("output");
    bindCopyFeedback(button, () => {
      const selection = doc.getSelection();
      return selection && !selection.isCollapsed && selection.containsNode(button, true) ? undefined : text;
    }, write, result => {
      feedback.textContent = result ? t(result === "copied" ? "nav.hover.copied" : "message.copyFailed") : "";
    });
    line.append(button, feedback);
    return line;
  }

  function showWorkspace(tip: HTMLElement, row: HTMLButtonElement, item: WorkspaceItem) {
    const title = doc.createElement("strong");
    title.textContent = row.textContent;
    tip.append(title);
    if (item.location.kind === "ssh" && item.sshName && item.sshName !== item.location.target) {
      tip.append(t("sessionPanel.targetSsh", {target:item.location.target}));
    }
    tip.append(copyLine(item.path, "path"));
    for (const path of item.extraPaths) tip.append(copyLine(path, "path"));
    if (item.createdAtMs !== undefined) {
      const meta = doc.createElement("div");
      meta.className = "rsi-hover-meta";
      const date = new Date(item.createdAtMs);
      const day = t("message.yearMonthDay", {y:date.getFullYear(), m:date.getMonth() + 1, d:date.getDate()});
      const time = date.toTimeString().slice(0, 5);
      meta.textContent = t("nav.hover.created", {time:day + " " + time});
      tip.append(meta);
    }
  }

  function showSession(tip: HTMLElement, row: HTMLButtonElement, item: SessionSummaryItem) {
    const {sessionId, cwd} = item;
    tip.append(copyLine(row.querySelector(".rsi-session-title")!.textContent, "title"));
    if (cwd) tip.append(copyLine(cwd, "cwd"));
    const meta = doc.createElement("div");
    meta.className = "rsi-hover-meta";
    tip.append(meta);
    if (item.schedule) {
      const line = doc.createElement("div");
      line.className = "rsi-session-schedule";
      const title = doc.createElement("span");
      title.textContent = row.querySelector(".rsi-session-clock")!.ariaLabel;
      const date = new Date(item.schedule.due_ms).toLocaleString(localeStore.getSnapshot(), {dateStyle:"medium", timeStyle:"short"});
      line.append(icon(doc, "clock"), title, t("schedule.next", {date}));
      tip.append(line);
    }
    const details = doc.createElement("div");
    tip.append(details);
    const statusRow = doc.createElement("div");
    statusRow.className = "rsi-hover-status";
    tip.append(statusRow);
    let archived: HTMLElement | undefined;
    updateStatus = next => {
      if (next) {
        meta.hidden = next.lastActivityMs === undefined;
        if (next.lastActivityMs !== undefined) meta.textContent = formatHoverRelativeTime(next.lastActivityMs);
        if (next.archived && !archived) {
          archived = doc.createElement("div");
          archived.className = "rsi-hover-status";
          archived.append(icon(doc, "archive"), t("archive.show"));
          statusRow.after(archived);
        } else if (!next.archived && archived) {
          archived.remove();
          archived = undefined;
        }
      }
      const entry = attention.get(sessionId);
      const status = entry && (!archived || entry.status === "running" || entry.status === "waiting")
        ? attentionDisplay(entry) : undefined;
      const label = status?.label ?? (!archived && !meta.hidden ? t("nav.idle") : "");
      if (statusRow.hidden !== !label) statusRow.hidden = !label;
      if (label && statusRow.textContent !== label) statusRow.replaceChildren(stateDot(doc, status?.dot ?? "idle"), label);
    };
    updateStatus(item);
    const display = slotList<true>(details, slots, name, (contrib, host) => {
      const release = slots.mountContribution(contrib, host, `preview:${sessionId}:${contrib.id}`, {sessionId}, "root");
      return () => {
        release();
        if (card === tip) close();
      };
    }, {tag:"div"});
    hide = () => display(undefined);
    display(true);
  }

  function show(row: HTMLButtonElement) {
    const item = row.isConnected && summary(row);
    if (!item) return close();
    const tip = card = doc.createElement("div");
    tip.popover = "manual";
    tip.className = "rsi-row-preview";
    tip.setAttribute("role", "group");
    const session = "sessionId" in item;
    if (session) {
      tip.id = "rsi-session-preview";
      showSession(tip, row, item);
    } else {
      tip.id = "rsi-workspace-preview";
      showWorkspace(tip, row, item);
    }
    if (card !== tip) return;
    tip.querySelector("button")!.setAttribute("aria-keyshortcuts", "ArrowRight");
    if (row.matches(":focus-visible")) {
      const hint = doc.createElement("span");
      hint.className = "rsi-hover-meta";
      hint.textContent = t("nav.hover.copyOptions");
      tip.append(hint);
    }
    doc.body.append(tip);
    row.setAttribute(session ? "aria-describedby" : "aria-details", tip.id);
    tip.onpointerenter = cancelLeave;
    tip.onpointerleave = leave;
    tip.showPopover({source:row});
    reposition();
  }

  function reposition() {
    const tip = card;
    if (!tip || !active) return;
    const {innerWidth, innerHeight} = doc.defaultView!;
    const rect = active.parentElement!.getBoundingClientRect();
    if (rect.bottom <= 0 || rect.top >= innerHeight) return close();
    const {width, height} = tip.getBoundingClientRect();
    const gap = 8;
    const beside = rect.right + gap + width <= innerWidth - gap;
    const below = innerHeight - rect.bottom;
    const above = !beside && below < height + 2 * gap && rect.top > below;
    const bottom = (above ? rect.top : innerHeight) - gap;
    const top = Math.max(gap, beside ? Math.min(rect.top, bottom - height)
      : above ? bottom - height : rect.bottom + gap);
    tip.style.left = Math.max(gap, Math.min(beside ? rect.right + gap : rect.left, innerWidth - width - gap)) + "px";
    tip.style.top = top + "px";
    tip.style.setProperty("--rsi-preview-space", bottom - top + "px");
  }

  function enter(event: PointerEvent | FocusEvent) {
    const row = event.target instanceof Element && event.target.closest<HTMLButtonElement>(anchor);
    const pointer = event instanceof PointerEvent;
    if (!row || (pointer ? event.buttons || event.pointerType === "touch" || keyboardInCard() ||
        (doc.defaultView?.matchMedia && !doc.defaultView.matchMedia("(any-hover: hover)").matches)
      : !row.matches(":focus-visible"))) return;
    cancelLeave();
    if (row === active) {
      if (!pointer && !card) {
        clearTimeout(timer);
        show(row);
      }
      return;
    }
    const item = summary(row);
    if (!item || ("sessionId" in item && item.draftKind)) return;
    const warm = pointer && Date.now() < warmUntil;
    close();
    active = row;
    previousTitle = row.getAttribute("title");
    row.removeAttribute("title");
    doc.addEventListener("keydown", keydown);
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
    root.addEventListener("click", () => close(), {signal});
    root.addEventListener("dragstart", () => close(), {signal});
    return () => { listeners.abort(); close(); };
  }

  return {
    watch, reposition, get active() { return active; },
    refreshStatus(item?: SessionSummaryItem) { updateStatus?.(item); },
    retire(row: HTMLElement) { if (row === active) close(); },
  };
}
