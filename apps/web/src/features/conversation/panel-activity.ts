import { icon } from "../../primitives/icon.ts";

type ActivityStatus = "running" | "waiting" | "attention" | "done" | "canceled" | "failed" | "inactive";

export function activityStatusIcon(doc: Document, status: ActivityStatus) {
  const node = status === "running" ? doc.createElement("span") :
    icon(doc, status === "attention" ? "alert" : `activity-${status}`);
  if (status === "running") node.classList.add("rsi-subagent-running-dot");
  node.dataset.activityIcon = status;
  node.setAttribute("aria-hidden", "true");
  return node;
}

export function panelHeading(section: HTMLElement, id: string, onToggle?: (collapsed: boolean) => void) {
  const doc = section.ownerDocument;
  const head = doc.createElement("div");
  head.className = "rsi-panel-heading";
  const headingEl = doc.createElement("h2");
  headingEl.className = "rsi-session-panel-head";
  const collapseBtn = doc.createElement("button");
  collapseBtn.type = "button";
  collapseBtn.className = "rsi-panel-head-toggle";
  collapseBtn.dataset.sectionCollapse = id;
  collapseBtn.setAttribute("aria-expanded", "true");
  const title = doc.createElement("span");
  title.className = "rsi-panel-head-title";
  const foldIcon = doc.createElement("span");
  foldIcon.className = "rsi-panel-head-chevron";
  foldIcon.setAttribute("aria-hidden", "true");
  foldIcon.append(icon(doc, "chevron-down"));
  collapseBtn.append(title, foldIcon);
  headingEl.append(collapseBtn);
  collapseBtn.onclick = () => {
    const nextCollapsed = !section.hasAttribute("data-section-collapsed");
    if (nextCollapsed) section.setAttribute("data-section-collapsed", "");
    else section.removeAttribute("data-section-collapsed");
    collapseBtn.setAttribute("aria-expanded", String(!nextCollapsed));
    onToggle?.(nextCollapsed);
  };
  head.append(headingEl);
  return {head, title};
}

export function placePanelRow(list: HTMLElement, row: HTMLElement, cursor: ChildNode | null) {
  // Leave a displaced row for its own move or removal, keeping its successors in place.
  if (row === cursor || row === cursor?.nextSibling) return row.nextSibling;
  movePanelRow(list, row, cursor);
  return cursor;
}

export function movePanelRow(list: HTMLElement, row: HTMLElement, cursor: ChildNode | null) {
  const active = row.parentNode && row.ownerDocument.activeElement;
  const focus = active && row.contains(active) ? active as HTMLElement : null;
  if (row.parentNode && list.moveBefore) {
    list.moveBefore(row, cursor);
    focus?.scrollIntoView({block:"nearest"});
  } else {
    list.insertBefore(row, cursor);
    focus?.focus();
  }
}

export const ACTIVE_ROW_LIMIT = 4;
export const PANEL_ROW_LIMIT = 10;

type ActivityGroup = { total: number; active: number; fold: (collapsed: boolean) => void };

export function foldPanelGroups(groups: ActivityGroup[]) {
  let visible = 0;
  for (const group of groups) visible += group.total;
  const hidden = (group: ActivityGroup) => group.total - Math.min(group.active, ACTIVE_ROW_LIMIT);
  if (visible > PANEL_ROW_LIMIT) groups.reverse().sort((a,b) => hidden(a) - hidden(b));
  for (const group of groups) {
    const count = hidden(group);
    const fold = visible > PANEL_ROW_LIMIT && count >= 2;
    if (fold) visible -= count;
    group.fold(fold);
  }
}

// The card lives only while its trigger is focused or hovered. Requests belong to the
// visible body, so a click can promote an in-flight task read to an inline description.
export function createPanelDetails(doc: Document, area: "team" | "job" | "changes") {
  const card = doc.createElement("div");
  card.id = "rsi-" + area + "-hover";
  card.popover = "manual";
  card.className = "rsi-panel-details-card";
  card.setAttribute("role", "tooltip");
  let timer: ReturnType<typeof setTimeout> | undefined;
  let anchor: HTMLElement | undefined;
  let release: (() => void) | undefined;

  function close(trigger?: HTMLElement) {
    if (trigger && trigger !== anchor) return;
    clearTimeout(timer);
    anchor?.removeAttribute("aria-describedby");
    anchor = undefined;
    release?.();
    release = undefined;
    if (card.isConnected) {
      doc.defaultView!.removeEventListener("resize", position);
      doc.removeEventListener("keydown", escape, true);
      doc.removeEventListener("scroll", scrolled, true);
      card.remove();
      card.replaceChildren();
    }
  }
  function position() {
    const trigger = anchor!;
    // The job's Stop control shares the row with its heading.
    const rect = (area === "job" ? trigger.parentElement! : trigger).getBoundingClientRect();
    const {clientWidth, clientHeight} = doc.documentElement;
    const width = card.offsetWidth;
    const maxLeft = clientWidth - width - 8;
    const left = rect.left - width - 8;
    const right = rect.right + 8;
    if (area !== "changes" && (left >= 8 || right <= maxLeft)) {
      card.style.maxHeight = "";
      card.style.bottom = "";
      card.style.top = Math.max(8, Math.min(rect.top, clientHeight - 280)) + "px";
      card.style.left = (left >= 8 ? left : right) + "px";
    } else {
      const below = clientHeight - rect.bottom;
      const above = rect.top > below;
      card.style.maxHeight = Math.max(0, Math.min(272, (above ? rect.top : below) - 16)) + "px";
      card.style.top = above ? "auto" : rect.bottom + 8 + "px";
      card.style.bottom = above ? clientHeight - rect.top + 8 + "px" : "auto";
      card.style.left = Math.max(8, Math.min(rect.left, maxLeft)) + "px";
    }
  }
  function scrolled(event: Event) {
    if (event.target !== card) close();
  }
  function escape(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    close();
  }
  function leave() {
    clearTimeout(timer);
    if (card.isConnected) timer = setTimeout(close, 140);
    else close();
  }
  card.onpointerenter = () => clearTimeout(timer);
  card.onpointerleave = leave;

  function bind(trigger: HTMLElement, show: (card: HTMLElement) => (() => void) | void) {
    function enter() {
      trigger.onpointermove = null;
      clearTimeout(timer);
      if (anchor === trigger && card.isConnected) return;
      close();
      anchor = trigger;
      timer = setTimeout(() => {
        if (!trigger.isConnected || trigger.getAttribute("aria-expanded") === "true") return;
        release = show(card) ?? undefined;
        if (!card.childElementCount) return;
        doc.body.append(card);
        card.showPopover();
        trigger.setAttribute("aria-describedby", card.id);
        position();
        doc.defaultView!.addEventListener("resize", position);
        doc.addEventListener("keydown", escape, true);
        doc.addEventListener("scroll", scrolled, true);
      }, area === "changes" ? 500 : 350);
    }
    trigger.onpointerenter = event => {
      if (event.pointerType === "touch") return;
      // Expanding a list can place a row under a stationary pointer.
      if (trigger === anchor && card.isConnected) clearTimeout(timer);
      else trigger.onpointermove = enter;
    };
    trigger.onpointerleave = () => {
      trigger.onpointermove = null;
      if (trigger === anchor) leave();
    };
    trigger.onfocus = () => { if (trigger.matches(":focus-visible")) enter(); };
    trigger.onblur = () => close(trigger);
  }
  return {bind, close};
}
