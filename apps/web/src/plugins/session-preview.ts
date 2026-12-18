import type { SlotRegistry } from "../kernel/slots.ts";
import type { SessionSummaryItem } from "../models/session-store.ts";
import { slotList } from "./slot-list.ts";

const name = "sidebar.session.row.hover";

export function sessionPreview(root: HTMLElement, slots: SlotRegistry,
    summary: (row: HTMLButtonElement) => SessionSummaryItem) {
  const doc = root.ownerDocument;
  let active: HTMLButtonElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let card: HTMLElement | undefined;
  let hide: (() => void) | undefined;

  function close() {
    if (!active) return;
    clearTimeout(timer);
    active.title = summary(active).title ?? active.dataset.sessionId!;
    active.removeAttribute("aria-describedby");
    active = undefined;
    card?.remove();
    card = undefined;
    doc.removeEventListener("keydown", escape);
    doc.removeEventListener("scroll", onScroll, true);
    doc.defaultView!.removeEventListener("resize", close);
    const release = hide;
    hide = undefined;
    release?.();
  }

  function onScroll(event: Event) {
    if (event.target !== card) close();
  }

  function escape(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
    event.preventDefault();
    close();
  }

  function leave(event: PointerEvent) {
    const to = event.relatedTarget;
    if (to instanceof Node && (active?.parentElement?.contains(to) || card?.contains(to))) return;
    close();
  }

  function show(row: HTMLButtonElement) {
    const {sessionId, cwd} = summary(row);
    const tip = doc.createElement("div");
    tip.popover = "manual";
    tip.id = "rsi-session-preview";
    tip.setAttribute("role", "tooltip");
    const title = doc.createElement("strong");
    title.textContent = row.querySelector(".rsi-session-title")!.textContent;
    title.setAttribute("aria-hidden", "true");
    const details = doc.createElement("div");
    tip.append(title);
    if (cwd) {
      const path = doc.createElement("div");
      path.textContent = cwd;
      tip.append(path);
    }
    tip.append(details);
    const display = slotList<true>(details, slots, name, (item, host) =>
      slots.mountContribution(item, host, `preview:${sessionId}:${item.id}`, {sessionId}, "root"), {tag:"div"});
    card = tip;
    hide = () => display(undefined);
    display(true);
    if (card !== tip) return;
    doc.body.append(tip);
    row.setAttribute("aria-describedby", tip.id);
    tip.onpointerleave = leave;
    tip.showPopover();
    const {innerWidth, innerHeight} = doc.defaultView!;
    const rect = row.parentElement!.getBoundingClientRect();
    const {width, height} = tip.getBoundingClientRect();
    const beside = rect.right + width <= innerWidth - 8;
    const top = beside ? rect.top : rect.bottom + height <= innerHeight - 8 ? rect.bottom : rect.top - height;
    tip.style.left = Math.min(beside ? rect.right : rect.left, innerWidth - width - 8) + "px";
    tip.style.top = Math.max(8, Math.min(top, innerHeight - height - 8)) + "px";
  }

  function enter(event: PointerEvent | FocusEvent) {
    const row = event.target instanceof Element && event.target.closest<HTMLButtonElement>(".rsi-session-item");
    const pointer = event instanceof PointerEvent;
    if (!row || (pointer ? event.buttons || event.pointerType === "touch" : !row.matches(":focus-visible"))) return;
    if (row === active) {
      if (!pointer && !card) {
        clearTimeout(timer);
        show(row);
      }
      return;
    }
    if (summary(row).draftKind) return;
    close();
    active = row;
    row.removeAttribute("title");
    doc.addEventListener("keydown", escape);
    doc.addEventListener("scroll", onScroll, true);
    doc.defaultView!.addEventListener("resize", close);
    if (pointer) timer = setTimeout(() => show(row), 800);
    else show(row);
  }

  function watch() {
    let listeners: AbortController | undefined;
    function stop() {
      listeners?.abort();
      listeners = undefined;
      close();
    }
    function refresh() {
      if (!slots.contributionsFor(name).length) return stop();
      if (listeners) return;
      listeners = new AbortController();
      const {signal} = listeners;
      root.addEventListener("pointerover", enter, {signal});
      root.addEventListener("pointerout", leave, {signal});
      root.addEventListener("focusin", enter, {signal});
      root.addEventListener("focusout", close, {signal});
      root.addEventListener("click", close, {signal});
    }
    refresh();
    const off = slots.subscribe(name, refresh);
    return () => { off(); stop(); };
  }

  return {watch, get active() { return !!active; }, retire(row: HTMLButtonElement) { if (row === active) close(); }};
}
